//! The app model in the Freya window and the glue to the shared runner: events go through the core's reduce, effects
//! through the [`Runtime`](crate::runner::Runtime), and only what needs Freya is done here.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use freya::elements::image::ImageHandle;
use freya::engine::prelude::AlphaType;
use freya::prelude::*;
use uuid::Uuid;

use super::kit::{after, sheet, toast};
use super::signals::Signal;
use super::stills::Stills;
use super::tray::{Anchor, Pick, Tray};
use super::ui::{Filter, Page, Show, Ui};
use super::{alert, native, popup};
use crate::app::effect::{Effect, Redraw};
use crate::app::event::Event;
use crate::app::model::{Model, Phase};
use crate::app::reduce::reduce;
use crate::core::i18n::{tr, trf};
use crate::core::{awake, discord, drive, fit, game_window, phone, settings};
use crate::runner::{self, Pixels, Runtime, Update};
use crate::app::route::{self, Route};

const COALESCE: Duration = Duration::from_millis(40);
const POPUP_TOGGLE: Duration = Duration::from_millis(300);
const SHEET_WAIT: Duration = Duration::from_millis(250);

/// An RGBA frame on its way from the fleet threads to the UI thread.
pub struct Raw {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl Pixels for Raw {
    fn from_rgba(width: u32, height: u32, rgba: Vec<u8>) -> Option<Self> {
        (rgba.len() == (width as usize) * (height as usize) * 4).then_some(Self { width, height, rgba })
    }
}

impl Raw {
    fn image(self) -> Option<ImageHandle> {
        ImageHandle::from_rgba(self.width, self.height, Bytes::from(self.rgba), AlphaType::Unpremul)
    }
}

/// The model, the images it points to and the runtime behind them, shared through the context.
#[derive(Clone, Copy, PartialEq)]
pub struct Store {
    pub model: State<Model>,
    /// The newest preview frame of each game; written without telling anyone, [`use_preview`] redraws one tile.
    pub previews: State<HashMap<String, ImageHandle>>,
    /// The skin face of each account.
    pub faces: State<HashMap<Uuid, ImageHandle>>,
    /// Counts chat changes, for the pages that show chat.
    pub chat: State<u64>,
    /// Bumped when only what servers show connection-only accounts changed.
    pub screen: State<u64>,
    /// Counts how often the connection came back, for pages that retry what failed offline.
    pub back: State<u64>,
    pub ui: Ui,
    runtime: State<Option<Rc<RefCell<Runtime>>>>,
    side: State<Rc<RefCell<Side>>>,
}

#[derive(Default)]
struct Side {
    stills: Option<Stills>,
    tray: Option<Tray>,
    picks: Option<async_channel::Receiver<Pick>>,
    watchers: HashMap<String, Vec<State<Option<ImageHandle>>>>,
    explaining: Option<sheet::Sheet>,
    /// The tray popup, and when the last one closed.
    popup: popup::Slot<freya::winit::window::WindowId>,
    popup_closed: Option<std::time::Instant>,
    theme: Option<State<Rc<super::theme::Theme>>>,
    outbox: Option<phone::Outbox>,
    /// The games each shown notification was about, by tag.
    notified: HashMap<String, Vec<String>>,
    clicks: Option<(async_channel::Sender<String>, async_channel::Receiver<String>)>,
    /// Whether the window is minimized or covered.
    hidden: bool,
    focused: bool,
    badge: usize,
}

impl Store {
    /// The store, before the fleet starts.
    pub fn create(ui: Ui) -> Self {
        let (tray, picks) = Tray::new();
        let side = Side { tray: Some(tray), picks: Some(picks), clicks: Some(async_channel::unbounded()), ..Side::default() };
        Self { model: State::create(Model::default()), previews: State::create(HashMap::new()), faces: State::create(HashMap::new()), chat: State::create(0), screen: State::create(0), back: State::create(0), ui, runtime: State::create(None), side: State::create(Rc::new(RefCell::new(side))) }
    }

    /// Starts the fleet and reads the saved data; fleet updates arrive in the window's task loop.
    pub fn start(self) {
        std::thread::spawn(purge_trash);
        if self.boot() {
            self.reload(false);
        }
    }

