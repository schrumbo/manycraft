//! The small card that opens from the notification-area icon while connection-only accounts run: who is online, where,
//! and the two ways on. A window of its own that closes when it loses the focus and draws nothing while it waits.

use std::rc::Rc;

use freya::elements::image::ImageHandle;
use freya::prelude::*;
use freya_winit::WinitPlatformExt;
use uuid::Uuid;

use super::accounts::chip;
use super::kit::badge::dot;
use super::kit::button::{Button, Look};
use super::kit::text::{caption, line};
use super::theme::{Theme, font, space};
use super::tray::{Anchor, Pick};
use crate::app::model::{Model, Phase, status};
use crate::core::i18n::{tr, trf};
use crate::core::settings::{self as prefs, Appearance};
use crate::core::themes::{self, Library};

const WIDTH: f32 = 308.;
const ROW: f32 = 46.;
const FACE: f32 = 30.;
const HEAD: f32 = 30.;
const MORE: f32 = 26.;
const FOOT: f32 = 36.;
const PAD: f32 = space::S;
const SHOWN: usize = 6;
const GAP: f64 = 10.;

/// How an online account stands, for its dot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dot {
    Online,
    Waiting,
    Attention,
    Severe,
}

/// One connection-only account that runs.
#[derive(Clone)]
pub struct Row {
    pub account: Uuid,
    pub name: String,
    pub color: u8,
    pub line: String,
    pub dot: Dot,
    pub face: Option<ImageHandle>,
}

/// The connection-only accounts that run, those that need the person first, then by name.
pub fn roster(m: &Model, faces: &std::collections::HashMap<Uuid, ImageHandle>) -> Vec<Row> {
    let mut rows: Vec<Row> = m
        .games
        .values()
        .filter(|g| g.connection && g.phase.is_running())
        .map(|g| {
            let dot = match g.phase {
                Phase::Banned { .. } | Phase::LoginNeeded => Dot::Severe,
                _ if g.needs_attention() => Dot::Attention,
                _ if g.phase.on_server() && !g.hint.link_lost => Dot::Online,
                _ => Dot::Waiting,
            };
            let line = g.phase.server().filter(|s| !s.is_empty()).map_or_else(|| status(g, None), str::to_owned);
            Row { account: g.account_id, name: g.name.clone(), color: m.account(g.account_id).and_then(|a| a.color).unwrap_or(0), line, dot, face: faces.get(&g.account_id).cloned() }
        })
        .collect();
    rows.sort_by_key(|r| (std::cmp::Reverse(r.dot), r.name.to_lowercase()));
    rows
}

impl PartialOrd for Dot {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Dot {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (*self as u8).cmp(&(*other as u8))
    }
}

/// The logical size of the card for `rows` accounts.
fn size(rows: usize) -> (f32, f32) {
    let shown = rows.min(SHOWN) as f32;
    let more = if rows > SHOWN { MORE } else { 0. };
    (WIDTH, PAD * 2. + HEAD + shown * ROW + more + PAD + 1. + PAD + FOOT)
}

/// Where the top left of a card of `card` size goes so it sits beside the icon at `anchor`: above it when the icon is in
/// the lower half of `area` (left, top, right, bottom), below it otherwise, centred on it and kept inside the area.
pub fn place(anchor: Anchor, card: (f64, f64), area: (f64, f64, f64, f64)) -> (f64, f64) {
    let (left, top, right, bottom) = area;
    let x = (anchor.x + anchor.w / 2. - card.0 / 2.).clamp(left + GAP, (right - card.0 - GAP).max(left + GAP));
    let below = anchor.y + anchor.h / 2. < (top + bottom) / 2.;
    let y = if below { anchor.y + anchor.h + GAP } else { anchor.y - card.1 - GAP };
    (x, y.clamp(top + GAP, (bottom - card.1 - GAP).max(top + GAP)))
}

