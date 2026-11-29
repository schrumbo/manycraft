//! The settings page: the few options that rarely change, saved the moment they are touched.

mod accounts;
mod game;
mod look;
mod phone;

use freya::prelude::*;

pub(crate) use self::game::gpu_label;
pub use self::accounts::sign_out_all;
use self::accounts::SignOutRow;
use self::game::{GameGroup, data_row};
use self::look::LookGroup;
use self::phone::AlertsGroup;
use crate::app::event::Event;
use crate::app::model::UpdateStatus;
use crate::core::discord;
use crate::core::i18n::{tr, trf};
use crate::core::settings::{self, HOTKEYS, PreviewRate, Settings, WhilePlaying};
use crate::view::kit::Bounds;
use crate::view::kit::button::Button;
use crate::view::kit::group::{Line, group};
use crate::view::kit::row::Row;
use crate::view::kit::segmented::{Segment, Segmented};
use crate::view::kit::stepper::Stepper;
use crate::view::kit::switch::Switch;
use crate::view::kit::text::line;
use crate::view::kit::{off_thread, open_external, use_theme};
use crate::view::sheets;
use crate::view::store::{Store, use_store};
use crate::view::theme::{Theme, control, font, space};
use crate::view::updates;

const WIDE: f32 = 960.;
const JUMPS: f32 = 180.;
const SECTIONS: usize = Section::ALL.len();
const SPY: f32 = space::XL * 2.;
const ATTEMPTS: (i64, i64) = (1, 100);
const WHILE_PLAYING: [WhilePlaying; 3] = [WhilePlaying::Minimize, WhilePlaying::Tray, WhilePlaying::Keep];
const RATES: [PreviewRate; 3] = [PreviewRate::Saving, PreviewRate::Normal, PreviewRate::Smooth];

/// The groups of the page in reading order; their titles are also the entries of the list beside it.
#[derive(Clone, Copy, PartialEq)]
enum Section {
    Look,
    Start,
    Playing,
    Always,
    Alerts,
    Chat,
    Shots,
    Keys,
    Updates,
}

impl Section {
    const ALL: [Section; 9] = [Section::Look, Section::Start, Section::Playing, Section::Always, Section::Alerts, Section::Chat, Section::Shots, Section::Keys, Section::Updates];

    fn title(self) -> String {
        match self {
            Self::Look => tr("Darstellung"),
            Self::Start => tr("Spielstart"),
            Self::Playing => tr("Beim Spielen"),
            Self::Always => tr("Dauerbetrieb"),
            Self::Alerts => tr("Meldungen"),
            Self::Chat => tr("Chat"),
            Self::Shots => tr("Bildschirmfotos ohne Spiel"),
            Self::Keys => tr("Tastenkürzel im Spiel"),
            Self::Updates => tr("Updates und Daten"),
        }
    }
}

/// Changes settings and saves them; `rev` makes the page draw the new values, since the settings are not a state.
#[derive(Clone, Copy, PartialEq)]
pub struct Prefs {
    store: Store,
    rev: State<u64>,
}

impl Prefs {
    /// Whether the page that owns these settings is still there.
    pub fn alive(self) -> bool {
        self.rev.try_peek().is_some()
    }

    /// The settings now, read so the caller draws again when they change.
    pub fn read(self) -> Settings {
        let _ = *self.rev.read();
        settings::active().clone()
    }

    /// Applies `edit`, tells the games and the updater what concerns them, and saves in the background.
    pub fn change(mut self, edit: impl FnOnce(&mut Settings)) {
        let (before, next) = settings::update(edit);
        if std::ptr::eq(before, next) {
            return;
        }
        let badge = next.game_badge != before.game_badge;
        let sleep = next.prevent_sleep != before.prevent_sleep;
        let status = next.discord_status != before.discord_status;
        let rate = next.preview_rate != before.preview_rate;
        let recheck = (next.auto_update && !before.auto_update) || next.prereleases != before.prereleases;
        if badge {
            self.store.dispatch(Event::TellGames);
        }
        if rate {
            self.store.replan();
        }
        if sleep {
            self.store.keep_awake();
        }
        if status {
            self.store.show_status();
        }
        if recheck {
            updates::check(self.store, false);
        }
        save(self.store);
        *self.rev.write() += 1;
    }
}