    fn boot(mut self) -> bool {
        let (out, updates) = async_channel::unbounded::<Update<Raw>>();
        self.side().borrow_mut().stills = Stills::start(out.clone());
        let visible: Arc<Mutex<HashSet<String>>> = Arc::default();
        match runner::backend(out, &visible) {
            Ok(backend) => {
                self.runtime.set(Some(Rc::new(RefCell::new(Runtime::new(backend, visible)))));
                spawn_in_window(self.pump(updates));
                if let Err(e) = settings::activate() {
                    eprintln!("settings: {e:#}");
                    self.dispatch(Event::Notice(runner::untouched(&e).unwrap_or_else(|| format!("{e:#}"))));
                }
                true
            }
            Err(e) => {
                self.model.write().error = Some(format!("{e:#}"));
                false
            }
        }
    }

    /// Tries again what failed at the start: the fleet when it could not start, otherwise reading the saved data.
    pub fn retry(mut self) {
        if !self.failed() {
            self.reload(true);
            return;
        }
        self.model.write().error = None;
        if self.boot() {
            self.reload(false);
        }
    }

    /// Works out the preview rates again, after their setting changed.
    pub fn replan(self) {
        if !self.failed() {
            let watch = self.model.peek().session.watch.clone();
            self.dispatch(Event::Watch(watch));
        }
    }

    /// Tells the core where the user looks, so previews refresh fast where it matters and pause where nobody sees them.
    pub fn watch(self, change: impl FnOnce(&mut crate::app::session::Watch)) {
        if self.failed() {
            return;
        }
        let mut next = self.model.peek().session.watch.clone();
        change(&mut next);
        if self.model.peek().session.watch != next {
            self.dispatch(Event::Watch(next));
        }
    }

    /// Whether the fleet could not start, so nothing will ever load.
    pub fn failed(self) -> bool {
        self.runtime.peek().is_none()
    }

    fn runtime(&self) -> Option<Rc<RefCell<Runtime>>> {
        self.runtime.peek().clone()
    }

    fn side(&self) -> Rc<RefCell<Side>> {
        self.side.peek().clone()
    }

    /// Carries out clicks on the tray icon and on notifications, what the system tells the window and what happens to
    /// it, for as long as the window lives. On macOS closing the window only hides it; Manycraft stays in the Dock.
    pub fn listen(self, told: async_channel::Receiver<native::Told>, signals: async_channel::Receiver<Signal>) {
        let clicks = self.side().borrow().clicks.as_ref().map(|(_, rx)| rx.clone());
        if let Some(clicks) = clicks {
            spawn(async move {
                while let Ok(tag) = clicks.recv().await {
                    self.clicked(&tag);
                }
            });
        }
        spawn(async move {
            while let Ok(signal) = signals.recv().await {
                self.signal(signal);
            }
        });
        if let Some(picks) = self.side().borrow_mut().picks.take() {
            spawn(async move {
                while let Ok(pick) = picks.recv().await {
                    if matches!(pick, Pick::Click(_)) && self.side().borrow().popup.opening() {
                        continue;
                    }
                    self.close_popup();
                    match pick {
                        Pick::Open => self.reopen(),
                        Pick::QuitAll => self.dispatch(Event::QuitChosen { keep: false }),
                        Pick::Quit => self.dispatch(Event::Quit),
                        Pick::Click(anchor) => self.clicked_icon(anchor),
                        Pick::Dismiss => {}
                    }
                }
            });
        }
        spawn(async move {
            while let Ok(told) = told.recv().await {
                match told {
                    native::Told::Close => self.dispatch(Event::CloseWindow),
                    native::Told::Activated if self.model.peek().playing.is_some() => self.dispatch(Event::ShowGrid),
                    native::Told::Activated => {}
                    native::Told::Reopen => self.dispatch(Event::ShowGrid),
                    native::Told::Menu(id) => super::menubar::chosen(self, &id),
                }
            }
        });
    }

    /// Reads accounts, batches and instances again and hands them to the core.
    pub fn reload(self, keep: bool) {
        let (tx, rx) = async_channel::bounded(1);
        let _ = std::thread::Builder::new().name("reload".into()).spawn(move || {
            let _ = tx.send_blocking(runner::read_data());
        });
        spawn_in_window(async move {
            let Ok(read) = rx.recv().await else { return };
            let (adopted, resume) = match self.runtime() {
                Some(rt) if read.data.is_ok() || self.model.peek().loaded => {
                    let rt = rt.borrow();
                    (rt.backend.adopted(), rt.backend.resumed())
                }
                _ => (Vec::new(), Vec::new()),
            };
            let mut loaded = read.loaded(keep, adopted);
            loaded.resume = resume;
            self.dispatch(Event::Loaded(Box::new(loaded)));
        });
    }