#[cfg(target_os = "windows")]
fn work_area(anchor: Anchor) -> (f64, f64, f64, f64) {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
    let at = POINT { x: (anchor.x + anchor.w / 2.) as i32, y: (anchor.y + anchor.h / 2.) as i32 };
    let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    let found = unsafe { GetMonitorInfoW(MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST), &mut info) };
    if found == 0 {
        return (0., 0., 1e9, 1e9);
    }
    let r = info.rcWork;
    (f64::from(r.left), f64::from(r.top), f64::from(r.right), f64::from(r.bottom))
}

#[cfg(not(target_os = "windows"))]
fn work_area(_: Anchor) -> (f64, f64, f64, f64) {
    (0., 0., 1e9, 1e9)
}

/// The window of the card for `rows` beside the icon at `anchor`; its choices go to `picks`.
pub fn config(rows: Vec<Row>, anchor: Anchor, scale: f64, picks: async_channel::Sender<Pick>) -> WindowConfig {
    let (w, h) = size(rows.len());
    let at = place(anchor, (f64::from(w) * scale, f64::from(h) * scale), work_area(anchor));
    let card = Card { rows: Rc::new(rows), picks };
    WindowConfig::new_app(card)
        .with_size(f64::from(w), f64::from(h))
        .with_decorations(false)
        .with_transparency(true)
        .with_background(Color::TRANSPARENT)
        .with_resizable(false)
        .with_title("Manycraft")
        .with_window_attributes(move |attributes, _| {
            let attributes = attributes.with_position(freya::winit::dpi::PhysicalPosition::new(at.0, at.1)).with_window_level(freya::winit::window::WindowLevel::AlwaysOnTop).with_active(true);
            #[cfg(target_os = "windows")]
            let attributes = {
                use freya::winit::platform::windows::WindowAttributesExtWindows;
                attributes.with_skip_taskbar(true)
            };
            attributes
        })
}

/// Opens the window `config` and gives it the focus; the id comes back for closing it.
pub async fn open(config: WindowConfig) -> freya::winit::window::WindowId {
    let platform = Platform::get();
    let id = platform.launch_window(config).await;
    platform.focus_window(id);
    id
}

struct Card {
    rows: Rc<Vec<Row>>,
    picks: async_channel::Sender<Pick>,
}

impl App for Card {
    fn render(&self) -> impl IntoElement {
        let os_dark = *Platform::get().current_window().preferred_theme.read() == PreferredTheme::Dark;
        let theme = use_provide_context(|| {
            let s = prefs::loaded();
            let library = Library::load(&themes::dir());
            let dark = match s.appearance {
                Appearance::System => os_dark,
                Appearance::Light => false,
                Appearance::Dark => true,
            };
            State::create(Rc::new(super::load(&library, s.theme.as_deref(), dark)))
        });
        let t = theme.read().clone();
        body(&t, &self.rows, &self.picks)
    }
}