/// Writes the settings file off the UI thread; a failure shows in the notice strip.
pub fn save(store: Store) {
    let Some(rx) = off_thread("settings-save", settings::persist) else { return };
    spawn_in_window(async move {
        if let Ok(Err(e)) = rx.recv().await {
            store.dispatch(Event::Error(trf("Die Einstellungen wurden nicht gespeichert: %@", &[&format!("{e:#}")])));
        }
    });
}

/// Remembers whether version pickers also offer snapshots, pre-releases and old versions, and saves it.
pub(crate) fn remember_all_versions(store: Store, on: bool) {
    let mut shown = store.ui.all_versions;
    shown.set(on);
    settings::update(|s| s.all_versions = on);
    save(store);
}

fn use_prefs() -> Prefs {
    use_consume::<Prefs>()
}

/// A row with a switch; a click anywhere on the row flips it too.
fn toggle(p: Prefs, id: &str, label: String, hint: String, on: bool, apply: fn(&mut Settings, bool)) -> Element {
    Line::new(format!("{id}.row"), label.clone())
        .hint(hint)
        .control(Switch::new(id, label, on).on_toggle(move |v| p.change(|s| apply(s, v))))
        .on_press(move |_| p.change(|s| apply(s, !on)))
        .into_element()
}

fn while_playing(p: Prefs, chosen: WhilePlaying) -> Element {
    let labels = [tr("Minimieren"), tr("Im Infobereich"), tr("Offen lassen")];
    let segments = WHILE_PLAYING.iter().zip(labels).enumerate().map(|(n, (_, label))| Segment { id: format!("settings.while.{n}"), label, tip: None }).collect();
    let at = WHILE_PLAYING.iter().position(|w| *w == chosen).unwrap_or(0);
    Line::new("settings.while.row", tr("Beim Spielen"))
        .hint(tr("Was Manycraft tut, solange ein Spiel läuft, das du allein spielst. Läuft ein Batch, bleibt es offen."))
        .control(Segmented::new(tr("Beim Spielen"), segments, at).on_choose(move |i| p.change(|s| s.while_playing = WHILE_PLAYING[i.min(2)])))
        .into_element()
}

fn attempts(p: Prefs, id: &str, label: String, value: u32, apply: fn(&mut Settings, u32)) -> Element {
    let stepper = Stepper::new(id, label.clone(), i64::from(value), ATTEMPTS.0, ATTEMPTS.1).on_change(move |v: i64| p.change(|s| apply(s, u32::try_from(v).unwrap_or(1))));
    Line::new(format!("{id}.row"), label).control(stepper).into_element()
}