    /// Takes in fleet updates until the fleet stops, a batch at a time.
    pub async fn pump(self, updates: async_channel::Receiver<Update<Raw>>) {
        while let Ok(first) = updates.recv().await {
            let mut batch = vec![first];
            while let Ok(next) = updates.try_recv() {
                batch.push(next);
            }
            self.apply(batch);
            after(COALESCE).await;
        }
    }

    fn apply(mut self, updates: Vec<Update<Raw>>) {
        let Some(rt) = self.runtime() else { return };
        let runner::Reports { reports, images, faces, .. } = rt.borrow_mut().reports(updates);
        if !faces.is_empty() {
            let known: HashSet<Uuid> = self.model.peek().accounts.iter().map(|a| a.id).collect();
            let mut map = self.faces.write();
            for (account, raw) in faces {
                if known.contains(&account)
                    && let Some(image) = raw.image()
                {
                    map.insert(account, image);
                }
            }
        }
        self.dispatch_with(Event::Reports(reports), images);
    }

    /// Hands `event` to the core and carries out what it asks for.
    pub fn dispatch(self, event: Event) {
        self.dispatch_with(event, Vec::new());
    }

    fn dispatch_with(mut self, event: Event, mut images: Vec<Option<Raw>>) {
        if super::grid::mass::ends(&event) {
            super::grid::mass::forget(self, None);
        }
        let env = runner::env();
        let quiet = matches!(event, Event::Reports(_) | Event::Watch(_) | Event::Visible(_) | Event::ShotsDue { .. } | Event::UsageDue | Event::Usage(_));
        let mut effects = Vec::new();
        let mut changed = false;
        self.model.into_writable().write_if(|mut model| {
            effects = reduce(&mut model, &env, event);
            changed = !quiet || effects.iter().any(|e| matches!(e, Effect::Redraw(Redraw::All)));
            changed
        });
        if changed {
            self.follow_model();
        }
        if effects.iter().any(|e| matches!(e, Effect::Redraw(Redraw::Chat))) {
            *self.chat.write() += 1;
        }
        if effects.iter().any(|e| matches!(e, Effect::Redraw(Redraw::Screen))) {
            *self.screen.write() += 1;
        }
        for effect in effects {
            self.run(effect, &mut images);
        }
        self.keep_awake();
    }

    /// Holds the computer awake while a game is active and the setting asks for it.
    pub fn keep_awake(self) {
        let busy = self.model.peek().games.values().any(|g| g.phase.is_active());
        crate::core::awake::set(crate::core::awake::wanted(settings::active().prevent_sleep, busy));
    }

