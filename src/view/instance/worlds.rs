use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use freya::elements::image::ImageHandle;
use freya::engine::prelude::AlphaType;
use freya::prelude::*;
use uuid::Uuid;

use super::{Facts, actions, use_extras};

mod servers;
use crate::app::event::Event as AppEvent;
use crate::core::fleet::Quick;
use crate::core::i18n::{tr, trf};
use crate::core::instance::{Final, Instance, games_dir};
use crate::core::snapshot::{self, Snapshot};
use crate::core::worlds::{self, Backup, Mode, Progress, Removed, Server, World};
use crate::app::forms::{self, Problem, bytes, stamp, when};
use crate::view::commands::{Extra, Shortcut};
use crate::view::icons::{Icon, icon};
use crate::view::kit::button::Button;
use crate::view::kit::field::{self, Field};
use crate::view::kit::menu::{self, Item, Menu};
use crate::view::kit::more::More;
use crate::view::kit::row::Row;
use crate::view::kit::sheet::{self, Card, Primary};
use crate::view::kit::text::{figure, heading, line, mono, para, secondary, strong};
use crate::view::kit::{Bounds, Live, after, button_focused, off_ui, toast, use_theme};
use crate::view::native;
use crate::view::store::{Store, use_store};
use crate::view::theme::{Theme, control, files, font, frame, iconsize, space, state, tile};

/// What undoing a change to the files of an instance brings back.
enum FileUndo {
    /// A world or screenshot went to the instance's trash as `entry`.
    Deleted { instance: String, entry: String },
    /// A backup replaced the world at `world`; the world before went to the trash as `replaced`, if there was one.
    Restored { instance: String, world: PathBuf, replaced: Option<String> },
    /// A world was copied to `world`.
    Copied { instance: String, world: PathBuf },
}

const TICK: Duration = Duration::from_millis(120);
const DOUBLE: Duration = Duration::from_millis(400);
const EXTRA_ROWS: usize = 5;
const NARROW: f32 = 760.;
const BAR: f32 = control::M + 2. * space::L;

fn inset(height: f32) -> f32 {
    height - 2. * frame::RING
}

thread_local! {
    static BACK: RefCell<Option<(String, PathBuf)>> = const { RefCell::new(None) };
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Doing {
    BackUp,
    Restore,
    Copy,
    Delete,
    Import,
}

#[derive(Clone)]
struct Work {
    doing: Doing,
    progress: Arc<Progress>,
}

#[derive(Clone)]
enum Outcome {
    Done(String),
    Failed(Problem),
}

#[derive(Clone)]
enum Slot {
    World(World),
    Lone(Backup),
}

impl Slot {
    fn key(&self) -> &Path {
        match self {
            Self::World(w) => &w.dir,
            Self::Lone(b) => &b.path,
        }
    }
}

type Pixels = (PathBuf, u32, u32, Vec<u8>);

struct Read {
    worlds: Vec<World>,
    backups: Vec<Backup>,
    snaps: Vec<Snapshot>,
    icons: Vec<Pixels>,
    servers: Vec<Server>,
    server_icons: Vec<(String, servers::Picture)>,
}

fn read(dir: &Path) -> Read {
    let worlds = worlds::list(dir);
    let mut backups = worlds::backups(dir);
    backups.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| b.path.cmp(&a.path)));
    let icons = worlds
        .iter()
        .filter_map(|w| {
            let path = w.icon.as_ref()?;
            let picture = crate::core::shots::thumbnail(path, files::WORLD_ICON_PX, files::WORLD_ICON_PX).ok()?;
            Some((w.dir.clone(), picture.width(), picture.height(), picture.into_raw()))
        })
        .collect();
    let snaps = snapshot::list(dir);
    let servers = worlds::servers(&dir.join("servers.dat"));
    let server_icons = servers.iter().filter_map(|s| Some((s.address.clone(), crate::core::ping::icon(s.icon.as_deref()?)?))).collect();
    Read { worlds, backups, snaps, icons, servers, server_icons }
}

#[derive(Clone)]
struct Scan {
    id: String,
    worlds: Vec<World>,
    backups: Vec<Backup>,
    snaps: Vec<Snapshot>,
    icons: HashMap<PathBuf, ImageHandle>,
    sizes: HashMap<PathBuf, u64>,
    servers: Vec<Server>,
    server_icons: HashMap<String, ImageHandle>,
}

impl Scan {
    fn slots(&self) -> Vec<Slot> {
        let mut slots: Vec<Slot> = self.worlds.iter().cloned().map(Slot::World).collect();
        let mut seen: Vec<(Uuid, &str)> = self.worlds.iter().map(|w| (w.account, w.folder.as_str())).collect();
        for b in &self.backups {
            if !seen.contains(&(b.account, b.folder.as_str())) {
                seen.push((b.account, b.folder.as_str()));
                slots.push(Slot::Lone(b.clone()));
            }
        }
        slots
    }

    fn backups_of(&self, account: Uuid, folder: &str) -> Vec<Backup> {
        self.backups.iter().filter(|b| b.account == account && b.folder == folder).cloned().collect()
    }

    fn backups_for(&self, slot: &Slot) -> Vec<Backup> {
        match slot {
            Slot::World(w) => self.backups_of(w.account, &w.folder),
            Slot::Lone(b) => self.backups_of(b.account, &b.folder),
        }
    }
}

fn index_of(selected: &Option<PathBuf>, slots: &[Slot]) -> Option<usize> {
    let found = selected.as_ref().and_then(|k| slots.iter().position(|s| s.key() == k.as_path()));
    found.or(if slots.is_empty() { None } else { Some(0) })
}

fn mode_label(mode: Mode) -> String {
    match mode {
        Mode::Survival => tr("Überleben"),
        Mode::Creative => tr("Kreativ"),
        Mode::Adventure => tr("Abenteuer"),
        Mode::Spectator => tr("Zuschauer"),
    }
}

fn reveal(mut scroll: ScrollController, at: usize, view: f32) {
    let top = at as f32 * files::WORLD_ROW;
    let now = -scroll.position().y;
    if top < now {
        scroll.scroll_to_y(-(top as i32));
    } else if top + files::WORLD_ROW > now + view {
        scroll.scroll_to_y(-((top + files::WORLD_ROW - view).ceil() as i32));
    }
}

/// Whether a row can be played now, and how.
#[derive(Clone)]
enum Go {
    Ready(EventHandler<()>),
    Off(String),
}

#[derive(Clone)]
struct Page {
    store: Store,
    id: String,
    dir: PathBuf,
    accounts: Vec<(Uuid, String)>,
    busy: Vec<(Uuid, String)>,
    expired: Vec<Uuid>,
    pick: Option<Uuid>,
    target: Option<Uuid>,
    quick_ok: bool,
    scan: State<Option<Rc<Scan>>>,
    view: State<f32>,
    scroll: ScrollController,
    server_scroll: ScrollController,
    server_view: State<f32>,
    selected: State<Option<PathBuf>>,
    server: State<Option<usize>>,
    fresh: State<Option<String>>,
    writing: State<bool>,
    refresh: State<u64>,
    work: State<HashMap<PathBuf, Work>>,
    outcome: State<Option<Outcome>>,
    details: State<bool>,
    tick: State<u64>,
    last: State<Option<(PathBuf, Instant)>>,
}

impl Page {
    fn with_scan<R>(&self, f: impl FnOnce(&Scan) -> R) -> Option<R> {
        let guard = self.scan.try_peek()?;
        let scan: &Option<Rc<Scan>> = &guard;
        scan.as_ref().map(|s| f(s))
    }

    fn slots(&self) -> Vec<Slot> {
        self.with_scan(Scan::slots).unwrap_or_default()
    }

    fn index(&self, slots: &[Slot]) -> Option<usize> {
        if self.server.try_peek().is_some_and(|s| s.is_some()) {
            return None;
        }
        let selected = self.selected.try_peek().and_then(|s| s.clone());
        index_of(&selected, slots)
    }

    fn slot(&self, key: &Path) -> Option<Slot> {
        self.slots().into_iter().find(|s| s.key() == key)
    }

    fn world(&self, dir: &Path) -> Option<World> {
        match self.slot(dir)? {
            Slot::World(w) => Some(w),
            Slot::Lone(_) => None,
        }
    }

    fn backup(&self, path: &Path) -> Option<Backup> {
        self.with_scan(|s| s.backups.iter().find(|b| b.path == path).cloned()).flatten()
    }

    fn backups_for(&self, slot: &Slot) -> Vec<Backup> {
        self.with_scan(|s| s.backups_for(slot)).unwrap_or_default()
    }

    fn target(&self, backup: &Backup) -> (PathBuf, PathBuf) {
        let game = games_dir(&self.dir).join(backup.account.simple().to_string());
        let world = game.join("saves").join(&backup.folder);
        (game, world)
    }

    fn account_name(&self, id: Uuid) -> String {
        self.accounts.iter().find(|(a, _)| *a == id).map_or_else(|| tr("Entfernter Account"), |(_, n)| n.clone())
    }