/// The chat row that sends lines; it only works while the merged chat is on, and says so while it does not.
/// One switch per part of a screenshot taken without a game.
fn shot_parts(p: Prefs, s: &Settings) -> Vec<Element> {
    let h = s.headless_hud;
    vec![
        toggle(p, "settings.shots.chat", tr("Chat"), tr("Die letzten Chatzeilen unten links."), h.chat, |s, on| s.headless_hud.chat = on),
        toggle(p, "settings.shots.hotbar", tr("Schnellleiste"), tr("Die neun Plätze unten, mit dem Platz für die zweite Hand."), h.hotbar, |s, on| s.headless_hud.hotbar = on),
        toggle(p, "settings.shots.hand", tr("Hand und Gegenstand"), tr("Die Hand mit dem, was sie hält, unten rechts im Bild."), h.hand, |s, on| s.headless_hud.hand = on),
        toggle(p, "settings.shots.crosshair", tr("Fadenkreuz"), tr("Das Kreuz in der Mitte des Bilds."), h.crosshair, |s, on| s.headless_hud.crosshair = on),
        toggle(p, "settings.shots.stats", tr("Leben, Hunger, Rüstung und Luft"), tr("Herzen, Hunger, Rüstung und Luft über der Schnellleiste."), h.stats, |s, on| s.headless_hud.stats = on),
        toggle(p, "settings.shots.experience", tr("Erfahrungsleiste und Level"), tr("Der grüne Balken über der Schnellleiste und die Zahl darauf."), h.experience, |s, on| s.headless_hud.experience = on),
        toggle(p, "settings.shots.bosses", tr("Bossleisten"), tr("Die Balken oben in der Mitte."), h.bosses, |s, on| s.headless_hud.bosses = on),
        toggle(p, "settings.shots.sidebar", tr("Anzeigetafel"), tr("Die Liste am rechten Rand, die ein Server einblendet."), h.sidebar, |s, on| s.headless_hud.sidebar = on),
        toggle(p, "settings.shots.titles", tr("Titel und Hinweiszeile"), tr("Große Titel mit Untertitel und die Zeile über der Schnellleiste."), h.titles, |s, on| s.headless_hud.titles = on),
        toggle(p, "settings.shots.vignette", tr("Dunkle Ränder"), tr("Der Schatten an den Bildrändern, wenn es dunkel ist."), h.vignette, |s, on| s.headless_hud.vignette = on),
        toggle(p, "settings.shots.dim_nearby", tr("Abdunkeln bei Spielern in der Nähe"), tr("Das Bild eines Accounts wird dunkler, solange jemand Fremdes in seiner Nähe ist."), s.dim_nearby, |s, on| s.dim_nearby = on),
    ]
}

fn chat_send(p: Prefs, s: &Settings) -> Element {
    let label = tr("Nachrichten senden");
    let (on, off) = (s.broadcast, !s.merged_chat);
    let hint = if off { trf("Erst „%@“ einschalten.", &[&tr("Gemeinsamer Chat")]) } else { tr("Erlaubt auf der Seite Chat, eine Zeile an eine Instanz oder einen ganzen Batch zu schicken.") };
    let mut row = Line::new("settings.chat.send.row", label.clone())
        .hint(hint)
        .dim(off)
        .control(Switch::new("settings.chat.send", label, on).disabled(off).on_toggle(move |v| p.change(|s| s.broadcast = v)));
    if !off {
        row = row.on_press(move |_| p.change(|s| s.broadcast = !on));
    }
    row.into_element()
}

pub(crate) fn keycap(t: &Theme, text: String) -> Element {
    rect().height(Size::px(control::S)).min_width(Size::px(control::S)).padding((0., space::S)).center().corner_radius(t.shape.small).background(t.control).child(line(t, text, font::CALLOUT, t.text1)).into_element()
}

/// The keys of a chord like `ctrl+alt+right` as this system's keyboard prints them.
pub(crate) fn chord_keys(chord: &str) -> Vec<String> {
    let mac = cfg!(target_os = "macos");
    chord
        .split('+')
        .map(|key| match key {
            "ctrl" if mac => "⌃".to_owned(),
            "ctrl" => tr("Strg"),
            "alt" if mac => "⌥".to_owned(),
            "alt" => "Alt".to_owned(),
            "shift" if mac => "⇧".to_owned(),
            "shift" => tr("Umschalt"),
            "cmd" | "meta" | "super" => if mac { "⌘".to_owned() } else { "Win".to_owned() },
            "left" => "←".to_owned(),
            "right" => "→".to_owned(),
            "up" => "↑".to_owned(),
            "down" => "↓".to_owned(),
            other => other.to_uppercase(),
        })
        .collect()
}

/// The whole settings page.
#[derive(PartialEq)]
pub struct SettingsPage;