    fn run(mut self, effect: Effect, images: &mut [Option<Raw>]) {
        let runtime = self.runtime();
        let effect = match &runtime {
            Some(rt) => {
                let window = if matches!(effect, Effect::Start { .. }) { native::place() } else { None };
                let Some(effect) = rt.borrow_mut().run(effect, window) else { return };
                effect
            }
            None => effect,
        };
        match effect {
            Effect::After { delay, event } => {
                spawn_in_window(async move {
                    after(delay).await;
                    self.dispatch(*event);
                });
            }
            Effect::ShowFrame { key, image, still } => {
                if let Some(image) = images.get_mut(image).and_then(Option::take).and_then(Raw::image) {
                    let side = self.side();
                    let mut side = side.borrow_mut();
                    if let (Some(last), Some(stills)) = (still, side.stills.as_mut()) {
                        stills.save(&key, &image, last);
                    }
                    for w in side.watchers.get_mut(&key).into_iter().flatten() {
                        w.set(Some(image.clone()));
                    }
                    self.previews.into_writable().write_if(|mut map| {
                        map.insert(key, image);
                        false
                    });
                }
            }
            Effect::SaveStill(key) => {
                if let Some(image) = self.previews.peek().get(&key)
                    && let Some(stills) = self.side().borrow_mut().stills.as_mut()
                {
                    stills.save(&key, image, true);
                }
            }
            Effect::LoadStills(bare) => {
                let faceless: Vec<crate::core::account::Account> = {
                    let faces = self.faces.peek();
                    self.model.peek().accounts.iter().filter(|a| !faces.contains_key(&a.id)).cloned().collect()
                };
                if let Some(stills) = self.side().borrow_mut().stills.as_mut() {
                    stills.load(bare, faceless);
                }
            }
            Effect::DropImage(image) => drop(images.get_mut(image).and_then(Option::take)),
            Effect::Show { key, before, skipped, unshown } => {
                let (pid, before_pid) = {
                    let model = self.model.peek();
                    (model.session.pids.get(&key).copied(), before.as_ref().and_then(|b| model.session.pids.get(b).copied()))
                };
                let Some(rt) = runtime else { return };
                if let Some(pid) = pid {
                    crate::core::manager_window::allow_foreground(pid);
                }
                let window = if before.is_none() { native::place() } else { None };
                let shown = rt.borrow_mut().show(&key, pid, before.as_deref(), before_pid, skipped, window);
                if shown {
                    self.spread(&rt);
                } else {
                    self.dispatch(Event::NotShown(Box::new(*unshown)));
                }
            }
            Effect::HideManager => native::hide(),
            Effect::Slim { tray } => {
                let away = {
                    let side = self.side();
                    let side = side.borrow();
                    side.hidden || side.tray.as_ref().is_some_and(Tray::shown)
                };
                if !away {
                    let stowed = tray && self.side().borrow_mut().tray.as_mut().is_some_and(Tray::show);
                    native::hide();
                    if stowed {
                        self.set_away();
                        native::stow();
                    }
                    spawn_in_window(async move {
                        after(std::time::Duration::from_millis(2000)).await;
                        native::trim_memory();
                    });
                }
            }
            Effect::ShowManager => {
                self.unstow();
                native::show();
                if let Some(rt) = runtime {
                    rt.borrow_mut().follow_manager(native::place());
                    self.spread(&rt);
                }
            }
            Effect::Place(key) => {
                let (pid, playing) = {
                    let model = self.model.peek();
                    (model.session.pids.get(&key).copied(), model.playing.clone())
                };
                let (Some(pid), Some(rt)) = (pid, runtime) else { return };
                let window = if rt.borrow().place.is_none() { native::place() } else { None };
                if rt.borrow_mut().place_new(&key, pid, playing.as_deref(), window) {
                    self.dispatch(Event::Placed { key });
                }
            }
            Effect::Follow(key) => {
                let pid = key.as_ref().and_then(|k| self.model.peek().session.pids.get(k).copied());
                let Some(rt) = runtime else { return };
                rt.borrow_mut().follow_shown(key.as_deref(), pid);
            }
            Effect::Tint { key, pid } => {
                let model = self.model.peek();
                if let Some(account) = model.games.get(&key).and_then(|g| model.account(g.account_id)) {
                    game_window::tint(pid, account);
                }
            }
            Effect::Stopped(keys) => super::grid::mass::stopped(self, keys),
            Effect::Closed(key) => {
                let Some((text, what)) = self.model.peek().games.get(&key).map(|g| (trf("„%@“ beendet.", &[&g.name]), trf("„%@“ beenden", &[&g.name]))) else { return };
                let id = toast::show(self.ui, text, Some(EventHandler::new(move |_| self.dispatch(Event::StartAgain(vec![key.clone()])))));
                super::commands::name_undo(self, id, what);
            }
            Effect::ReadMemory => self.read_memory(),
            Effect::ReadUsage(pids) => self.read_usage(pids),
            Effect::Retain => {
                let frames: HashSet<String> = self.model.peek().frames.keys().cloned().collect();
                let games: HashSet<String> = self.model.peek().games.keys().cloned().collect();
                {
                    let side = self.side();
                    let mut side = side.borrow_mut();
                    if let Some(stills) = side.stills.as_mut() {
                        stills.forget_except(&|k| games.contains(k));
                    }
                    for (key, list) in &mut side.watchers {
                        if !frames.contains(key) {
                            for w in list {
                                w.set_if_modified(None);
                            }
                        }
                    }
                }
                self.previews.into_writable().write_if(|mut map| {
                    map.retain(|k, _| frames.contains(k));
                    false
                });
                let accounts: HashSet<Uuid> = self.model.peek().accounts.iter().map(|a| a.id).collect();
                self.faces.write().retain(|id, _| accounts.contains(id));
            }
            Effect::ShowInstance(id) => self.ui.page.set(Page::Instance(id)),
            Effect::ImportFiles(paths) => self.offer_import(paths),
            Effect::SaveColor { ids, color } => {
                let (tx, rx) = async_channel::bounded(1);
                let _ = std::thread::Builder::new().name("color".into()).spawn(move || {
                    let _ = tx.send_blocking(crate::app::remote::set_color(&ids, color));
                });
                spawn_in_window(async move {
                    if let Ok(Err(e)) = rx.recv().await {
                        eprintln!("color: {e:#}");
                        toast::show(self.ui, tr("Die Farbe wurde nicht gesichert. Versuch es noch einmal."), None);
                    }
                    self.reload(true);
                });
            }
            Effect::RememberConduct { batch, server, hash } => {
                let _ = std::thread::Builder::new().name("conduct".into()).spawn(move || {
                    if let Err(e) = crate::app::remote::remember_conduct(&batch, &server, &hash) {
                        eprintln!("conduct: {e:#}");
                    }
                });
            }
            Effect::AddAccount => self.ui.page.set(Page::ACCOUNTS),
            Effect::AskQuit { running } => self.ask_quit(running),
            Effect::Resume(keys) => {
                if let Some(rt) = runtime {
                    rt.borrow().backend.resume(&keys);
                }
            }
            Effect::Quit { keep } => {
                if let Some(rt) = runtime {
                    rt.borrow_mut().keep_games = keep;
                }
                if let Some(tray) = self.side().borrow_mut().tray.as_mut() {
                    tray.hide();
                }
                Platform::get().exit();
            }
            Effect::ToTray { explain: false } => self.stow(),
            Effect::ToTray { explain: true } => self.explain_tray(),
            Effect::Notify { tag, title, body, keys } => self.notify(tag, &title, &body, keys),
            Effect::Phone(text) => self.send_phone(text),
            Effect::CheckFit { count, memory_mb } => self.check_fit(count, memory_mb),
            Effect::NetworkBack => *self.back.write() += 1,
            Effect::RememberAccount { instance, account } => {
                std::thread::spawn(move || {
                    if let Err(e) = crate::app::remote::remember_account(&instance, account) {
                        eprintln!("last account: {e:#}");
                    }
                });
            }
            other => drive::note(format!("freya: not carried out yet: {}", effect_name(&other))),
        }
    }