    fn playing(&self, account: Uuid) -> bool {
        self.store.model.peek().games.values().any(|g| g.instance_id == self.id && g.account_id == account && g.phase.is_active())
    }

    fn quick(&self, account: Uuid, quick: Quick) -> EventHandler<()> {
        let (store, instance) = (self.store, self.id.clone());
        EventHandler::new(move |_| store.dispatch(AppEvent::QuickPlay { instance: instance.clone(), account, quick: quick.clone() }))
    }

    fn blocked(&self, account: Uuid) -> Option<String> {
        if !self.quick_ok {
            return Some(tr("Direkt starten geht erst ab Minecraft 1.20."));
        }
        if let Some((_, place)) = self.busy.iter().find(|(a, _)| *a == account) {
            return Some(trf("Läuft in %@", &[place]));
        }
        self.expired.contains(&account).then(|| tr("Die Anmeldung ist abgelaufen."))
    }

    /// How world `w` opens in its own account's game, or None while that game runs or the account is gone.
    fn play_world(&self, w: &World, working: bool) -> Option<Go> {
        if !self.accounts.iter().any(|(a, _)| *a == w.account) || self.playing(w.account) {
            return None;
        }
        if working {
            return Some(Go::Off(tr("Warte, bis das fertig ist.")));
        }
        Some(match self.blocked(w.account) {
            Some(why) => Go::Off(why),
            None => Go::Ready(self.quick(w.account, Quick::World(w.folder.clone()))),
        })
    }

    /// How server `address` opens, with the account Play starts.
    fn play_server(&self, address: &str) -> Go {
        let Some(account) = self.pick else { return Go::Off(tr("Alle Accounts beschäftigt")) };
        if self.playing(account) {
            return Go::Off(tr("Spiel läuft"));
        }
        match self.blocked(account) {
            Some(why) => Go::Off(why),
            None => Go::Ready(self.quick(account, Quick::Server(address.to_owned()))),
        }
    }

    fn ask_import(&self) {
        let page = self.clone();
        spawn_in_window(async move {
            let title = tr("Welt hinzufügen");
            let Some(picked) = off_ui(move || native::pick_files(&title, &tr("Welten"), &["zip"], true)).await else { return };
            page.import(picked);
        });
    }

    /// Copies each world folder or .zip in `paths` into the game folder of the account Play starts.
    fn import(&self, paths: Vec<PathBuf>) {
        let Some(account) = self.target else {
            self.refuse(tr("Füge zuerst einen Account hinzu."));
            return;
        };
        let game = games_dir(&self.dir).join(account.simple().to_string());
        for source in paths {
            if self.working(&source) {
                continue;
            }
            let progress = self.begin(source.clone(), Doing::Import);
            let (page, game, id) = (self.clone(), game.clone(), self.id.clone());
            let name = source.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            spawn_in_window(async move {
                let from = source.clone();
                let result = off_ui(move || worlds::import(&from, &game, &progress)).await;
                let what = trf("„%@“ wurde nicht hinzugefügt.", &[&name]);
                match result {
                    Some(Ok(world)) => {
                        let shown = world.file_name().map_or_else(|| name.clone(), |n| n.to_string_lossy().into_owned());
                        BACK.with(|b| *b.borrow_mut() = Some((id.clone(), world.clone())));
                        toast::show(page.store.ui, trf("„%@“ hinzugefügt.", &[&shown]), Some(EventHandler::new({
                            let (store, id, world) = (page.store, id.clone(), world.clone());
                            move |_| undo(store, shown.clone(), FileUndo::Copied { instance: id.clone(), world: world.clone() })
                        })));
                        page.end(&source, None);
                    }
                    Some(Err(e)) => page.end(&source, Some(Outcome::Failed(forms::explain_as(what, &e)))),
                    None => page.end(&source, Some(Outcome::Failed(Problem::plain(what)))),
                }
            });
        }
    }

    fn add_blocked(&self) -> Option<String> {
        if self.target.is_none() {
            return Some(tr("Füge zuerst einen Account hinzu."));
        }
        self.importing().map(|_| tr("Warte, bis das fertig ist."))
    }

    fn importing(&self) -> Option<String> {
        let work = self.work.try_peek()?;
        work.values().find(|w| w.doing == Doing::Import).map(work_text)
    }

    fn copy_targets(&self, account: Uuid) -> Vec<(Uuid, String)> {
        let mut targets: Vec<(Uuid, String)> = self.accounts.iter().filter(|(a, _)| *a != account).cloned().collect();
        targets.sort_by_key(|(_, n)| n.to_lowercase());
        targets
    }

    fn busy(&self, slot: &Slot) -> Option<Work> {
        let work = self.work.try_peek()?;
        match slot {
            Slot::World(w) => work.get(&w.dir).cloned(),
            Slot::Lone(b) => work.get(&self.target(b).1).cloned(),
        }
    }

    fn select(&self, key: PathBuf) {
        let moved = self.selected.try_peek().is_some_and(|s| s.as_deref() != Some(key.as_path()));
        if moved && self.outcome.try_peek().is_some_and(|o| matches!(*o, Some(Outcome::Done(_)))) {
            self.outcome.soft(|o| *o = None);
        }
        self.selected.soft(|s| *s = Some(key));
        self.server.soft(|s| *s = None);
        self.fresh.soft(|f| *f = None);
    }

    fn pick_server(&self, at: usize) {
        self.server.soft(|s| *s = Some(at));
        self.selected.soft(|s| *s = None);
        self.fresh.soft(|f| *f = None);
    }

    fn pick(&self, slots: &[Slot], at: usize, scroll: ScrollController, view: f32) {
        let Some(slot) = slots.get(at) else { return };
        self.select(slot.key().to_path_buf());
        reveal(scroll, at, view);
    }

    fn step(&self, by: isize, scroll: ScrollController, view: f32) -> bool {
        let slots = self.slots();
        if slots.is_empty() {
            return false;
        }
        let at = self.index(&slots).map_or(0, |at| at.saturating_add_signed(by).min(slots.len() - 1));
        self.pick(&slots, at, scroll, view);
        true
    }

    fn key(&self, e: &KeyboardEventData, scroll: ScrollController, view: f32) -> bool {
        if self.store.ui.layered() || field::typing() {
            return false;
        }
        if Shortcut::primary(Code::Backspace).matches(e) {
            return self.act_on_selected(|page, slot| {
                if let Slot::World(w) = slot {
                    page.ask_delete(&w.dir);
                }
            });
        }
        if !e.modifiers.is_empty() {
            return false;
        }
        if self.server.try_peek().is_some_and(|s| s.is_some()) {
            return false;
        }
        let rows = ((view / files::WORLD_ROW).floor() as isize).max(1);
        match &e.key {
            Key::Named(NamedKey::ArrowUp) => self.step(-1, scroll, view),
            Key::Named(NamedKey::ArrowDown) => self.step(1, scroll, view),
            Key::Named(NamedKey::PageUp) => self.step(-rows, scroll, view),
            Key::Named(NamedKey::PageDown) => self.step(rows, scroll, view),
            Key::Named(NamedKey::Home) => self.step(isize::MIN / 2, scroll, view),
            Key::Named(NamedKey::End) => self.step(isize::MAX / 2, scroll, view),
            Key::Named(NamedKey::Enter) if !button_focused() => self.act_on_selected(|page, slot| page.open(slot.key())),
            _ => false,
        }
    }

    fn act_on_selected(&self, act: impl FnOnce(&Page, &Slot)) -> bool {
        let slots = self.slots();
        let Some(slot) = self.index(&slots).and_then(|at| slots.get(at)) else { return false };
        act(self, slot);
        true
    }

    fn press(&self, key: PathBuf) {
        self.select(key.clone());
        let now = Instant::now();
        let last: Option<(PathBuf, Instant)> = self.last.try_peek().and_then(|l| l.clone());
        let double = last.is_some_and(|(k, at)| k == key && now.duration_since(at) < DOUBLE);
        self.last.soft(|l| *l = if double { None } else { Some((key.clone(), now)) });
        if double {
            self.open(&key);
        }
    }

    fn open(&self, key: &Path) {
        if key.extension().is_some_and(|x| x == "zip") {
            native::reveal(key);
        } else {
            native::open(key);
        }
    }

    fn open_backups(&self) {
        let dir = worlds::backups_dir(&self.dir);
        spawn_in_window(async move {
            let made = dir.clone();
            if let Some(Ok(())) = off_ui(move || std::fs::create_dir_all(&made)).await {
                native::open(&dir);
            }
        });
    }

    fn begin(&self, key: PathBuf, doing: Doing) -> Arc<Progress> {
        let progress = Arc::new(Progress::default());
        let first = self.work.try_peek().is_some_and(|w| w.is_empty());
        self.work.soft(|w| {
            w.insert(key, Work { doing, progress: progress.clone() });
        });
        self.outcome.soft(|o| *o = None);
        self.details.soft(|d| *d = false);
        if first {
            let (work, tick) = (self.work, self.tick);
            spawn_in_window(async move {
                loop {
                    after(TICK).await;
                    if work.try_peek().is_none_or(|w| w.is_empty()) {
                        break;
                    }
                    tick.soft(|t| *t += 1);
                }
            });
        }
        progress
    }