impl Component for SettingsPage {
    fn render(&self) -> impl IntoElement {
        let t = use_theme();
        let store = use_store();
        let rev = use_state(|| 0u64);
        let p = use_provide_context(|| Prefs { store, rev });
        let scroll = use_scroll_controller(ScrollConfig::default);
        let heights = use_state(|| [0f32; SECTIONS]);
        let picked = use_state(|| None::<usize>);
        let mut width = use_state(|| f32::INFINITY);
        let s = p.read();
        let sections: [Element; SECTIONS] = Section::ALL.map(|section| match section {
            Section::Look => LookGroup.into_element(),
            Section::Start => GameGroup.into_element(),
            Section::Playing => {
                let mut rows = vec![
                    while_playing(p, s.while_playing),
                    toggle(p, "settings.reopen", tr("Danach wieder öffnen"), tr("Holt Manycraft zurück, sobald das letzte Spiel endet, das du allein gespielt hast."), s.reopen_after, |s, on| s.reopen_after = on),
                    toggle(p, "settings.badge", tr("Namensschild im Spiel"), tr("Zeigt oben links im Spiel, welcher Account es ist. F1 blendet es mit aus."), s.game_badge, |s, on| s.game_badge = on),
                ];
                if discord::available() {
                    rows.push(toggle(p, "settings.discord", tr("Discord-Status zeigen"), tr("Zeigt in Discord, was du gerade spielst. Nur solange Spiele laufen."), s.discord_status, |s, on| s.discord_status = on));
                }
                group(&t, Some(section.title()), rows, None)
            }
            Section::Always => {
                let mut rows = vec![toggle(p, "settings.reconnect", tr("Automatisch neu verbinden"), tr("Geht nach einem Verbindungsabbruch wieder auf den Server."), s.reconnect.enabled, |s, on| s.reconnect.enabled = on)];
                if s.reconnect.enabled {
                    rows.push(attempts(p, "settings.reconnect.attempts", tr("Versuche beim Verbinden"), s.reconnect.max_attempts, |s, n| s.reconnect.max_attempts = n));
                }
                rows.push(toggle(p, "settings.restart", tr("Nach einem Absturz neu starten"), tr("Startet ein Konto ohne Spielfenster neu, dessen Verbindung unerwartet beendet wurde."), s.crash_restart.enabled, |s, on| s.crash_restart.enabled = on));
                if s.crash_restart.enabled {
                    rows.push(attempts(p, "settings.restart.attempts", tr("Versuche beim Neustart"), s.crash_restart.max_attempts, |s, n| s.crash_restart.max_attempts = n));
                }
                rows.push(toggle(p, "settings.sleep", tr("Computer wach halten, solange Spiele laufen"), tr("Der Bildschirm darf trotzdem ausgehen."), s.prevent_sleep, |s, on| s.prevent_sleep = on));
                group(&t, Some(section.title()), rows, Some(tr("Nach den letzten Versuchen zeigt die Kachel, dass der Account dich braucht. Gesperrte Accounts verbinden sich nie von selbst neu.")))
            }
            Section::Alerts => AlertsGroup.into_element(),
            Section::Chat => group(
                &t,
                Some(section.title()),
                vec![toggle(p, "settings.chat.merged", tr("Gemeinsamer Chat"), tr("Sammelt die Chatzeilen aller Instanzen auf der Seite Chat."), s.merged_chat, |s, on| s.merged_chat = on), chat_send(p, &s)],
                None,
            ),
            Section::Shots => group(&t, Some(section.title()), shot_parts(p, &s), Some(tr("Gilt für Accounts, die ohne Spiel verbunden sind. Neue Bildschirmfotos zeigen nur, was hier an ist."))),
            Section::Keys => group(
                &t,
                Some(section.title()),
                HOTKEYS
                    .iter()
                    .enumerate()
                    .map(|(i, (label, chord))| Line::new(format!("settings.hotkey.{i}"), tr(label)).control(rect().horizontal().spacing(space::XS).children(chord_keys(chord).into_iter().map(|k| keycap(&t, k)))).into_element())
                    .collect(),
                Some(tr("Diese Kürzel gelten in jedem Spiel.")),
            ),
            Section::Updates => UpdatesGroup.into_element(),
        });
        let wide = *width.read() >= WIDE;
        let mut column = rect().width(Size::fill()).spacing(space::XL);
        for (i, section) in sections.into_iter().enumerate() {
            column = column.child(rect().width(Size::fill()).on_sized(move |e| measure(heights, i, Bounds::of(&e).h)).child(section));
        }
        let mut page = rect().width(Size::fill()).height(Size::fill()).horizontal().content(Content::flex()).on_sized(move |e| width.set_if_modified(Bounds::of(&e).w));
        if wide {
            page = page.child(rect().width(Size::px(JUMPS + space::XL)).height(Size::fill()).padding((space::XL, 0., 0., space::XL)).child(Jumps { scroll, heights, picked }));
        }
        page.child(ScrollView::new_controlled(scroll).width(Size::flex(1.)).height(Size::fill()).child(rect().width(Size::fill()).padding(space::XL).child(column)))
    }
}