    /// Shows in Discord what runs, as far as the setting allows; none clears it.
    pub fn show_status(self) {
        if !discord::available() {
            return;
        }
        let shown = settings::active().discord_status.then(|| discord::choose(&self.model.peek().discord_games())).flatten();
        discord::set(shown);
    }

    /// Keeps the computer awake while games run and shows on the app icon how many accounts need attention.
    fn follow_model(self) {
        let (busy, attention) = {
            let m = self.model.peek();
            (m.games.values().any(|g| g.phase.is_active()), m.attention_count(None))
        };
        awake::set(awake::wanted(settings::active().prevent_sleep, busy));
        self.show_status();
        let side = self.side();
        let mut side = side.borrow_mut();
        if side.badge != attention {
            side.badge = attention;
            if !drive::fenced("badge", attention) {
                crate::core::manager_window::set_badge(attention);
            }
        }
    }

    fn notify(self, tag: String, title: &str, body: &str, keys: Vec<String>) {
        let side = self.side();
        let mut side = side.borrow_mut();
        if side.focused && !side.hidden && !side.tray.as_ref().is_some_and(Tray::shown) && self.model.peek().playing.is_none() {
            return;
        }
        let Some((clicks, _)) = side.clicks.clone() else { return };
        alert::show(&tag, title, body, &clicks);
        side.notified.insert(tag, keys);
    }

    /// Opens what the notification `tag` was about: its one tile, or the attention tiles of its batch.
    fn clicked(self, tag: &str) {
        let keys = self.side().borrow().notified.get(tag).cloned().unwrap_or_default();
        let Some(route) = route::of_notification(tag, &keys) else { return };
        self.dispatch(Event::ShowGrid);
        self.front();
        let mut ui = self.ui;
        ui.sheet.set_if_modified(None);
        ui.palette.set_if_modified(false);
        ui.menu.set_if_modified(None);
        ui.search.set_if_modified(String::new());
        let batch_of = |key: &str| self.model.peek().games.get(key).map(|g| g.batch_id.clone());
        match route {
            Route::Tile { key, .. } if batch_of(&key).is_some() => {
                ui.page.set(Page::Grid(Filter::Batch(batch_of(&key).unwrap_or_default())));
                ui.show.set_if_modified(Show::All);
                ui.selection.set(BTreeSet::from([key.clone()]));
                ui.cursor.set(Some(key));
            }
            Route::Tile { batch, .. } | Route::Attention(batch) => {
                let needs: BTreeSet<_> = self.model.peek().games.values().filter(|g| g.batch_id == batch && g.needs_attention()).filter_map(|g| g.need()).collect();
                match (needs.len(), needs.first()) {
                    (1, Some(need)) => {
                        ui.page.set(Page::Grid(Filter::Batch(batch)));
                        ui.show.set(Show::Need(*need));
                    }
                    (0, _) => {
                        ui.page.set(Page::Grid(Filter::Batch(batch)));
                        ui.show.set_if_modified(Show::All);
                    }
                    _ => {
                        ui.page.set(Page::Grid(Filter::Attention));
                        ui.show.set_if_modified(Show::All);
                    }
                }
            }
        }
    }

