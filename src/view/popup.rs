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

/// Where the card stands: not there, on its way up, or up as window `I`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot<I> {
    Closed,
    Opening,
    Open(I),
}

impl<I> Default for Slot<I> {
    fn default() -> Self {
        Self::Closed
    }
}

impl<I> Slot<I> {
    /// Whether a card is on its way up.
    pub fn opening(&self) -> bool {
        matches!(self, Self::Opening)
    }

    /// Starts a card; false when one is on its way or up already.
    pub fn begin(&mut self) -> bool {
        if matches!(self, Self::Closed) {
            *self = Self::Opening;
            true
        } else {
            false
        }
    }

    /// The window of the card came up; returns a window that has to close, the card itself when it was dropped meanwhile.
    pub fn opened(&mut self, id: I) -> Option<I> {
        match std::mem::replace(self, Self::Closed) {
            Self::Opening => {
                *self = Self::Open(id);
                None
            }
            Self::Open(old) => {
                *self = Self::Open(id);
                Some(old)
            }
            Self::Closed => Some(id),
        }
    }

    /// Drops the card; returns its window when it was up, and whether there was a card at all.
    pub fn close(&mut self) -> (Option<I>, bool) {
        match std::mem::replace(self, Self::Closed) {
            Self::Open(id) => (Some(id), true),
            Self::Opening => (None, true),
            Self::Closed => (None, false),
        }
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

/// A screen the card can open on: the area it may use as (left, top, right, bottom) in physical pixels, and its scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Screen {
    pub area: (f64, f64, f64, f64),
    pub scale: f64,
}

impl Screen {
    #[cfg_attr(target_os = "windows", allow(dead_code))]
    fn gap_to(&self, at: (f64, f64)) -> f64 {
        let (left, top, right, bottom) = self.area;
        let dx = (left - at.0).max(at.0 - right).max(0.);
        let dy = (top - at.1).max(at.1 - bottom).max(0.);
        dx.hypot(dy)
    }
}

/// The screen that holds `at`, else the nearest one; none when there are no screens.
#[cfg_attr(target_os = "windows", allow(dead_code))]
pub fn screen_at(screens: &[Screen], at: (f64, f64)) -> Option<Screen> {
    screens.iter().copied().min_by(|a, b| a.gap_to(at).total_cmp(&b.gap_to(at)))
}

/// The screen for the icon at `anchor`; `scale` stands in when the system names none.
pub async fn screen(anchor: Anchor, scale: f64) -> Screen {
    let at = (anchor.x + anchor.w / 2., anchor.y + anchor.h / 2.);
    found(at, scale).await.unwrap_or(Screen { area: (f64::MIN / 4., f64::MIN / 4., f64::MAX / 4., f64::MAX / 4.), scale })
}

#[cfg(target_os = "windows")]
async fn found(at: (f64, f64), scale: f64) -> Option<Screen> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    let point = POINT { x: at.0 as i32, y: at.1 as i32 };
    let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
    let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
        return None;
    }
    let (mut dpi_x, mut dpi_y) = (0u32, 0u32);
    let known = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) } == 0 && dpi_x > 0;
    let r = info.rcWork;
    Some(Screen { area: (f64::from(r.left), f64::from(r.top), f64::from(r.right), f64::from(r.bottom)), scale: if known { f64::from(dpi_x) / 96. } else { scale } })
}

#[cfg(not(target_os = "windows"))]
async fn found(at: (f64, f64), _: f64) -> Option<Screen> {
    let screens = Platform::get()
        .post_callback(|ctx| {
            ctx.active_event_loop
                .available_monitors()
                .map(|m| {
                    let (origin, size) = (m.position(), m.size());
                    let (left, top) = (f64::from(origin.x), f64::from(origin.y));
                    Screen { area: (left, top, left + f64::from(size.width), top + f64::from(size.height)), scale: m.scale_factor() }
                })
                .collect::<Vec<_>>()
        })
        .await
        .ok()?;
    screen_at(&screens, at)
}

/// The window of the card for `rows` beside the icon at `anchor` on `screen`; its choices go to `picks`, and it draws
/// with `theme`, the one of the manager window.
pub fn config(rows: Vec<Row>, anchor: Anchor, screen: Screen, theme: Rc<Theme>, picks: async_channel::Sender<Pick>) -> WindowConfig {
    let (w, h) = size(rows.len());
    let at = place(anchor, (f64::from(w) * screen.scale, f64::from(h) * screen.scale), screen.area);
    let card = Card { rows: Rc::new(rows), theme, picks };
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
    theme: Rc<Theme>,
    picks: async_channel::Sender<Pick>,
}

impl App for Card {
    fn render(&self) -> impl IntoElement {
        let theme = use_provide_context(|| State::create(self.theme.clone()));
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
    fn a_second_start_while_the_card_comes_up_is_refused() {
        let mut slot = Slot::<u8>::default();
        assert!(slot.begin());
        assert!(slot.opening());
        assert!(!slot.begin());
        assert_eq!(slot.opened(1), None);
        assert_eq!(slot, Slot::Open(1));
        assert!(!slot.begin());
    }

    #[test]
    fn a_card_dropped_while_it_comes_up_closes_the_moment_it_is_there() {
        let mut slot = Slot::<u8>::default();
        assert!(slot.begin());
        assert_eq!(slot.close(), (None, true));
        assert_eq!(slot.opened(1), Some(1));
        assert_eq!(slot, Slot::Closed);
        assert!(slot.begin());
    }

    #[test]
    fn a_new_window_replaces_and_closes_the_one_that_stood() {
        let mut slot = Slot::Open(1u8);
        assert_eq!(slot.opened(2), Some(1));
        assert_eq!(slot, Slot::Open(2));
        assert_eq!(slot.close(), (Some(2), true));
        assert_eq!(slot.close(), (None, false));
    }

    #[test]
    fn the_screen_of_the_icon_is_the_one_that_holds_it_else_the_nearest() {
        let left = Screen { area: (-1920., 0., 0., 1080.), scale: 1. };
        let right = Screen { area: (0., 0., 2560., 1440.), scale: 1.5 };
        assert_eq!(screen_at(&[left, right], (-10., 500.)), Some(left));
        assert_eq!(screen_at(&[left, right], (2000., 1400.)), Some(right));
        assert_eq!(screen_at(&[left, right], (-3000., 500.)), Some(left));
        assert_eq!(screen_at(&[], (0., 0.)), None);
    }

    #[test]
    fn the_card_stays_on_a_screen_left_of_the_origin() {
        let area = (-1920., 0., 0., 1040.);
        let (x, y) = place(at(-20., 1050.), (300., 200.), area);
        assert!(x >= -1920. && x + 300. <= 0.);
        assert!(y + 200. <= 1040.);
    }

    #[test]
    fn an_icon_without_a_rectangle_is_placed_by_the_click() {
        let area = (0., 0., 1920., 1080.);
        let (x, y) = place(Anchor { x: 1800., y: 1070., w: 0., h: 0. }, (300., 200.), area);
        assert!(x + 300. <= 1920. && y + 200. <= 1080.);
        let (_, y) = place(Anchor { x: 1800., y: 5., w: 0., h: 0. }, (300., 200.), area);
        assert!(y >= 5.);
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
