//! The Server section of the Worlds tab: rows with icon, name, address, MOTD, players and ping, and the status pings that fill them.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use freya::elements::image::ImageHandle;
use freya::engine::prelude::AlphaType;
use freya::prelude::*;
use uuid::Uuid;

use super::{DOUBLE, Go, Page, inset, play_button};
use crate::core::motd::Span as Styled;
use crate::core::ping::{self, Status};
use crate::core::proxy::{self, Proxy};
use crate::core::themes::Rgba;
use crate::core::worlds::Server;
use crate::view::icons::{Icon, icon};
use crate::view::kit::row::Row;
use crate::view::kit::text::{caption, figure, line};
use crate::view::kit::{Live, button_focused, off_thread, use_theme};
use crate::view::theme::{Theme, font, iconsize};

pub(super) const ROW: f32 = 76.;
const ICON: f32 = 48.;
const WORKERS: usize = 6;
const REPING: Duration = Duration::from_secs(30);

/// A server's decoded picture: width, height, RGBA.
pub(super) type Picture = (u32, u32, Vec<u8>);

/// What a status ping found: the reply and its picture.
pub(super) struct Pinged {
    pub status: Status,
    pub icon: Option<ImageHandle>,
}

/// The pings by address: absent while pending, None when the server did not answer.
pub(super) type Pings = HashMap<String, Option<Rc<Pinged>>>;

pub(super) fn handle((w, h, rgba): Picture) -> Option<ImageHandle> {
    ImageHandle::from_rgba(w, h, Bytes::from(rgba), AlphaType::Unpremul)
}

type Reply = (String, Option<(Status, Option<Picture>)>);

fn ping_all(list: Vec<String>, through: Option<Proxy>, send: async_channel::Sender<Reply>) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..WORKERS.min(list.len()) {
            s.spawn(|| {
                while let Some(address) = list.get(next.fetch_add(1, Ordering::SeqCst)) {
                    let found = ping::query(address, through.as_ref()).map(|status| {
                        let pic = status.icon.as_deref().and_then(ping::icon);
                        (status, pic)
                    });
                    if send.send_blocking((address.clone(), found)).is_err() {
                        return;
                    }
                }
            });
        }
    });
}

/// Pings every address when the list, the instance or the proxy changes, again when `refresh` counts up and when the window
/// was focused (`regained`) at least `REPING` after the last round; the old answers stay until the new ones come in. Nothing goes out when the proxy does not parse.
pub(super) fn use_pings(id: &str, addresses: Vec<String>, proxy: Option<String>, refresh: State<u64>, regained: Option<Instant>) -> State<Pings> {
    let pings = use_state(Pings::new);
    let latest = use_hook(|| Rc::new(Cell::new(0u64)));
    let started = use_hook(|| Rc::new(Cell::new(None::<Instant>)));
    let kept = use_hook(|| Rc::new(RefCell::new(None::<(String, Vec<String>, Option<String>)>)));
    let deps = (id.to_owned(), addresses, proxy, *refresh.read());
    let ran = started.clone();
    use_side_effect_with_deps(&deps, move |(id, addresses, proxy, _)| {
        let stamp = latest.get() + 1;
        latest.set(stamp);
        let same = kept.borrow().as_ref().is_some_and(|(i, a, p)| i == id && a == addresses && p == proxy);
        if !same {
            pings.soft(HashMap::clear);
            *kept.borrow_mut() = Some((id.clone(), addresses.clone(), proxy.clone()));
        }
        let through = match proxy.as_deref().map(proxy::parse) {
            Some(Ok(p)) => Some(p),
            Some(Err(_)) => return,
            None => None,
        };
        if addresses.is_empty() {
            return;
        }
        let mut list = Vec::new();
        for a in addresses {
            if !list.contains(a) {
                list.push(a.clone());
            }
        }
        let (send, receive) = async_channel::unbounded();
        if off_thread("server-ping", move || ping_all(list, through, send)).is_none() {
            return;
        }
        started.set(Some(Instant::now()));
        let latest = latest.clone();
        spawn(async move {
            while let Ok((address, found)) = receive.recv().await {
                if latest.get() != stamp {
                    return;
                }
                let found = found.map(|(status, pic)| Rc::new(Pinged { status, icon: pic.and_then(handle) }));
                pings.soft(|m| {
                    m.insert(address, found);
                });
            }
        });
    });
    let mut refresh = refresh;
    use_side_effect_with_deps(&regained, move |regained| {
        if regained.is_some() && ran.get().is_some_and(|at| at.elapsed() >= REPING) {
            let next = *refresh.peek() + 1;
            refresh.set(next);
        }
    });
    pings
}