fn measure(mut heights: State<[f32; SECTIONS]>, i: usize, h: f32) {
    let mut next = *heights.peek();
    if next[i] != h {
        next[i] = h;
        heights.set(next);
    }
}

/// Where section `i` starts in the scrolled page.
fn top_of(heights: &[f32; SECTIONS], i: usize) -> f32 {
    space::XL + heights[..i].iter().map(|h| h + space::XL).sum::<f32>()
}

/// Which section the reader is in: the last one whose title reached the top, the one just picked while it is still
/// there, or at the end of the page the last one in view.
fn current(heights: &[f32; SECTIONS], y: f32, viewport: f32, end: bool, picked: Option<usize>) -> usize {
    let reading = y + space::XL + SPY;
    let seen = |i: usize| {
        let top = top_of(heights, i);
        top < if end { y + viewport } else { reading } && top + 1. >= y
    };
    if let Some(p) = picked.filter(|p| seen(*p)) {
        return p;
    }
    if end && let Some(last) = (0..SECTIONS).rev().find(|i| seen(*i)) {
        return last;
    }
    (0..SECTIONS).rev().find(|i| top_of(heights, *i) <= reading).unwrap_or(0)
}

/// The sections of the page as a list beside it; a window too narrow for it has no navigation at all, the page just scrolls.
#[derive(PartialEq)]
struct Jumps {
    scroll: ScrollController,
    heights: State<[f32; SECTIONS]>,
    picked: State<Option<usize>>,
}

impl Component for Jumps {
    fn render(&self) -> impl IntoElement {
        let mut scroll = self.scroll;
        let heights = *self.heights.read();
        let mut picked = self.picked;
        let y = -scroll.position().y;
        let (content, viewport) = scroll.bounds.read().map_or((0., 0.), |(c, v)| (c.height, v.height));
        let end = content > viewport && y + viewport >= content - 1.;
        let on = current(&heights, y, viewport, end, *picked.read());
        let mut jump = move |i: usize| {
            picked.set(Some(i));
            scroll.scroll_to_y(-(top_of(&heights, i) - space::XL) as i32);
        };
        rect()
            .width(Size::fill())
            .a11y_role(AccessibilityRole::Navigation)
            .a11y_alt(tr("Abschnitte"))
            .children(Section::ALL.into_iter().enumerate().map(|(i, section)| Row::new(format!("settings.jump.{i}"), section.title()).selected(i == on).on_press(move |_| jump(i)).into_element()))
            .into_element()
    }
}

#[derive(PartialEq)]
struct UpdatesGroup;

impl Component for UpdatesGroup {
    fn render(&self) -> impl IntoElement {
        let t = use_theme();
        let store = use_store();
        let p = use_prefs();
        let s = p.read();
        updates_group(&t, store, p, &s)
    }
}