    fn end(&self, key: &Path, outcome: Option<Outcome>) {
        self.work.soft(|w| {
            w.remove(key);
        });
        if let Some(Outcome::Failed(problem)) = &outcome
            && self.outcome.try_peek().is_none()
        {
            toast::show(self.store.ui, problem.text.clone(), None);
        }
        self.outcome.soft(|o| *o = outcome);
        self.details.soft(|d| *d = false);
        actions::changed(self.store);
    }

    fn refuse(&self, text: String) {
        self.outcome.soft(|o| *o = Some(Outcome::Failed(Problem::plain(text))));
        self.details.soft(|d| *d = false);
    }

    fn working(&self, key: &Path) -> bool {
        self.work.try_peek().is_none_or(|w| w.contains_key(key))
    }

    fn ask_back_up(&self, dir: &Path) {
        let Some(world) = self.world(dir) else { return };
        if self.working(&world.dir) {
            return;
        }
        if !self.playing(world.account) {
            self.back_up(world);
            return;
        }
        let page = self.clone();
        spawn_in_window(async move {
            let probe = world.dir.clone();
            let open = off_ui(move || worlds::is_open(&probe)).await.unwrap_or(true);
            if page.working(&world.dir) {
                return;
            }
            if open {
                page.refuse(tr("Die Welt ist gerade im Spiel geöffnet. Verlasse sie zuerst."));
                return;
            }
            let title = trf("„%@“ trotzdem sichern?", &[&world.name()]);
            let message = tr("Das Spiel dieses Accounts läuft. Öffnet es die Welt während der Sicherung, fehlt in der Sicherung vielleicht etwas.");
            let again = page.clone();
            sheet::confirm(page.store.ui, "instance.worlds.backup.confirm", title, message, tr("Trotzdem sichern"), false, move |_| again.back_up(world.clone()));
        });
    }

    fn back_up(&self, world: World) {
        let key = world.dir.clone();
        let name = world.name().to_owned();
        let dir = self.dir.clone();
        let progress = self.begin(key.clone(), Doing::BackUp);
        let page = self.clone();
        spawn_in_window(async move {
            let result = off_ui(move || worlds::back_up(&dir, &world, &progress)).await;
            let what = trf("„%@“ wurde nicht gesichert.", &[&name]);
            let outcome = match result {
                Some(Ok(_)) => Outcome::Done(trf("„%@“ gesichert.", &[&name])),
                Some(Err(e)) => Outcome::Failed(forms::explain_as(what, &e)),
                None => Outcome::Failed(Problem::plain(what)),
            };
            page.end(&key, Some(outcome));
        });
    }

    fn ask_restore(&self, path: &Path) {
        let Some(backup) = self.backup(path) else { return };
        let (game, world) = self.target(&backup);
        if self.working(&world) {
            return;
        }
        let page = self.clone();
        spawn_in_window(async move {
            let probe = world.clone();
            let open = off_ui(move || worlds::is_open(&probe)).await.unwrap_or(true);
            if page.working(&world) {
                return;
            }
            if open {
                page.refuse(tr("Die Welt ist gerade im Spiel geöffnet. Verlasse sie zuerst."));
            } else {
                page.confirm_restore(backup, game, world);
            }
        });
    }

    fn confirm_restore(&self, backup: Backup, game: PathBuf, world: PathBuf) {
        let at = stamp(backup.at);
        let message = if self.world(&world).is_some() {
            trf("Die Welt kommt auf den Stand vom %@. Die jetzige kommt in den Papierkorb, das lässt sich gleich danach rückgängig machen.", &[&at])
        } else {
            trf("Die Welt kommt mit dem Stand vom %@ zurück.", &[&at])
        };
        let title = trf("„%@“ wiederherstellen?", &[&backup.name]);
        let page = self.clone();
        sheet::confirm(self.store.ui, "instance.worlds.restore.confirm", title, message, tr("Wiederherstellen"), false, move |_| page.restore(backup.clone(), game.clone(), world.clone()));
    }

    fn restore(&self, backup: Backup, game: PathBuf, world: PathBuf) {
        let dir = self.dir.clone();
        let (id, name) = (self.id.clone(), backup.name.clone());
        let progress = self.begin(world.clone(), Doing::Restore);
        let page = self.clone();
        spawn_in_window(async move {
            let result = off_ui(move || worlds::restore(&dir, &backup, &game, &progress)).await;
            let what = trf("„%@“ wurde nicht wiederhergestellt.", &[&name]);
            match result {
                Some(Ok(restored)) => {
                    let at = restored.world.clone();
                    page.selected.soft(|s| *s = Some(at));
                    offer(page.store, name, FileUndo::Restored { instance: id, world: restored.world, replaced: restored.replaced });
                    page.end(&world, None);
                }
                Some(Err(e)) => page.end(&world, Some(Outcome::Failed(forms::explain_as(what, &e)))),
                None => page.end(&world, Some(Outcome::Failed(Problem::plain(what)))),
            }
        });
    }

    fn copy(&self, dir: &Path, account: Uuid) {
        let Some(world) = self.world(dir) else { return };
        if self.working(&world.dir) || world.account == account {
            return;
        }
        let game = games_dir(&self.dir).join(account.simple().to_string());
        if std::fs::canonicalize(game.join("saves")).ok().is_some_and(|to| world.dir.parent().and_then(|from| std::fs::canonicalize(from).ok()) == Some(to)) {
            return;
        }
        let (key, name, id) = (world.dir.clone(), world.name().to_owned(), self.id.clone());
        let progress = self.begin(key.clone(), Doing::Copy);
        let page = self.clone();
        spawn_in_window(async move {
            let result = off_ui(move || worlds::copy_to(&world, &game, &progress)).await;
            let what = trf("„%@“ wurde nicht kopiert.", &[&name]);
            match result {
                Some(Ok(copy)) => {
                    offer(page.store, name, FileUndo::Copied { instance: id, world: copy });
                    page.end(&key, None);
                }
                Some(Err(e)) => page.end(&key, Some(Outcome::Failed(forms::explain_as(what, &e)))),
                None => page.end(&key, Some(Outcome::Failed(Problem::plain(what)))),
            }
        });
    }

    fn ask_delete(&self, dir: &Path) {
        let Some(world) = self.world(dir) else { return };
        if self.working(&world.dir) {
            return;
        }
        let title = trf("„%@“ löschen?", &[&world.name()]);
        let page = self.clone();
        sheet::confirm(self.store.ui, "instance.worlds.delete.confirm", title, tr("Die Welt kommt in den Papierkorb und bleibt dort 7 Tage."), tr("Löschen"), true, move |_| page.delete(world.clone()));
    }

    fn delete(&self, world: World) {
        let dir = self.dir.clone();
        let (id, key, name) = (self.id.clone(), world.dir.clone(), world.name().to_owned());
        self.begin(key.clone(), Doing::Delete);
        let page = self.clone();
        let path = key.clone();
        spawn_in_window(async move {
            let result = off_ui(move || worlds::delete(&dir, &path)).await;
            let what = trf("„%@“ wurde nicht gelöscht.", &[&name]);
            match result {
                Some(Ok(entry)) => {
                    let slots = page.slots();
                    if let Some(at) = slots.iter().position(|s| s.key() == key.as_path())
                        && page.index(&slots) == Some(at)
                    {
                        let next = slots.get(at + 1).or_else(|| at.checked_sub(1).and_then(|p| slots.get(p)));
                        let next = next.map(|s| s.key().to_path_buf());
                        page.selected.soft(|s| *s = next);
                    }
                    offer(page.store, name, FileUndo::Deleted { instance: id, entry });
                    page.end(&key, None);
                }
                Some(Err(e)) => page.end(&key, Some(Outcome::Failed(forms::explain_as(what, &e)))),
                None => page.end(&key, Some(Outcome::Failed(Problem::plain(what)))),
            }
        });
    }

    fn recheck(&self) {
        let mut refresh = self.refresh;
        let next = *refresh.peek() + 1;
        refresh.set(next);
    }

    fn servers_file(&self) -> PathBuf {
        self.dir.join("servers.dat")
    }

    fn servers_blocked(&self) -> Option<String> {
        if games_running(self.store, &self.id) {
            return Some(tr("Solange ein Spiel dieser Instanz läuft, bleibt die Serverliste, wie sie ist. Das Spiel würde sie beim Beenden überschreiben."));
        }
        if let Some(why) = super::blocked(self.store, &self.id) {
            return Some(why);
        }
        self.writing.try_peek().is_some_and(|w| *w).then(|| tr("Warte, bis das fertig ist."))
    }