/// One row of the list with everything it shows.
#[derive(Clone)]
pub(super) struct Entry {
    pub at: usize,
    pub server: Server,
    pub go: Go,
    pub saved: Option<ImageHandle>,
    pub focus: bool,
    pub ping: Option<Option<Rc<Pinged>>>,
    pub scope: (String, Option<Uuid>),
}

impl Entry {
    fn same(&self, other: &Self) -> bool {
        let go = match (&self.go, &other.go) {
            (Go::Ready(_), Go::Ready(_)) => true,
            (Go::Off(a), Go::Off(b)) => a == b,
            _ => false,
        };
        let ping = match (&self.ping, &other.ping) {
            (None, None) | (Some(None), Some(None)) => true,
            (Some(Some(a)), Some(Some(b))) => Rc::ptr_eq(a, b),
            _ => false,
        };
        self.at == other.at && self.server == other.server && self.saved == other.saved && self.focus == other.focus && self.scope == other.scope && go && ping
    }
}

const LEGIBLE: f64 = 4.5;

fn rgba(c: Color) -> Rgba {
    Rgba { r: c.r(), g: c.g(), b: c.b(), a: 255 }
}

fn behind(top: Color, under: Rgba) -> Rgba {
    let a = f32::from(top.a()) / 255.;
    let m = |x: u8, y: u8| (f32::from(x) * a + f32::from(y) * (1. - a)).round() as u8;
    Rgba { r: m(top.r(), under.r), g: m(top.g(), under.g), b: m(top.b(), under.b), a: 255 }
}

fn grounds(t: &Theme, selected: bool) -> Vec<Rgba> {
    let mut grounds = vec![rgba(t.surface), rgba(t.raised)];
    if selected {
        grounds = grounds.into_iter().map(|g| behind(t.selection, g)).collect();
    }
    grounds
}

fn readable(grounds: &[Rgba], rgb: (u8, u8, u8)) -> Color {
    let ink = grounds.iter().fold(Rgba { r: rgb.0, g: rgb.1, b: rgb.2, a: 255 }, |ink, ground| ink.readable_on(*ground, LEGIBLE));
    Color::from_rgb(ink.r, ink.g, ink.b)
}

fn motd(t: &Theme, spans: &[Styled], selected: bool) -> Element {
    let grounds = grounds(t, selected);
    let mut p = paragraph().width(Size::fill()).font_size(font::CAPTION).color(t.text2).max_lines(2);
    for s in spans {
        let mut span = Span::new(s.text.clone());
        if let Some(rgb) = s.color {
            span = span.color(readable(&grounds, rgb));
        }
        if s.bold {
            span = span.font_weight(FontWeight::SEMI_BOLD);
        }
        if s.italic {
            span = span.font_slant(FontSlant::Italic);
        }
        p = p.span(span);
    }
    p.into_element()
}

fn well(t: &Theme, picture: Option<ImageHandle>) -> Element {
    let well = rect().width(Size::px(ICON)).height(Size::px(ICON)).corner_radius(t.shape.control).overflow(Overflow::Clip).background(t.well).center();
    match picture {
        Some(handle) => well.child(image(handle).width(Size::px(ICON)).height(Size::px(ICON)).aspect_ratio(AspectRatio::Max).image_cover(ImageCover::Center)).into_element(),
        None => well.child(icon(t, Icon::Globe, iconsize::L, t.text3)).into_element(),
    }
}