fn updates_group(t: &Theme, store: Store, p: Prefs, s: &Settings) -> Element {
    let u = store.model.read().updates.clone();
    let blocked = updates::blocked(store);
    let action = match &u.status {
        UpdateStatus::Ready { .. } => Button::new("settings.update.restart", tr("Neu starten")).primary().disabled(blocked.clone()).on_press(move |_| sheets::updates::restart(store)),
        UpdateStatus::Downloading { .. } if u.cancelling => Button::new("settings.update.cancel", tr("Abbrechen")).disabled(Some(tr("Bricht ab …"))),
        UpdateStatus::Downloading { .. } => Button::new("settings.update.cancel", tr("Abbrechen")).on_press(move |_| updates::cancel(store)),
        UpdateStatus::Available { page, installs: false, .. } => {
            let page = page.clone();
            Button::new("settings.update.page", tr("Download-Seite öffnen")).on_press(move |_| open_external("open url", page.clone()))
        }
        UpdateStatus::Checking => Button::new("settings.update.check", tr("Nach Updates suchen")).disabled(Some(tr("Sucht …"))),
        _ => Button::new("settings.update.check", tr("Nach Updates suchen")).on_press(move |_| updates::check(store, true)),
    };
    let mut status = updates::status_line(&u);
    if blocked.is_some() && matches!(u.status, UpdateStatus::Ready { .. }) {
        status = format!("{status} {}", updates::launching_line());
    }
    let mut rows = vec![Line::new("settings.update.row", trf("Manycraft %@", &[&updates::version()])).hint(status).control(action).into_element()];
    if let Some((version, notes)) = u.news.clone() {
        rows.push(
            Line::new("settings.update.news", trf("Neu in %@", &[&version]))
                .hint(notes)
                .control(Button::new("settings.update.news.ok", tr("Ausblenden")).plain().on_press(move |_| updates::dismiss_news(store)))
                .into_element(),
        );
    }
    rows.push(toggle(p, "settings.update.auto", tr("Updates automatisch laden"), tr("Lädt neue Versionen im Hintergrund und installiert sie beim Beenden."), s.auto_update, |s, on| s.auto_update = on));
    rows.push(toggle(p, "settings.update.pre", tr("Vorabversionen"), tr("Bietet auch Testversionen an, bevor sie veröffentlicht sind."), s.prereleases, |s, on| s.prereleases = on));
    if let Some(previous) = u.previous.clone() {
        let mut note = trf("Version %@ ist noch da, falls die neue Probleme macht.", &[&previous]);
        if blocked.is_some() {
            note = format!("{note} {}", updates::launching_line());
        }
        rows.push(
            Line::new("settings.update.previous", tr("Vorherige Version"))
                .hint(note)
                .control(Button::new("settings.update.back", tr("Zurückkehren")).disabled(blocked).on_press(move |_| sheets::updates::go_back(store)))
                .into_element(),
        );
    }
    rows.push(data_row());
    rows.push(SignOutRow.into_element());
    group(t, Some(Section::Updates.title()), rows, updates::trouble_line(&u))
}

#[cfg(test)]
mod tests {
    use super::{HOTKEYS, SECTIONS, chord_keys, current, space, top_of};

    #[test]
    fn chords_print_as_keys() {
        let keys = chord_keys("ctrl+alt+right");
        assert_eq!(keys.len(), 3);
        assert_eq!(keys[2], "→");
        assert_eq!(chord_keys("ctrl+alt+g").last().map(String::as_str), Some("G"));
    }

    #[test]
    fn every_hotkey_has_a_label_and_a_chord() {
        for (label, chord) in HOTKEYS {
            assert!(!label.is_empty() && chord.contains('+'));
        }
    }

    #[test]
    fn the_spy_follows_the_title_at_the_top() {
        let mut heights = [300f32; SECTIONS];
        heights[0] = 220.;
        let viewport = 820.;
        assert_eq!(current(&heights, 0., viewport, false, None), 0);
        let second = top_of(&heights, 1);
        assert_eq!(current(&heights, second - space::XL * 4., viewport, false, None), 0);
        assert_eq!(current(&heights, second, viewport, false, None), 1);
        let content = top_of(&heights, SECTIONS - 1) + 300.;
        assert_eq!(current(&heights, content - viewport, viewport, true, None), SECTIONS - 1);
        assert_eq!(current(&heights, content - viewport, viewport, true, Some(SECTIONS - 2)), SECTIONS - 2);
    }
}