    /// Brings the manager window to the front, out of the notification area when it waits there.
    fn front(self) {
        self.unstow_quietly();
        native::unstow();
    }

    fn signal(self, signal: Signal) {
        match signal {
            Signal::Hidden(hidden) => self.side().borrow_mut().hidden = hidden,
            Signal::Minimized if !native::put_away() && !cfg!(target_os = "macos") => self.minimize(),
            Signal::Minimized => {}
            Signal::PopupLost => self.close_popup(),
            Signal::Focused(focused) => {
                toast::window_focused(focused);
                {
                    let side = self.side();
                    let mut side = side.borrow_mut();
                    side.focused = focused;
                    if focused {
                        side.hidden = false;
                    }
                }
                if focused {
                    native::in_front();
                    let mut regained = self.ui.regained;
                    regained.set(Some(std::time::Instant::now()));
                    self.unstow_quietly();
                    if cfg!(target_os = "windows") && self.model.peek().playing.is_some() {
                        self.dispatch(Event::ShowGrid);
                    }
                }
            }
        }
        self.set_away();
    }

    fn set_away(self) {
        let away = {
            let side = self.side();
            let side = side.borrow();
            side.hidden || side.tray.as_ref().is_some_and(Tray::shown)
        };
        self.watch(|w| w.away = away);
    }

    fn send_phone(self, text: String) {
        if self.failed() {
            return;
        }
        drive::note(format!("phone {}", text.replace('\n', " | ")));
        let side = self.side();
        if side.borrow().outbox.is_none() {
            let (tx, rx) = async_channel::unbounded::<phone::Outcome>();
            side.borrow_mut().outbox = Some(phone::Outbox::start(move |outcome| {
                let _ = tx.send_blocking(outcome);
            }));
            spawn_in_window(async move {
                while let Ok(outcome) = rx.recv().await {
                    self.dispatch(Event::PhoneOutcome(match outcome {
                        phone::Outcome::Arrived => None,
                        phone::Outcome::Lost(why) => Some(why),
                    }));
                }
            });
        }
        let refused = side.borrow().outbox.as_ref().map(|o| o.send(text));
        if let Some(Err(text)) = refused {
            side.borrow_mut().outbox = None;
            self.send_phone(text);
        }
    }