/// A server of the instance's list: Spielen while the pointer rests on it or it is selected, and a double click or Enter plays it too; Entf and the context menu remove it.
pub(super) struct ServerLine {
    pub entry: Entry,
    pub chosen: State<Option<usize>>,
    pub page: Page,
}

impl PartialEq for ServerLine {
    fn eq(&self, other: &Self) -> bool {
        self.chosen == other.chosen && self.entry.same(&other.entry)
    }
}

impl Component for ServerLine {
    fn render(&self) -> impl IntoElement {
        let t = use_theme();
        let mut last = use_state(|| None::<Instant>);
        let (at, chosen) = (self.entry.at, self.chosen);
        let e = &self.entry;
        let page = self.page.clone();
        let selected = *chosen.read() == Some(at);
        let shown = e.ping.as_ref().and_then(|p| p.clone());
        let mut body = rect().width(Size::fill()).spacing(1.).child(caption(&t, e.server.address.clone()));
        if let Some(p) = shown.as_ref().filter(|p| !p.status.motd.is_empty()) {
            body = body.child(motd(&t, &p.status.motd, selected));
        }
        let mut row = Row::new(format!("instance.servers.row.{at}"), e.server.name.clone()).height(inset(ROW)).selected(selected).body(body);
        let picture = shown.as_ref().and_then(|p| p.icon.clone()).or_else(|| e.saved.clone());
        row = row.leading(well(&t, picture));
        match (&e.ping, &shown) {
            (Some(_), Some(p)) => {
                let mut side = rect().spacing(1.).cross_align(Alignment::End);
                if let Some(online) = p.status.online {
                    let text = match p.status.max {
                        Some(max) => format!("{online} / {max}"),
                        None => online.to_string(),
                    };
                    side = side.child(figure(&t, text, font::CALLOUT, if selected { t.accent_text } else { t.text2 }));
                }
                if let Some(ms) = p.status.ping_ms {
                    side = side.child(line(&t, crate::core::i18n::trf("%lld ms", &[&ms]), font::CAPTION, t.text3).font_tabular());
                }
                row = row.trailing(side);
            }
            (Some(_), None) => row = row.trailing(caption(&t, crate::core::i18n::tr("Nicht erreichbar"))),
            _ => {}
        }
        let go = e.go.clone();
        let play = go.clone();
        let (press_page, key_page, focus_page, menu_page) = (page.clone(), page.clone(), page.clone(), page);
        let (key_go, menu_go) = (go.clone(), go.clone());
        let menu_server = e.server.clone();
        let row = row
            .reveal(play_button(format!("instance.servers.play.{at}"), &play, true))
            .reserve(play_button(format!("instance.servers.room.{at}"), &play, false))
            .autofocus(e.focus)
            .on_press(move |()| {
                press_page.pick_server(at);
                let now = Instant::now();
                let twice = last.peek().is_some_and(|t| now.duration_since(t) < DOUBLE);
                last.set(Some(now));
                if twice && let Go::Ready(run) = &go {
                    run.call(());
                }
            })
            .on_focus(move |()| focus_page.pick_server(at))
            .on_secondary(move |pos| menu_page.open_server_menu(at, &menu_server, &menu_go, pos));
        rect().width(Size::fill()).on_key_down(move |ev: Event<KeyboardEventData>| {
            if !ev.modifiers.is_empty() || button_focused() {
                return;
            }
            if ev.key == Key::Named(NamedKey::Enter)
                && let Go::Ready(run) = &key_go
            {
                key_page.pick_server(at);
                run.call(());
                ev.stop_propagation();
            }
        }).child(row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(go: Go, scope: (&str, Option<Uuid>)) -> Entry {
        let server = Server { name: "A".into(), address: "a.example".into(), icon: None, at: 0 };
        Entry { at: 0, server, go, saved: None, focus: false, ping: None, scope: (scope.0.into(), scope.1) }
    }

    #[test]
    fn an_unchanged_entry_is_the_same_even_with_a_new_handler() {
        let a = entry(Go::Ready(EventHandler::new(|()| {})), ("i", None));
        assert!(a.same(&entry(Go::Ready(EventHandler::new(|()| {})), ("i", None))));
        assert!(!a.same(&entry(Go::Ready(EventHandler::new(|()| {})), ("j", None))));
        assert!(!a.same(&entry(Go::Ready(EventHandler::new(|()| {})), ("i", Some(Uuid::nil())))));
        assert!(!a.same(&entry(Go::Off("x".into()), ("i", None))));
        assert!(entry(Go::Off("x".into()), ("i", None)).same(&entry(Go::Off("x".into()), ("i", None))));
        assert!(!entry(Go::Off("x".into()), ("i", None)).same(&entry(Go::Off("y".into()), ("i", None))));
    }

    #[test]
    fn a_pending_entry_differs_from_a_missed_one() {
        let mut a = entry(Go::Off("x".into()), ("i", None));
        let mut b = a.clone();
        a.ping = Some(None);
        assert!(!a.same(&b));
        b.ping = Some(None);
        assert!(a.same(&b));
    }

    const CODES: [(u8, u8, u8); 16] = [
        (0x00, 0x00, 0x00),
        (0x00, 0x00, 0xaa),
        (0x00, 0xaa, 0x00),
        (0x00, 0xaa, 0xaa),
        (0xaa, 0x00, 0x00),
        (0xaa, 0x00, 0xaa),
        (0xff, 0xaa, 0x00),
        (0xaa, 0xaa, 0xaa),
        (0x55, 0x55, 0x55),
        (0x55, 0x55, 0xff),
        (0x55, 0xff, 0x55),
        (0x55, 0xff, 0xff),
        (0xff, 0x55, 0x55),
        (0xff, 0x55, 0xff),
        (0xff, 0xff, 0x55),
        (0xff, 0xff, 0xff),
    ];

    #[test]
    fn every_motd_colour_is_legible_in_every_theme_and_keeps_its_hue() {
        let library = crate::core::themes::Library::load(&std::env::temp_dir().join("manycraft-no-user-themes"));
        assert!(!library.themes.is_empty());
        for source in &library.themes {
            for dark in [false, true] {
                let t = Theme::new(source, dark);
                for selected in [false, true] {
                    let grounds = grounds(&t, selected);
                    for rgb in CODES {
                        let got = readable(&grounds, rgb);
                        let got = Rgba { r: got.r(), g: got.g(), b: got.b(), a: 255 };
                        for g in &grounds {
                            assert!(got.contrast(*g) >= LEGIBLE - 0.1, "{} dark={dark} selected={selected} {rgb:?} -> {got:?} on {g:?}", source.id);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_colour_that_reads_well_is_left_alone_and_a_weak_one_keeps_its_family() {
        let white = [Rgba::WHITE];
        let black = [Rgba::BLACK];
        let kept = readable(&black, (0xff, 0xff, 0x55));
        assert_eq!((kept.r(), kept.g(), kept.b()), (0xff, 0xff, 0x55));
        let blue = readable(&black, (0x55, 0x55, 0xff));
        assert!(blue.b() == 0xff && blue.r() == blue.g() && blue.r() >= 0x55);
        let dark_blue = readable(&black, (0x00, 0x00, 0xaa));
        assert!(dark_blue.b() > dark_blue.r() && dark_blue.b() > dark_blue.g());
        let gold = readable(&white, (0xff, 0xaa, 0x00));
        assert!(gold.r() > gold.g() && gold.g() > gold.b());
        assert!(rgba(Color::from_rgb(gold.r(), gold.g(), gold.b())).contrast(Rgba::WHITE) >= LEGIBLE - 0.1);
        let aqua = readable(&white, (0x55, 0xff, 0xff));
        assert!(aqua.r() < aqua.g() && aqua.g() >= aqua.b().saturating_sub(8));
    }
}