    fn ask_add_server(&self) {
        if let Some(why) = self.servers_blocked() {
            toast::show(self.store.ui, why, None);
            return;
        }
        let taken = self.with_scan(|s| s.servers.iter().map(|s| s.address.to_lowercase()).collect()).unwrap_or_default();
        sheet::open(self.store.ui, AddServer { page: self.clone(), taken });
    }

    fn add_server(&self, name: String, address: String) {
        if let Some(why) = self.servers_blocked() {
            toast::show(self.store.ui, why, None);
            return;
        }
        self.writing.soft(|w| *w = true);
        let (page, path) = (self.clone(), self.servers_file());
        let shown = if name.trim().is_empty() { address.clone() } else { name.clone() };
        spawn_in_window(async move {
            let result = off_ui(move || worlds::add_server(&path, &name, &address)).await;
            page.writing.soft(|w| *w = false);
            let what = trf("„%@“ wurde nicht hinzugefügt.", &[&shown]);
            match result {
                Some(Ok(added)) => {
                    page.fresh.soft(|f| *f = Some(added.address.clone()));
                    offer_added(page.clone(), added);
                }
                Some(Err(e)) => {
                    toast::show(page.store.ui, forms::explain_as(what, &e).text, None);
                }
                None => {
                    toast::show(page.store.ui, what, None);
                }
            }
            actions::changed(page.store);
        });
    }

    fn remove_server(&self, server: Server) {
        if let Some(why) = self.servers_blocked() {
            toast::show(self.store.ui, why, None);
            return;
        }
        self.writing.soft(|w| *w = true);
        let (page, path) = (self.clone(), self.servers_file());
        spawn_in_window(async move {
            let gone = server.clone();
            let result = off_ui(move || worlds::remove_server(&path, &gone)).await;
            page.writing.soft(|w| *w = false);
            let what = trf("„%@“ wurde nicht entfernt.", &[&server.name]);
            match result {
                Some(Ok(back)) => {
                    page.server.soft(|s| *s = None);
                    offer_server(page.clone(), server.name, back);
                }
                Some(Err(e)) => {
                    toast::show(page.store.ui, forms::explain_as(what, &e).text, None);
                }
                None => {
                    toast::show(page.store.ui, what, None);
                }
            }
            actions::changed(page.store);
        });
    }

    fn server_items(&self, server: &Server, go: &Go) -> Vec<Item> {
        let mut items = Vec::new();
        if let Go::Ready(run) = go {
            let run = run.clone();
            items.push(Item::new("instance.servers.menu.play", trf("Auf „%@“ spielen", &[&server.name]), move |_| run.call(())));
            items.push(Item::Separator);
        }
        let server = server.clone();
        items.push(self.item("instance.servers.menu.remove".into(), tr("Entfernen"), move |page| page.remove_server(server.clone())).shortcut(Shortcut::bare(Code::Delete).label()).danger());
        items
    }

    fn open_server_menu(&self, at: usize, server: &Server, go: &Go, pos: (f32, f32)) {
        self.pick_server(at);
        menu::open(self.store.ui, Menu::at(self.server_items(server, go), pos));
    }

    fn restore_snapshot(&self, snap: Snapshot) {
        super::snapshots::ask_restore(self.store, &self.id, snap);
    }

    fn line(&self, slot: &Slot, scan: &Scan) -> String {
        match slot {
            Slot::World(w) => {
                let mut parts = vec![self.account_name(w.account)];
                if w.level.hardcore {
                    parts.push(tr("Hardcore"));
                } else if let Some(mode) = w.level.mode {
                    parts.push(mode_label(mode));
                }
                if let Some(at) = w.level.last_played {
                    parts.push(when(at.div_euclid(1000)));
                }
                if let Some(size) = scan.sizes.get(&w.dir) {
                    parts.push(bytes(*size));
                }
                parts.join(" · ")
            }
            Slot::Lone(b) => [tr("Nur als Sicherung"), self.account_name(b.account), when(b.at)].join(" · "),
        }
    }

    fn item(&self, id: String, label: String, run: impl Fn(&Page) + 'static) -> Item {
        let page = self.clone();
        Item::new(id, label, move |_| run(&page))
    }

    fn restore_items(&self, backups: &[Backup]) -> Vec<Item> {
        backups
            .iter()
            .enumerate()
            .map(|(n, b)| {
                let what = format!("{} · {}", stamp(b.at), bytes(b.size));
                let label = trf("Wiederherstellen: %@", &[&what]);
                let path = b.path.clone();
                self.item(format!("instance.worlds.restore.{n}"), label, move |page| page.ask_restore(&path))
            })
            .collect()
    }

    fn copy_items(&self, world: &World) -> Vec<Item> {
        self.copy_targets(world.account)
            .into_iter()
            .map(|(account, name)| {
                let label = trf("Kopieren zu: %@", &[&name]);
                let path = world.dir.clone();
                self.item(format!("instance.worlds.copy.{}", account.simple()), label, move |page| page.copy(&path, account))
            })
            .collect()
    }

    fn menu_items(&self, slot: &Slot) -> Vec<Item> {
        let key = slot.key().to_path_buf();
        let mut items = vec![self.item("instance.worlds.menu.open".into(), tr("Ordner öffnen"), move |page| page.open(&key))];
        if let Slot::World(w) = slot {
            let path = w.dir.clone();
            items.push(self.item("instance.worlds.menu.backup".into(), tr("Sicherung erstellen"), move |page| page.ask_back_up(&path)).shortcut(Shortcut::primary(Code::KeyS).label()));
        }
        let backups = self.backups_for(slot);
        if !backups.is_empty() {
            items.push(Item::Separator);
            items.extend(self.restore_items(&backups));
        }
        if let Slot::World(w) = slot {
            let copies = self.copy_items(w);
            if !copies.is_empty() {
                items.push(Item::Separator);
                items.extend(copies);
            }
            let path = w.dir.clone();
            items.push(Item::Separator);
            items.push(self.item("instance.worlds.menu.delete".into(), tr("Löschen…"), move |page| page.ask_delete(&path)).shortcut(Shortcut::bare(Code::Delete).label()).danger());
        }
        items
    }

    fn open_menu(&self, slot: &Slot, at: (f32, f32)) {
        self.select(slot.key().to_path_buf());
        let items = self.menu_items(slot);
        let long = items.len() > frame::MENU_ROWS;
        let menu = Menu::at(items, at);
        menu::open(self.store.ui, if long { menu.searchable(tr("Suchen")) } else { menu });
    }

    fn extras(&self, slots: &[Slot], at: Option<usize>, snaps: &[Snapshot]) -> Vec<Extra> {
        let mut list = Vec::new();
        let mut push = |key: String, label: String, glyph: Icon, shortcut: Option<Shortcut>, run: EventHandler<()>| {
            list.push(Extra { id: format!("instance.worlds.{key}"), label, glyph, shortcut, run });
        };
        let page = self.clone();
        match at.and_then(|at| slots.get(at)) {
            Some(Slot::World(w)) => {
                let name = w.name().to_owned();
                let path = w.dir.clone();
                let backups = self.backups_for(&Slot::World(w.clone()));
                let (a, b, c) = (page.clone(), page.clone(), page.clone());
                let (pa, pb, pc) = (path.clone(), path.clone(), path.clone());
                push("backup".into(), trf("Sicherung von „%@“ erstellen", &[&name]), Icon::Download, Some(Shortcut::primary(Code::KeyS)), EventHandler::new(move |_| a.ask_back_up(&pa)));
                push("open".into(), trf("Ordner von „%@“ öffnen", &[&name]), Icon::Folder, None, EventHandler::new(move |_| b.open(&pb)));
                for (n, backup) in backups.iter().enumerate() {
                    let page = page.clone();
                    let from = backup.path.clone();
                    let label = format!("{} · {}", trf("„%@“ wiederherstellen", &[&name]), stamp(backup.at));
                    push(format!("restore.{n}"), label, Icon::Undo, None, EventHandler::new(move |_| page.ask_restore(&from)));
                }
                for (account, to) in self.copy_targets(w.account) {
                    let page = page.clone();
                    let from = path.clone();
                    push(format!("copy.{}", account.simple()), trf("„%1$@“ zu %2$@ kopieren", &[&name, &to]), Icon::Copy, None, EventHandler::new(move |_| page.copy(&from, account)));
                }
                push("delete".into(), trf("„%@“ löschen…", &[&name]), Icon::Close, Some(Shortcut::bare(Code::Delete)), EventHandler::new(move |_| c.ask_delete(&pc)));
            }
            Some(Slot::Lone(b)) => {
                let page = page.clone();
                let from = b.path.clone();
                let label = format!("{} · {}", trf("„%@“ wiederherstellen", &[&b.name]), stamp(b.at));
                push("restore.0".into(), label, Icon::Undo, None, EventHandler::new(move |_| page.ask_restore(&from)));
            }
            None => {}
        }
        for snap in snaps {
            let page = page.clone();
            let chosen = snap.clone();
            let label = format!("{} · {}", trf("Stand „%@“ wiederherstellen", &[&snap.reason.label()]), stamp(snap.at));
            push(format!("snapshot.{}", snap.id), label, Icon::Undo, None, EventHandler::new(move |_| page.restore_snapshot(chosen.clone())));
        }
        if let Some(Slot::World(w)) = at.and_then(|at| slots.get(at))
            && let Some(Go::Ready(run)) = self.play_world(w, false)
        {
            push("play".into(), trf("„%@“ spielen", &[&w.name()]), Icon::Play, None, run);
        }
        let servers = self.with_scan(|s| s.servers.clone()).unwrap_or_default();
        let chosen = self.server.try_peek().and_then(|s| *s);
        for (n, server) in servers.iter().enumerate() {
            if let Go::Ready(run) = self.play_server(&server.address) {
                push(format!("server.{n}"), trf("Auf „%@“ spielen", &[&server.name]), Icon::Globe, None, run);
            }
        }
        if let Some(server) = chosen.and_then(|n| servers.get(n)) {
            let (page, server) = (page.clone(), server.clone());
            push("server.remove".into(), trf("„%@“ aus der Serverliste entfernen", &[&server.name]), Icon::Close, Some(Shortcut::bare(Code::Delete)), EventHandler::new(move |_| page.remove_server(server.clone())));
        }
        let adder_server = page.clone();
        push("server.add".into(), tr("Server hinzufügen…"), Icon::Plus, None, EventHandler::new(move |_| adder_server.ask_add_server()));
        let refresher = page.clone();
        push("server.refresh".into(), tr("Server neu prüfen"), Icon::Refresh, Some(Shortcut::bare(Code::F5)), EventHandler::new(move |_| refresher.recheck()));
        let adder = page.clone();
        push("add".into(), tr("Welt hinzufügen…"), Icon::Plus, None, EventHandler::new(move |_| adder.ask_import()));
        let page = page.clone();
        push("backups".into(), tr("Ordner mit den Sicherungen öffnen"), Icon::Folder, None, EventHandler::new(move |_| page.open_backups()));
        list
    }
}

