//! The Server section of the Worlds tab: rows with icon, name, address, MOTD, players and ping, and the status pings that fill them.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use freya::elements::image::ImageHandle;
use freya::engine::prelude::AlphaType;
use freya::prelude::*;
use uuid::Uuid;

use super::{DOUBLE, Go, play_button};
use crate::core::motd::Span as Styled;
use crate::core::ping::{self, Status};
use crate::core::proxy::{self, Proxy};
use crate::core::worlds::Server;
use crate::view::icons::{Icon, icon};
use crate::view::kit::row::Row;
use crate::view::kit::text::{caption, figure, line};
use crate::view::kit::{Live, off_thread, use_theme};
use crate::view::theme::{Theme, font, iconsize};

pub(super) const ROW: f32 = 76.;
const ICON: f32 = 48.;
const WORKERS: usize = 6;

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

/// Pings every address once per change of the list, through `proxy` when given; nothing goes out when the proxy does not parse.
pub(super) fn use_pings(id: &str, addresses: Vec<String>, proxy: Option<String>) -> State<Pings> {
    let pings = use_state(Pings::new);
    let latest = use_hook(|| Rc::new(Cell::new(0u64)));
    let deps = (id.to_owned(), addresses, proxy);
    use_side_effect_with_deps(&deps, move |(_, addresses, proxy)| {
        let stamp = latest.get() + 1;
        latest.set(stamp);
        pings.soft(HashMap::clear);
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
    pings
}

/// One row of the list with everything it shows.
#[derive(Clone)]
pub(super) struct Entry {
    pub at: usize,
    pub server: Server,
    pub go: Go,
    pub saved: Option<ImageHandle>,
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
        self.at == other.at && self.server == other.server && self.saved == other.saved && self.scope == other.scope && go && ping
    }
}

fn readable(t: &Theme, rgb: (u8, u8, u8)) -> Color {
    let luma = |c: Color| 0.299 * f32::from(c.r()) + 0.587 * f32::from(c.g()) + 0.114 * f32::from(c.b());
    let color = Color::from_rgb(rgb.0, rgb.1, rgb.2);
    if (luma(color) - luma(t.raised)).abs() < 70. { t.text1 } else { color }
}

fn motd(t: &Theme, spans: &[Styled]) -> Element {
    let mut p = paragraph().width(Size::fill()).font_size(font::CAPTION).color(t.text2).max_lines(2);
    for s in spans {
        let mut span = Span::new(s.text.clone());
        if let Some(rgb) = s.color {
            span = span.color(readable(t, rgb));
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

/// A server of the instance's list: Spielen while the pointer rests on it or it is selected, and a double click plays it too.
pub(super) struct ServerLine {
    pub entry: Entry,
    pub chosen: State<Option<usize>>,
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
        let (at, mut chosen) = (self.entry.at, self.chosen);
        let e = &self.entry;
        let shown = e.ping.as_ref().and_then(|p| p.clone());
        let mut body = rect().width(Size::fill()).spacing(1.).child(caption(&t, e.server.address.clone()));
        if let Some(p) = shown.as_ref().filter(|p| !p.status.motd.is_empty()) {
            body = body.child(motd(&t, &p.status.motd));
        }
        let selected = *chosen.read() == Some(at);
        let mut row = Row::new(format!("instance.servers.row.{at}"), e.server.name.clone()).height(ROW).selected(selected).body(body);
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
        row.reveal(play_button(format!("instance.servers.play.{at}"), &play))
            .on_press(move |()| {
                chosen.set(Some(at));
                let now = Instant::now();
                let twice = last.peek().is_some_and(|t| now.duration_since(t) < DOUBLE);
                last.set(Some(now));
                if twice && let Go::Ready(run) = &go {
                    run.call(());
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(go: Go, scope: (&str, Option<Uuid>)) -> Entry {
        let server = Server { name: "A".into(), address: "a.example".into(), icon: None };
        Entry { at: 0, server, go, saved: None, ping: None, scope: (scope.0.into(), scope.1) }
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
}