fn body(t: &Theme, rows: &[Row], picks: &async_channel::Sender<Pick>) -> Element {
    let (w, h) = size(rows.len());
    let escape = picks.clone();
    let mut card = rect()
        .width(Size::px(w))
        .height(Size::px(h))
        .padding(PAD)
        .background(t.raised)
        .corner_radius(t.shape.sheet)
        .overflow(Overflow::Clip)
        .on_global_key_down(move |e: Event<KeyboardEventData>| {
            if e.key == Key::Named(NamedKey::Escape) {
                let _ = escape.try_send(Pick::Dismiss);
            }
        });
    if let Some(rim) = t.elevation.rim {
        card = card.border(Border::new().fill(rim).width(1.).alignment(BorderAlignment::Inner));
    } else {
        card = card.border(Border::new().fill(t.text3.with_af32(0.3)).width(1.).alignment(BorderAlignment::Inner));
    }
    let head = rect().width(Size::fill()).height(Size::px(HEAD)).padding((0., space::S)).main_align(Alignment::center()).child(caption(t, if rows.len() == 1 { tr("1 Account online") } else { trf("%lld Accounts online", &[&rows.len()]) }));
    let mut list = rect().width(Size::fill()).child(head);
    for r in rows.iter().take(SHOWN) {
        list = list.child(row(t, r));
    }
    if rows.len() > SHOWN {
        list = list.child(rect().width(Size::fill()).height(Size::px(MORE)).padding((0., space::S)).main_align(Alignment::center()).child(caption(t, trf("und %lld weitere", &[&(rows.len() - SHOWN)]))));
    }
    let open = picks.clone();
    let quit = picks.clone();
    let foot = rect()
        .width(Size::fill())
        .height(Size::px(FOOT))
        .direction(Direction::Horizontal)
        .cross_align(Alignment::center())
        .main_align(Alignment::space_between())
        .child(Button::new("popup.quit", tr("Beenden")).look(Look::Plain).on_press(move |_| {
            let _ = quit.try_send(Pick::Quit);
        }))
        .child(Button::new("popup.open", tr("Fenster öffnen")).primary().on_press(move |_| {
            let _ = open.try_send(Pick::Open);
        }));
    card.child(list)
        .child(rect().width(Size::fill()).height(Size::px(1.)).margin((PAD, 0., PAD, 0.)).background(t.text3.with_af32(0.2)))
        .child(foot)
        .into_element()
}

fn row(t: &Theme, r: &Row) -> Element {
    let color = match r.dot {
        Dot::Online => t.success,
        Dot::Waiting => t.text3,
        Dot::Attention => t.attention,
        Dot::Severe => t.danger,
    };
    rect()
        .width(Size::fill())
        .height(Size::px(ROW))
        .padding((0., space::S))
        .direction(Direction::Horizontal)
        .cross_align(Alignment::center())
        .spacing(space::M)
        .child(chip(t, r.face.clone(), &r.name, r.color, FACE))
        .child(
            rect()
                .width(Size::flex(1.))
                .child(line(t, r.name.clone(), font::BODY, t.text1).font_weight(FontWeight::MEDIUM))
                .child(line(t, r.line.clone(), font::CAPTION, t.text2)),
        )
        .child(dot(color))
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f64, y: f64) -> Anchor {
        Anchor { x, y, w: 24., h: 24. }
    }

    #[test]
    fn the_card_opens_above_an_icon_in_a_bottom_taskbar_and_below_one_in_a_top_menu_bar() {
        let area = (0., 0., 1920., 1040.);
        let (_, y) = place(at(1700., 1050.), (300., 200.), area);
        assert!(y + 200. <= 1040.);
        let (_, y) = place(at(1700., 2.), (300., 200.), area);
        assert!(y >= 26.);
    }

    #[test]
    fn the_card_stays_inside_the_area_next_to_a_corner() {
        let area = (0., 0., 1920., 1040.);
        let (x, _) = place(at(1900., 1050.), (300., 200.), area);
        assert!(x + 300. <= 1920.);
        let (x, _) = place(at(0., 1050.), (300., 200.), area);
        assert!(x >= 0.);
    }

    #[test]
    fn only_running_connection_only_accounts_are_listed_trouble_first() {
        let mut m = Model::default();
        let mk = |key: &str, name: &str, connection: bool, phase: Phase| {
            let mut g = crate::app::model::Game::new(key.into(), "b".into(), "i".into(), Uuid::nil(), name.into());
            g.connection = connection;
            g.phase = phase;
            g
        };
        m.games.insert("1".into(), mk("1", "Zed", true, Phase::Playing { server: "mc.example".into(), since: std::time::Instant::now() }));
        m.games.insert("2".into(), mk("2", "Amy", true, Phase::Disconnected { server: Some("mc.example".into()), reason: "x".into() }));
        m.games.insert("3".into(), mk("3", "Bob", false, Phase::Menu));
        m.games.insert("4".into(), mk("4", "Cat", true, Phase::Stopped));
        let rows = roster(&m, &Default::default());
        assert_eq!(rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["Amy", "Zed"]);
        assert_eq!(rows[1].line, "mc.example");
    }
}