fn copy_of(what: &FileUndo) -> FileUndo {
    match what {
        FileUndo::Deleted { instance, entry } => FileUndo::Deleted { instance: instance.clone(), entry: entry.clone() },
        FileUndo::Restored { instance, world, replaced } => FileUndo::Restored { instance: instance.clone(), world: world.clone(), replaced: replaced.clone() },
        FileUndo::Copied { instance, world } => FileUndo::Copied { instance: instance.clone(), world: world.clone() },
    }
}

fn offer(store: Store, name: String, what: FileUndo) {
    let text = match &what {
        FileUndo::Deleted { .. } => trf("„%@“ gelöscht.", &[&name]),
        FileUndo::Restored { .. } => trf("„%@“ wiederhergestellt.", &[&name]),
        FileUndo::Copied { .. } => trf("„%@“ kopiert.", &[&name]),
    };
    let kept = !matches!(what, FileUndo::Copied { .. });
    let back = EventHandler::new(move |_| undo(store, name.clone(), copy_of(&what)));
    if kept {
        toast::show_kept(store.ui, text, back);
    } else {
        toast::show(store.ui, text, Some(back));
    }
}

fn undo(store: Store, name: String, what: FileUndo) {
    let (instance, world, entry) = match &what {
        FileUndo::Deleted { instance, entry } => (instance.clone(), None, Some(entry.clone())),
        FileUndo::Restored { instance, world, replaced } => (instance.clone(), Some(world.clone()), replaced.clone()),
        FileUndo::Copied { instance, world } => (instance.clone(), Some(world.clone()), None),
    };
    let Some(dir) = store.model.peek().instance(&instance).map(Instance::dir) else {
        toast::show(store.ui, tr("Diese Instanz gibt es nicht mehr."), None);
        return;
    };
    if matches!(what, FileUndo::Restored { .. })
        && let Some(why) = super::blocked(store, &instance)
    {
        toast::show(store.ui, why, None);
        offer(store, name, what);
        return;
    }
    spawn_in_window(async move {
        let result = off_ui(move || -> anyhow::Result<Option<PathBuf>> {
            if let (Some(_), Some(entry)) = (&world, &entry)
                && !crate::core::trash::holds(&dir, entry)
            {
                anyhow::bail!(Final(tr("Das liegt nicht mehr im Papierkorb.")));
            }
            let mut parked = None;
            if let Some(world) = &world {
                if worlds::is_open(world) {
                    anyhow::bail!(tr("Die Welt ist gerade im Spiel geöffnet. Verlasse sie zuerst."));
                }
                if std::fs::symlink_metadata(world).is_ok() {
                    parked = Some(crate::core::trash::put(&dir, world)?);
                }
            }
            match &entry {
                Some(entry) => crate::core::trash::take_back(&dir, entry).map(Some).inspect_err(|_| {
                    if let Some(parked) = &parked {
                        let _ = crate::core::trash::take_back(&dir, parked);
                    }
                }),
                None => Ok(None),
            }
        })
        .await;
        match result {
            Some(Ok(back)) => {
                if let Some(back) = back.filter(|b| b.parent().and_then(Path::file_name).is_some_and(|n| n == "saves")) {
                    BACK.with(|b| *b.borrow_mut() = Some((instance, back)));
                }
                actions::changed(store);
            }
            Some(Err(e)) => {
                toast::show(store.ui, forms::explain_as(tr("Nicht zurückgeholt."), &e).text, None);
                if !actions::permanent(&e) {
                    offer(store, name, what);
                }
            }
            None => offer(store, name, what),
        }
    });
}

fn games_running(store: Store, id: &str) -> bool {
    store.model.peek().games.values().any(|g| g.instance_id == id && g.phase.is_active())
}

fn offer_added(page: Page, server: Server) {
    let text = trf("„%@“ hinzugefügt.", &[&server.name]);
    let store = page.store;
    toast::show(store.ui, text, Some(EventHandler::new(move |_| take_back_added(page.clone(), server.clone()))));
}

fn take_back_added(page: Page, server: Server) {
    let store = page.store;
    if let Some(why) = page.servers_blocked() {
        toast::show(store.ui, why, None);
        offer_added(page, server);
        return;
    }
    page.writing.soft(|w| *w = true);
    let path = page.servers_file();
    spawn_in_window(async move {
        let gone = server.clone();
        let result = off_ui(move || worlds::remove_server(&path, &gone)).await;
        page.writing.soft(|w| *w = false);
        match result {
            Some(Ok(_)) => {
                page.fresh.soft(|f| *f = None);
                page.server.soft(|s| *s = None);
                actions::changed(store);
            }
            Some(Err(e)) => {
                toast::show(store.ui, forms::explain_as(tr("Nicht zurückgenommen."), &e).text, None);
                if !actions::permanent(&e) {
                    offer_added(page, server);
                }
            }
            None => offer_added(page, server),
        }
    });
}

fn offer_server(page: Page, name: String, back: Removed) {
    let text = trf("„%@“ entfernt.", &[&name]);
    let store = page.store;
    let undo = EventHandler::new(move |_| put_back(page.clone(), name.clone(), back.clone()));
    toast::show_kept(store.ui, text, undo);
}

fn put_back(page: Page, name: String, back: Removed) {
    let store = page.store;
    let Some(path) = store.model.peek().instance(&page.id).map(|i| i.dir().join("servers.dat")) else {
        toast::show(store.ui, tr("Diese Instanz gibt es nicht mehr."), None);
        return;
    };
    if let Some(why) = page.servers_blocked() {
        toast::show(store.ui, why, None);
        offer_server(page, name, back);
        return;
    }
    page.writing.soft(|w| *w = true);
    spawn_in_window(async move {
        let entry = back.clone();
        let result = off_ui(move || worlds::restore_server(&path, &entry)).await;
        page.writing.soft(|w| *w = false);
        match result {
            Some(Ok(())) => actions::changed(store),
            Some(Err(e)) => {
                toast::show(store.ui, forms::explain_as(tr("Nicht zurückgeholt."), &e).text, None);
                if !actions::permanent(&e) {
                    offer_server(page, name, back);
                }
            }
            None => offer_server(page, name, back),
        }
    });
}

fn kept_sizes(scan: State<Option<Rc<Scan>>>, id: &str) -> HashMap<PathBuf, u64> {
    let Some(guard) = scan.try_peek() else { return HashMap::new() };
    let old: &Option<Rc<Scan>> = &guard;
    old.as_ref().filter(|s| s.id == id).map(|s| s.sizes.clone()).unwrap_or_default()
}