    fn check_fit(self, count: u32, memory_mb: u32) {
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send_blocking(fit::fit(count, memory_mb));
        });
        spawn_in_window(async move {
            if let Ok(Some(fit)) = rx.recv().await
                && !fit.fits()
            {
                self.dispatch(Event::Error(crate::app::model::fit_line(count, memory_mb, &fit)));
            }
        });
    }

    fn spread(&self, rt: &Rc<RefCell<Runtime>>) {
        let (playing, pids) = {
            let model = self.model.peek();
            (model.playing.clone(), model.session.pids.clone())
        };
        rt.borrow_mut().spread(playing.as_deref(), &pids);
    }

    fn read_usage(self, pids: Vec<(String, u32)>) {
        let pretend = drive::on();
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let readings: Vec<(String, u64)> = pids.into_iter().filter_map(|(key, pid)| fit::private_mb(pid).or_else(|| (pretend && pid == 0).then_some(1434)).map(|mb| (key, mb))).collect();
            let _ = tx.send_blocking(readings);
        });
        spawn_in_window(async move {
            if let Ok(readings) = rx.recv().await {
                self.dispatch(Event::Usage(readings));
            }
        });
    }

    fn read_memory(self) {
        if let Some(pretend) = drive::memory() {
            let used: u64 = {
                let m = self.model.peek();
                m.games.values().filter(|g| g.phase.has_process() && !matches!(g.phase, Phase::Starting { .. })).filter_map(|g| m.target(&g.batch_id)).map(|t| u64::from(t.memory_mb())).sum()
            };
            let memory = fit::Memory { total_mb: pretend.total_mb, free_mb: pretend.free_mb.saturating_sub(used) };
            spawn_in_window(async move { self.dispatch(Event::Memory(Some(memory))) });
            return;
        }
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = tx.send_blocking(fit::system_memory());
        });
        spawn_in_window(async move {
            if let Ok(memory) = rx.recv().await {
                self.dispatch(Event::Memory(memory));
            }
        });
    }

    fn reopen(self) {
        self.unstow();
        let mut page = self.ui.page;
        page.set(Page::Start);
    }

    /// A click on the tray icon: the card of the online connection-only accounts when any run, else the window.
    fn clicked_icon(self, anchor: Anchor) {
        let just_closed = self.side().borrow().popup_closed.is_some_and(|at| at.elapsed() < POPUP_TOGGLE);
        if just_closed {
            return;
        }
        let rows = popup::roster(&self.model.peek(), &self.faces.peek());
        if rows.is_empty() {
            return self.reopen();
        }
        let scale = *super::OS_SCALE.lock().unwrap_or_else(|e| e.into_inner());
        let (picks, theme) = {
            let side = self.side();
            let side = side.borrow();
            (side.tray.as_ref().filter(|t| t.shown()).map(Tray::picks), side.theme.map(|t| t.peek().clone()))
        };
        let (Some(picks), Some(theme)) = (picks, theme) else { return };
        if !self.side().borrow_mut().popup.begin() {
            return;
        }
        spawn(async move {
            let screen = popup::screen(anchor, scale).await;
            let id = popup::open(popup::config(rows, anchor, screen, theme, picks)).await;
            let orphan = self.side().borrow_mut().popup.opened(id);
            if let Some(orphan) = orphan {
                Platform::get().close_window(orphan);
            }
        });
    }

    /// Lends the manager window's theme to the cards that open beside it.
    pub fn lend_theme(self, theme: State<Rc<super::theme::Theme>>) {
        self.side().borrow_mut().theme = Some(theme);
    }

    fn close_popup(self) {
        let id = {
            let side = self.side();
            let mut side = side.borrow_mut();
            let (id, was) = side.popup.close();
            if was {
                side.popup_closed = Some(std::time::Instant::now());
            }
            id
        };
        if let Some(id) = id {
            Platform::get().close_window(id);
        }
    }

    /// Minimizing goes to the notification area instead of the taskbar, a driven window only notes it, and on macOS it
    /// goes to the Dock as everywhere there.
    pub fn minimize(self) {
        if cfg!(target_os = "macos") {
            return super::native::frame::minimize();
        }
        if drive::fenced("minimize", "main window") {
            return;
        }
        self.dispatch(Event::Minimized);
    }

    fn stow(self) {
        let tray = self.side().borrow_mut().tray.as_mut().is_some_and(Tray::show);
        if tray {
            self.set_away();
            native::stow();
        } else {
            native::hide();
        }
    }

    fn unstow(self) {
        if self.unstow_quietly() {
            native::unstow();
        }
    }

    /// Takes the icon out of the notification area, for a window that comes back; returns whether it was there.
    fn unstow_quietly(self) -> bool {
        let side = self.side();
        let mut side = side.borrow_mut();
        let Some(tray) = side.tray.as_mut().filter(|t| t.shown()) else { return false };
        tray.hide();
        side.hidden = false;
        drop(side);
        self.set_away();
        true
    }

    fn explain_tray(self) {
        let up = self.side().borrow_mut().tray.as_mut().is_some_and(Tray::show);
        if !up || self.ui.sheet.peek().is_some() {
            let card = self.side().borrow_mut().explaining.take();
            if card.is_some() && *self.ui.sheet.peek() == card {
                sheet::close(self.ui);
            }
            self.stow();
            return;
        }
        let text = if cfg!(target_os = "windows") { tr("Solange Spiele laufen, findest du Manycraft im Infobereich der Taskleiste.") } else { tr("Solange Spiele laufen, findest du Manycraft im Infobereich.") };
        let ok = sheet::Primary { label: tr("Verstanden"), disabled: None, danger: false, busy: false, run: EventHandler::new(move |_| {
            self.side().borrow_mut().explaining = None;
            sheet::close(self.ui);
            self.dispatch(Event::TrayExplained);
        }) };
        let card = sheet::Card::new("tray", tr("Manycraft läuft weiter")).message(text).primary(ok).inform().width(super::theme::frame::SHEET * 0.8).into_element();
        self.side().borrow_mut().explaining = Some(sheet::Sheet(card.clone()));
        sheet::open(self.ui, card);
    }

    fn offer_import(self, paths: Vec<std::path::PathBuf>) {
        spawn_in_window(async move {
            while self.ui.sheet.peek().is_some() {
                after(SHEET_WAIT).await;
            }
            super::sheets::dropped::offer(self, paths);
        });
    }

    fn ask_quit(self, running: usize) {
        self.unstow();
        let title = if running == 1 { tr("1 Spiel läuft noch") } else { trf("%lld Spiele laufen noch", &[&running]) };
        let (keepable, linked) = {
            let model = self.model.peek();
            (model.games.values().any(|g| g.phase.is_running() && !g.connection), model.games.values().any(|g| g.phase.is_running() && g.connection))
        };
        let message = match (keepable, running == 1) {
            (true, false) if linked => tr("Beim nächsten Start findet Manycraft die Spiele mit Fenster wieder. Die ohne Fenster trennen sich beim Beenden."),
            (false, true) => tr("Ohne Spielfenster bleibt es nicht verbunden: Beim Beenden trennt es sich."),
            (false, false) => tr("Ohne Spielfenster bleiben sie nicht verbunden: Beim Beenden trennen sie sich."),
            (true, true) => tr("Beim nächsten Start findet Manycraft es wieder."),
            (true, false) => tr("Beim nächsten Start findet Manycraft sie wieder."),
        };
        let lost = crate::app::reduce::protected(&self.model.peek());
        let message = match crate::view::updates::protected_line(lost) {
            Some(line) => format!("{message} {line}"),
            None => message,
        };
        let end = sheet::Primary { label: tr("Alle beenden"), disabled: None, danger: true, busy: false, run: EventHandler::new(move |_| {
            sheet::close(self.ui);
            self.dispatch(Event::QuitChosen { keep: false });
        }) };
        let keep = sheet::Primary { label: tr("Weiterlaufen lassen"), disabled: None, danger: false, busy: false, run: EventHandler::new(move |_| {
            sheet::close(self.ui);
            self.dispatch(Event::QuitChosen { keep: true });
        }) };
        let card = sheet::Card::new("quit", title).message(message).width(super::theme::frame::SHEET * 0.8);
        sheet::open(self.ui, if keepable { card.secondary(end).primary(keep) } else { card.primary(end) });
    }

    /// Tells the core and the fake fleet which games have a tile on screen.
    pub fn set_visible(self, keys: HashSet<String>) {
        if self.model.peek().session.visible == keys {
            return;
        }
        if let Some(rt) = self.runtime() {
            rt.borrow().share_visible(keys.clone());
        }
        self.dispatch(Event::Visible(keys));
    }

    /// Ends or leaves the games as the user chose, at the end of the run.
    pub fn close(self) {
        awake::set(false);
        discord::set(None);
        if let Some(rt) = self.runtime() {
            let rt = rt.borrow();
            match rt.close() {
                Ok(closing) => drop(closing.join()),
                Err(_) if rt.keep_games => rt.backend.leave(),
                Err(_) => rt.backend.quit(),
            }
        }
    }
}