fn use_page(store: Store, f: &Facts) -> Page {
    let id = f.made.id.clone();
    let dir = f.made.dir();
    let scan = use_state(|| None::<Rc<Scan>>);
    let selected = use_state(|| None::<PathBuf>);
    let work = use_state(HashMap::<PathBuf, Work>::new);
    let outcome = use_state(|| None::<Outcome>);
    let details = use_state(|| false);
    let tick = use_state(|| 0u64);
    let last = use_state(|| None::<(PathBuf, Instant)>);
    let mut again = use_state(|| 0u64);
    let latest = use_hook(|| Rc::new(Cell::new(0u64)));
    let view = use_state(|| 0.);
    let scroll = use_hook(|| ScrollController::new(0, 0));
    let server_scroll = use_hook(|| ScrollController::new(0, 0));
    let server_view = use_state(|| 0.);
    let server = use_state(|| None::<usize>);
    let fresh = use_state(|| None::<String>);
    let writing = use_state(|| false);
    let refresh = use_state(|| 0u64);
    let playing: Vec<Uuid> = {
        let m = store.model.read();
        let mut now: Vec<Uuid> = m.games.values().filter(|g| g.instance_id == id && g.phase.is_active()).map(|g| g.account_id).collect();
        now.sort_unstable();
        now
    };
    let mut seen = use_state(|| playing.clone());
    use_side_effect_with_deps(&playing, move |now| {
        let left = seen.peek().iter().any(|a| !now.contains(a));
        seen.set(now.clone());
        if left {
            let next = *again.peek() + 1;
            again.set(next);
        }
    });
    let deps = (id.clone(), *store.ui.instance.changed.read(), *again.read());
    let scan_dir = dir.clone();
    use_side_effect_with_deps(&deps, move |(id, _, _)| {
        let (id, dir, latest) = (id.clone(), scan_dir.clone(), latest.clone());
        let stamp = latest.get() + 1;
        latest.set(stamp);
        let mut scan = scan;
        spawn(async move {
            let found = off_ui(move || read(&dir)).await;
            if latest.get() != stamp {
                return;
            }
            let found = found.unwrap_or(Read { worlds: Vec::new(), backups: Vec::new(), snaps: Vec::new(), icons: Vec::new(), servers: Vec::new(), server_icons: Vec::new() });
            let icons = found.icons.into_iter().filter_map(|(d, w, h, rgba)| Some((d, ImageHandle::from_rgba(w, h, Bytes::from(rgba), AlphaType::Unpremul)?))).collect();
            let server_icons = found.server_icons.into_iter().filter_map(|(a, p)| Some((a, servers::handle(p)?))).collect();
            let dirs: Vec<PathBuf> = found.worlds.iter().map(|w| w.dir.clone()).collect();
            let sizes = kept_sizes(scan, &id);
            let next = Scan { id: id.clone(), worlds: found.worlds, backups: found.backups, snaps: found.snaps, icons, sizes, servers: found.servers, server_icons };
            let slots = next.slots();
            scan.set(Some(Rc::new(next)));
            let back = BACK.with(|b| {
                let mut b = b.borrow_mut();
                if b.as_ref().is_some_and(|(i, _)| *i == id) { b.take().map(|(_, p)| p) } else { None }
            });
            if let Some(back) = back {
                let mut selected = selected;
                selected.set(Some(back));
            }
            let chosen = selected.peek().clone();
            if let Some(at) = index_of(&chosen, &slots) {
                reveal(scroll, at, *view.peek());
            }
            let measured = off_ui(move || dirs.into_iter().map(|d| (worlds::size(&d), d)).map(|(n, d)| (d, n)).collect::<HashMap<_, _>>()).await;
            if latest.get() == stamp
                && let Some(measured) = measured
            {
                scan.soft(|s| {
                    if let Some(old) = s.as_ref().filter(|o| o.id == id) {
                        *s = Some(Rc::new(Scan { sizes: measured, ..(**old).clone() }));
                    }
                });
            }
        });
    });
    let target = f.pick.or(f.solo).or_else(|| f.accounts.first().map(|(a, _)| *a));
    Page { store, id, dir, accounts: f.accounts.clone(), busy: f.busy.clone(), expired: f.expired.clone(), pick: super::play::pick(f), target, quick_ok: crate::core::content::compare_versions(&f.made.game_version, "1.20").is_ge(), scan, view, scroll, server_scroll, server_view, selected, server, fresh, writing, refresh, work, outcome, details, tick, last }
}

#[derive(Clone)]
struct Entry {
    key: PathBuf,
    title: String,
    detail: String,
    selected: bool,
    lone: bool,
    picture: Option<ImageHandle>,
    working: Option<String>,
    playing: bool,
    play: Option<Go>,
}

/// One row of a list: a world, a server or a section for saved states.
#[derive(Clone)]
enum Line {
    World(Entry),
    Heading(String),
    Server(servers::Entry),
    Snapshot(usize, Snapshot),
    Taking(String),
    ServerBar(usize),
    NoServers,
}

impl Line {
    fn size(&self) -> f32 {
        match self {
            Self::ServerBar(_) => BAR,
            Self::Server(_) => servers::ROW,
            _ => files::WORLD_ROW,
        }
    }
}

struct Listing {
    theme: Rc<Theme>,
    page: Page,
    chosen: State<Option<usize>>,
    lines: Vec<Line>,
}

impl PartialEq for Listing {
    fn eq(&self, _: &Self) -> bool {
        false
    }
}

fn thumb(t: &Theme, entry: &Entry) -> Element {
    let side = files::WORLD_ICON;
    let well = rect().width(Size::px(side)).height(Size::px(side)).corner_radius(t.shape.control).overflow(Overflow::Clip).background(t.well).center();
    let well = match &entry.picture {
        Some(handle) => well.child(image(handle.clone()).width(Size::px(side)).height(Size::px(side)).aspect_ratio(AspectRatio::Max).image_cover(ImageCover::Center)),
        None => well.child(icon(t, if entry.lone { Icon::Download } else { Icon::Grid }, iconsize::L, t.text3)),
    };
    if entry.lone { rect().opacity(tile::DIMMED).child(well).into_element() } else { well.into_element() }
}

fn play_button(id: String, go: &Go, placeholder: bool) -> Element {
    let mut b = Button::new(id, tr("Spielen")).glyph(Icon::Play);
    if placeholder {
        b = b.placeholder();
    }
    match go {
        Go::Ready(run) => {
            let run = run.clone();
            b.on_press(move |_| run.call(())).into_element()
        }
        Go::Off(why) => rect().opacity(state::DISABLED).child(b.disabled(Some(why.clone()))).into_element(),
    }
}

fn row(t: &Theme, page: &Page, at: usize, entry: &Entry) -> Element {
    let mut row = Row::new(format!("instance.worlds.row.{at}"), entry.title.clone()).detail(entry.detail.clone()).height(inset(files::WORLD_ROW)).leading(thumb(t, entry)).selected(entry.selected);
    if let Some(text) = &entry.working {
        row = row.trailing(figure(t, text.clone(), font::CALLOUT, if entry.selected { t.accent_text } else { t.text2 }));
    } else {
        if entry.playing {
            row = row.trailing(line(t, tr("Spiel läuft"), font::CAPTION, if entry.selected { t.accent_text } else { t.success_text }));
        }
        let mut actions = rect().horizontal().cross_align(Alignment::Center).spacing(space::S);
        if let Some(go) = entry.play.as_ref().filter(|_| !entry.playing) {
            actions = actions.child(play_button(format!("instance.worlds.play.{at}"), go, false));
        }
        if let Some(slot) = page.slot(&entry.key) {
            actions = actions.child(More { id: format!("instance.worlds.more.{at}"), items: page.menu_items(&slot) });
        }
        row = row.reveal(actions);
    }
    let (press, menu, focus) = (page.clone(), page.clone(), page.clone());
    let (press_key, menu_key, focus_key) = (entry.key.clone(), entry.key.clone(), entry.key.clone());
    row.on_press(move |()| press.press(press_key.clone()))
        .on_focus(move |()| focus.select(focus_key.clone()))
        .on_secondary(move |at| {
            if let Some(slot) = menu.slot(&menu_key) {
                menu.open_menu(&slot, at);
            }
        })
        .into_element()
}

fn heading_row(t: &Theme, text: &str) -> Element {
    rect().width(Size::fill()).height(Size::px(files::WORLD_ROW)).padding((0., space::S, space::XS, space::S)).main_align(Alignment::End).child(strong(t, text.to_owned(), font::CALLOUT, t.text2)).into_element()
}

fn snapshot_row(page: &Page, at: usize, snap: &Snapshot) -> Element {
    let detail = [when(snap.at), snap.version_line.clone(), bytes(snap.size)].join(" · ");
    let (restore, chosen) = (page.clone(), snap.clone());
    let button = Button::new(format!("instance.worlds.snapshot.{at}"), tr("Wiederherstellen…")).plain().disabled(super::blocked(page.store, &page.id)).on_press(move |_| restore.restore_snapshot(chosen.clone()));
    Row::new(format!("instance.worlds.snapshot.row.{at}"), snap.reason.label()).glyph(Icon::Undo).detail(detail).height(inset(files::WORLD_ROW)).trailing(button).into_element()
}