/// The context hook for the store.
pub fn use_store() -> Store {
    use_consume::<Store>()
}

/// The newest preview frame of game `key`; a new frame redraws only the components that asked for it.
pub fn use_preview(key: &str) -> Option<ImageHandle> {
    let store = use_store();
    let frame = use_hook(|| {
        let frame = State::create(store.previews.peek().get(key).cloned());
        store.side().borrow_mut().watchers.entry(key.to_owned()).or_default().push(frame);
        frame
    });
    let k = key.to_owned();
    use_drop(move || {
        let side = store.side();
        let mut side = side.borrow_mut();
        if let Some(list) = side.watchers.get_mut(&k) {
            list.retain(|w| *w != frame);
            if list.is_empty() {
                side.watchers.remove(&k);
            }
        }
    });
    frame.read().clone()
}

/// Empties the bins of instances and mods of what lies there longer than they keep it, unless another Manycraft runs.
fn purge_trash() {
    use crate::core::{bin, content, instance, trash};
    if !crate::core::updater::install::running_alone() {
        return;
    }
    if let Err(e) = instance::purge_stale(bin::KEPT) {
        eprintln!("trash: {e:#}");
    }
    if let Err(e) = crate::core::batch::purge_stale(bin::KEPT) {
        eprintln!("trash: {e:#}");
    }
    if let Err(e) = content::purge_stale(bin::KEPT) {
        eprintln!("mod trash: {e:#}");
    }
    if let Err(e) = trash::purge_stale(&instance::instances_dir(), bin::KEPT) {
        eprintln!("trash: {e:#}");
    }
}

fn effect_name(effect: &Effect) -> String {
    let text = format!("{effect:?}");
    text.split([' ', '(', '{']).next().unwrap_or_default().to_owned()
}