/// The saved states below the worlds.
fn sections(snaps: &[Snapshot], taking: Option<f32>) -> Vec<Line> {
    let mut out = Vec::new();
    if !snaps.is_empty() || taking.is_some() {
        out.push(Line::Heading(tr("Vor Änderungen gesichert")));
        if let Some(done) = taking {
            out.push(Line::Taking(trf("Wird gesichert … %lld %", &[&((done * 100.).round() as u32)])));
        }
        out.extend(snaps.iter().enumerate().map(|(at, s)| Line::Snapshot(at, s.clone())));
    }
    out
}

fn line_at(item: VirtualItem, d: &Listing) -> Element {
    let (body, room) = match d.lines.get(item.index) {
        Some(Line::World(entry)) => (row(&d.theme, &d.page, item.index, entry), frame::RING),
        Some(Line::Heading(text)) => (heading_row(&d.theme, text), 0.),
        Some(Line::Server(entry)) => (servers::ServerLine { entry: entry.clone(), chosen: d.chosen, page: d.page.clone() }.into_element(), frame::RING),
        Some(Line::Snapshot(at, snap)) => (snapshot_row(&d.page, *at, snap), frame::RING),
        Some(Line::Taking(text)) => (Row::new("instance.worlds.snapshot.taking", text.clone()).glyph(Icon::Undo).height(inset(files::WORLD_ROW)).into_element(), frame::RING),
        Some(Line::ServerBar(count)) => (server_bar(&d.theme, &d.page, *count, space::L - space::S), 0.),
        Some(Line::NoServers) => (rect().width(Size::fill()).height(Size::fill()).padding((0., space::L)).main_align(Alignment::Center).child(secondary(&d.theme, tr("Noch keine Server"))).into_element(), 0.),
        None => return rect().key(item.index).height(Size::px(item.size)).into_element(),
    };
    rect().key(item.index).width(Size::fill()).height(Size::px(item.size)).padding(room).child(body).into_element()
}

fn list(t: &Rc<Theme>, page: &Page, scroll: ScrollController, mut view: State<f32>, item: ItemSize, lines: Vec<Line>) -> Element {
    let count = lines.len();
    VirtualScrollView::new_with_data_controlled(Listing { theme: t.clone(), page: page.clone(), chosen: page.server, lines }, line_at, scroll)
        .length(count)
        .item_size(item)
        .scroll_with_arrows(false)
        .on_sized(move |e: Event<SizedEventData>| view.set_if_modified(Bounds::of(&e).h))
        .into_element()
}

fn work_text(work: &Work) -> String {
    let percent = (work.progress.fraction() * 100.).round() as u32;
    match work.doing {
        Doing::BackUp => trf("Wird gesichert … %lld %", &[&percent]),
        Doing::Restore => trf("Wird wiederhergestellt … %lld %", &[&percent]),
        Doing::Copy => trf("Wird kopiert … %lld %", &[&percent]),
        Doing::Delete => tr("Wird gelöscht …"),
        Doing::Import => trf("Welt wird hinzugefügt … %lld %", &[&percent]),
    }
}

fn status(t: &Theme, glyph: Icon, color: Color, text: String) -> Element {
    rect().width(Size::fill()).horizontal().spacing(space::XS).child(icon(t, glyph, iconsize::S, color)).child(para(t, text, font::CALLOUT, color)).into_element()
}

fn outcome_view(t: &Theme, outcome: &Outcome, details: State<bool>) -> Element {
    let body = match outcome {
        Outcome::Done(text) => status(t, Icon::Check, t.success_text, text.clone()),
        Outcome::Failed(problem) => {
            let mut col = rect().width(Size::fill()).spacing(space::XXS).child(status(t, Icon::Alert, t.danger_text, problem.text.clone()));
            if let Some(detail) = &problem.detail {
                let open = *details.read();
                let mut toggle = details;
                let label = if open { tr("Details ausblenden") } else { tr("Details") };
                col = col.child(rect().horizontal().child(Button::new("instance.worlds.details", label).plain().glyph(if open { Icon::ChevronDown } else { Icon::ChevronRight }).on_press(move |_| toggle.set(!open))));
                if open {
                    col = col.child(rect().width(Size::fill()).padding((space::XS, space::S)).corner_radius(t.shape.small).background(t.raised).child(mono(t, detail.clone(), font::CAPTION, t.text2).max_lines(6)));
                }
            }
            col.into_element()
        }
    };
    rect().width(Size::fill()).padding((0., space::L, space::S, space::L)).child(body).into_element()
}

/// Die Welten der Instanz und ihre Sicherungen.
#[derive(PartialEq)]
pub struct Worlds {
    pub facts: Facts,
}

impl Component for Worlds {
    fn render(&self) -> impl IntoElement {
        let t = use_theme();
        let store = use_store();
        let page = use_page(store, &self.facts);
        let (view, scroll) = (page.view, page.scroll);
        let mut dropping = use_state(|| false);
        let mut width = use_state(|| f32::MAX);
        let _ = page.tick.read();
        let current = page.scan.read().clone().filter(|s| s.id == page.id);
        let selected = page.selected.read().clone();
        let slots = current.as_ref().map(|s| s.slots()).unwrap_or_default();
        let at = index_of(&selected, &slots).filter(|_| page.server.read().is_none());
        let snaps = current.as_ref().map(|s| s.snaps.clone()).unwrap_or_default();
        use_extras(page.extras(&slots, at, &snaps));
        let proxy = page.pick.or(page.target).and_then(|a| store.model.read().account(a).and_then(|a| a.proxy.clone()));
        let addresses = current.as_ref().map(|s| s.servers.iter().map(|s| s.address.clone()).collect()).unwrap_or_default();
        let pings = servers::use_pings(&page.id, addresses, proxy, page.refresh, *store.ui.regained.read());
        let _ = page.writing.read();
        let fresh = page.fresh.read().clone();
        let fresh_at = fresh.as_ref().and_then(|a| current.as_ref().and_then(|s| s.servers.iter().position(|v| v.address == *a)));
        let stacked = *width.read() < NARROW && !slots.is_empty();
        let shown = page.clone();
        use_side_effect_with_deps(&(fresh_at, stacked), move |(at, stacked)| {
            let Some(at) = *at else { return };
            let (page, stacked) = (shown.clone(), *stacked);
            spawn(async move {
                after(TICK).await;
                page.server.soft(|s| *s = Some(at));
                page.selected.soft(|s| *s = None);
                let mut scroll = if stacked { page.scroll } else { page.server_scroll };
                scroll.scroll_to(ScrollPosition::End, Direction::Vertical);
                after(TICK).await;
                page.fresh.soft(|f| *f = None);
            });
        });
        let Some(scan) = current else {
            return rect().width(Size::fill()).height(Size::fill()).center().child(secondary(&t, tr("Welten werden gelesen …"))).into_element();
        };
        let taking = store.ui.instance.busy.read().get(&page.id).and_then(|b| b.progress);
        let outcome = page.outcome.read().clone().map(|o| outcome_view(&t, &o, page.details));
        let extra = sections(&snaps, taking);
        let key_page = page.clone();
        let drop_page = page.clone();
        let mut root = rect()
            .width(Size::fill())
            .height(Size::fill())
            .content(Content::flex())
            .on_global_key_down(move |e: Event<KeyboardEventData>| {
                if key_page.key(&e, scroll, *view.peek()) {
                    e.stop_propagation();
                }
            })
            .on_global_file_hover(move |_| dropping.set_if_modified(true))
            .on_global_file_hover_cancelled(move |_| dropping.set_if_modified(false))
            .on_file_drop(move |e: Event<FileEventData>| {
                dropping.set_if_modified(false);
                crate::view::kit::drop::claim(&e);
                drop_page.import(e.file_paths.clone());
            });
        let wash = (*dropping.read()).then(|| {
            rect()
                .position(Position::new_absolute().left(0.).top(0.))
                .width(Size::fill())
                .height(Size::fill())
                .corner_radius(t.shape.tile)
                .background(t.accent.with_a((frame::NOTICE_WASH * 255.) as u8))
                .center()
                .child(strong(&t, tr("Zum Hinzufügen loslassen"), font::BODY, t.accent_text))
                .into_element()
        });
        let wide = *width.read() >= NARROW;
        let stacked_list = !wide && !slots.is_empty();
        let pinged = pings.read().clone();
        let server_lines: Vec<Line> = if scan.servers.is_empty() {
            vec![Line::NoServers]
        } else {
            scan.servers
                .iter()
                .enumerate()
                .map(|(at, s)| Line::Server(servers::Entry { at, focus: fresh.as_deref() == Some(s.address.as_str()), server: s.clone(), go: page.play_server(&s.address), saved: scan.server_icons.get(&s.address).cloned(), ping: pinged.get(&s.address).cloned(), scope: (page.id.clone(), page.pick) }))
                .collect()
        };
        let mut col = column(wide);
        if slots.is_empty() {
            let adder = page.clone();
            let adding = page.importing();
            let add = Button::new("instance.worlds.empty.add", tr("Welt hinzufügen…")).glyph(Icon::Plus).busy(adding.is_some()).disabled(page.add_blocked()).tip(tr("Einen Weltordner oder eine .zip hinzufügen, auch per Ziehen.")).on_press(move |_| adder.ask_import());
            let mut actions = rect().horizontal().cross_align(Alignment::Center).spacing(space::S);
            if let Some(play) = super::play::empty_action(store, &self.facts, "instance.worlds.empty.play") {
                actions = actions.child(play);
            }
            let caption = adding.unwrap_or_else(|| tr("Starte das Spiel und lege eine Welt an."));
            col = col.child(
                rect()
                    .width(Size::fill())
                    .height(Size::flex(1.))
                    .center()
                    .spacing(space::M)
                    .padding((0., space::XL))
                    .child(icon(&t, Icon::Grid, iconsize::HERO, t.text3))
                    .child(heading(&t, tr("Noch keine Welten")))
                    .child(rect().max_width(Size::px(control::READING)).child(para(&t, caption, font::CALLOUT, t.text2).text_align(TextAlign::Center)))
                    .child(actions.child(add)),
            );
            if let Some(o) = outcome {
                col = col.child(o);
            }
            if !extra.is_empty() {
                let rows = extra.len().min(EXTRA_ROWS) as f32;
                col = col.child(rect().width(Size::fill()).height(Size::px(files::WORLD_ROW * rows)).padding((0., space::S)).child(list(&t, &page, page.scroll, page.view, files::WORLD_ROW.into(), extra)));
            }
        } else {
            col = col.child(toolbar(&t, &page, &scan));
            if let Some(o) = outcome {
                col = col.child(o);
            }
            let playing: Vec<Uuid> = {
                let m = store.model.read();
                m.games.values().filter(|g| g.instance_id == page.id && g.phase.is_active()).map(|g| g.account_id).collect()
            };
            let mut lines: Vec<Line> = slots
                .iter()
                .enumerate()
                .map(|(n, slot)| {
                    let busy = page.busy(slot);
                    let (title, picture, lone, account) = match slot {
                        Slot::World(w) => (w.name().to_owned(), scan.icons.get(&w.dir).cloned(), false, Some(w.account)),
                        Slot::Lone(b) => (b.name.clone(), None, true, None),
                    };
                    let play = match slot {
                        Slot::World(w) => page.play_world(w, busy.is_some()),
                        Slot::Lone(_) => None,
                    };
                    Line::World(Entry {
                        key: slot.key().to_path_buf(),
                        title,
                        detail: page.line(slot, &scan),
                        selected: at == Some(n),
                        lone,
                        picture,
                        playing: busy.is_none() && account.is_some_and(|a| playing.contains(&a)),
                        working: busy.as_ref().map(work_text),
                        play,
                    })
                })
                .collect();
            lines.extend(extra);
            let item: ItemSize = if stacked_list {
                lines.push(Line::ServerBar(scan.servers.len()));
                lines.extend(server_lines.clone());
                let sizes: Vec<f32> = lines.iter().map(Line::size).collect();
                (move |at: usize| sizes.get(at).copied().unwrap_or(files::WORLD_ROW)).into()
            } else {
                files::WORLD_ROW.into()
            };
            col = col.child(rect().width(Size::fill()).height(Size::flex(1.)).padding((0., space::S)).child(list(&t, &page, page.scroll, page.view, item, lines)));

        }
        let both = rect().width(Size::fill()).height(Size::flex(1.)).content(Content::flex()).spacing(space::S).on_sized(move |e: Event<SizedEventData>| width.set_if_modified(Bounds::of(&e).w));
        let body = if stacked_list {
            both.child(col).into_element()
        } else {
            let list_or_note = if scan.servers.is_empty() {
                rect().width(Size::fill()).height(Size::flex(1.)).center().child(secondary(&t, tr("Noch keine Server"))).into_element()
            } else {
                rect().width(Size::fill()).height(Size::flex(1.)).padding((0., space::S)).child(list(&t, &page, page.server_scroll, page.server_view, servers::ROW.into(), server_lines)).into_element()
            };
            let side = column(wide).child(server_bar(&t, &page, scan.servers.len(), space::L)).child(list_or_note);
            (if wide { both.horizontal() } else { both }).child(col).child(side).into_element()
        };
        root = root.child(body);
        if let Some(w) = wash {
            root = root.child(w);
        }
        root.into_element()
    }
}

fn column(wide: bool) -> Rect {
    let col = rect().content(Content::flex());
    if wide { col.width(Size::flex(1.)).height(Size::fill()) } else { col.width(Size::fill()).height(Size::flex(1.)) }
}

fn bar(t: &Theme, gutter: f32, title: String, count: String, actions: Vec<Element>) -> Element {
    rect()
        .width(Size::fill())
        .height(Size::px(BAR))
        .padding((0., gutter))
        .horizontal()
        .cross_align(Alignment::Center)
        .spacing(space::XS)
        .content(Content::flex())
        .child(rect().width(Size::flex(1.)).horizontal().cross_align(Alignment::Center).spacing(space::XS).child(strong(t, title, font::BODY, t.text1)).child(secondary(t, count)))
        .children(actions)
        .into_element()
}

fn server_bar(t: &Theme, page: &Page, count: usize, gutter: f32) -> Element {
    let text = if count == 1 { tr("1 Server") } else { trf("%lld Server", &[&count]) };
    let blocked = page.servers_blocked();
    let (adder, checker) = (page.clone(), page.clone());
    let mut actions = Vec::new();
    if count > 0 {
        actions.push(Button::icon("instance.servers.refresh", Icon::Refresh, tr("Server neu prüfen")).on_press(move |_| checker.recheck()).into_element());
    }
    actions.push(Button::new("instance.servers.add", tr("Server hinzufügen…")).glyph(Icon::Plus).disabled(blocked).on_press(move |_| adder.ask_add_server()).into_element());
    bar(t, gutter, tr("Server"), text, actions)
}

fn toolbar(t: &Theme, page: &Page, scan: &Scan) -> Element {
    let worlds = scan.worlds.len();
    let mut count = if worlds == 1 { tr("1 Welt") } else { trf("%lld Welten", &[&worlds]) };
    match scan.backups.len() {
        0 => {}
        1 => count = format!("{count} · {}", tr("1 Sicherung")),
        n => count = format!("{count} · {}", trf("%lld Sicherungen", &[&n])),
    }
    let count = page.importing().unwrap_or(count);
    let adder = page.clone();
    let add = Button::new("instance.worlds.add", tr("Welt hinzufügen…")).glyph(Icon::Plus).busy(page.importing().is_some()).disabled(page.add_blocked()).on_press(move |_| adder.ask_import());
    bar(t, space::L, tr("Welten"), count, vec![add.into_element()])
}

struct AddServer {
    page: Page,
    taken: Vec<String>,
}

impl PartialEq for AddServer {
    fn eq(&self, _: &Self) -> bool {
        false
    }
}

fn address_problem(address: &str, taken: &[String]) -> Option<String> {
    if address.is_empty() {
        return Some(tr("Gib die Adresse des Servers ein."));
    }
    if address.chars().any(char::is_whitespace) {
        return Some(tr("Eine Adresse hat keine Leerzeichen."));
    }
    if address.len() > 255 {
        return Some(tr("Die Adresse ist zu lang."));
    }
    taken.contains(&address.to_lowercase()).then(|| tr("Diesen Server gibt es schon."))
}

impl Component for AddServer {
    fn render(&self) -> impl IntoElement {
        let store = use_store();
        let name = use_state(String::new);
        let address = use_state(String::new);
        let (typed_name, typed_address) = (name.read().trim().to_owned(), address.read().trim().to_owned());
        let problem = address_problem(&typed_address, &self.taken);
        let shown = problem.clone().filter(|_| !typed_address.is_empty());
        let body = rect()
            .width(Size::fill())
            .spacing(space::M)
            .child(Field::new("instance.servers.add.name", name).label(tr("Name")).placeholder(tr("Mein Server")).auto_focus())
            .child(Field::new("instance.servers.add.address", address).label(tr("Adresse")).placeholder(tr("mc.beispiel.de")).error(shown));
        let page = self.page.clone();
        let run = EventHandler::new(move |_| {
            sheet::close(store.ui);
            page.add_server(typed_name.clone(), typed_address.clone());
        });
        Card::new("instance.servers.add.sheet", tr("Server hinzufügen")).body(body).width(frame::SHEET_NARROW).primary(Primary { label: tr("Hinzufügen"), disabled: problem, danger: false, busy: false, run }).into_element()
    }
}

#[cfg(test)]
mod tests {
    use super::address_problem;

    #[test]
    fn an_address_is_checked_before_it_is_written() {
        let taken = vec!["farm.example:25565".to_owned()];
        assert!(address_problem("", &taken).is_some());
        assert!(address_problem("a b", &taken).is_some());
        assert!(address_problem(&"a".repeat(256), &taken).is_some());
        assert!(address_problem("Farm.Example:25565", &taken).is_some());
        assert!(address_problem("farm.example", &taken).is_none());
        assert!(address_problem("10.0.0.2:25570", &taken).is_none());
    }
}
