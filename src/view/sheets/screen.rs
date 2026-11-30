//! Bildschirm: what the server shows a connection-only account. The map in its hand, an open menu to click, the titles,
//! and a chat line to answer them, all in one sheet.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::OnceLock;

use freya::elements::image::ImageHandle;
use freya::engine::prelude::AlphaType;
use freya::prelude::*;

use crate::app::event::Event as AppEvent;
use crate::app::model::{Game, Model, Need};
use crate::core::chat_text::{self, Run};
use crate::core::headless::{MAP_SIDE, Profile, item_icon, map_rgba};
use crate::core::i18n::{tr, trf};
use crate::core::ipc::{Click, Menu, Slot, Titles};
use super::dialog_chat::Talk;
use super::dialog_shots::{Pictures, WIDE};
use crate::view::drive::use_spot;
use crate::view::icons::{Icon, icon};
use crate::view::kit::button::Button;
use crate::view::kit::field::Field;
use crate::view::kit::sheet::{self, Card, Primary};
use crate::view::kit::text::{caption, figure, line, para, spacer, strong};
use crate::view::kit::tooltip::WithTip;
use crate::view::kit::{Live, held, ring, use_theme};
use crate::view::store::{Store, use_store};
use crate::view::theme::{Theme, WAITING, font, frame, iconsize, level, space};

const CELL_W: f32 = 72.;
const CELL_MIN: f32 = 44.;
const TITLE_LINES: usize = 3;
const CELL_H: f32 = 52.;
const NAME_LINES: usize = 2;
const MAP_BESIDE: f32 = 2.;
const MAP_ALONE: f32 = 3.;
const CARD_CHROME: f32 = 140.;
const GUTTER: f32 = space::M;
const PICTURE_RESERVE: f32 = 112.;
const PICTURE_MIN: f32 = 200.;
const WIDE_MIN: f32 = 980.;
const CHAT_W: f32 = 340.;
const CARD_MAX: f32 = 1120.;
const PICTURE_MAX: f32 = 720.;
const PICTURE_NARROW: f32 = 480.;
const BODY_MIN: f32 = 120.;
const BODY_MAX: f32 = 780.;
const CHAT_NARROW_H: f32 = 340.;
const CARRY_OFFSET: f32 = 14.;
const CHIP: f32 = 28.;
const PLAYER_SLOTS: usize = 36;
const HOTBAR: usize = 27;
const ICON: f32 = 32.;
const ICON_PX: u32 = 64;
const ICONS_KEPT: usize = 600;
const COUNT_INK: u32 = 0xAAAAAA;

type IconKey = (String, Option<u32>, bool, Option<Profile>);
type Pixels = (u32, u32, Vec<u8>);
type Reply = async_channel::Sender<Option<Option<Pixels>>>;

thread_local! {
    static ICONS: RefCell<HashMap<IconKey, Option<ImageHandle>>> = RefCell::new(HashMap::new());
}

fn cached_icon(key: &IconKey) -> Option<Option<ImageHandle>> {
    ICONS.with(|i| i.borrow().get(key).cloned())
}

fn remember_icon(key: IconKey, picture: Option<ImageHandle>) {
    ICONS.with(|i| {
        let mut i = i.borrow_mut();
        if i.len() >= ICONS_KEPT {
            i.clear();
        }
        i.insert(key, picture);
    });
}

/// Draws one item at a time on a thread of its own and keeps every picture it made, so a menu of fifty stacks of stone
/// draws stone once. `None` back means the game's art could not be read; that is not kept, and the slot shows its name instead.
fn painter() -> &'static async_channel::Sender<(IconKey, Reply)> {
    static PAINTER: OnceLock<async_channel::Sender<(IconKey, Reply)>> = OnceLock::new();
    PAINTER.get_or_init(|| {
        let (tx, rx) = async_channel::unbounded::<(IconKey, Reply)>();
        let _ = std::thread::Builder::new().name("menu-icons".into()).spawn(move || {
            let mut made: HashMap<IconKey, Option<Pixels>> = HashMap::new();
            while let Ok((key, reply)) = rx.recv_blocking() {
                if reply.is_closed() {
                    continue;
                }
                if let Some(done) = made.get(&key) {
                    let _ = reply.send_blocking(Some(done.clone()));
                    continue;
                }
                match item_icon(&key.0, key.1, key.2, key.3.as_ref(), ICON_PX) {
                    Ok(drawn) => {
                        let pixels = drawn.map(|i| (i.width(), i.height(), i.into_raw()));
                        if made.len() >= ICONS_KEPT {
                            made.clear();
                        }
                        made.insert(key, pixels.clone());
                        let _ = reply.send_blocking(Some(pixels));
                    }
                    Err(_) => {
                        let _ = reply.send_blocking(None);
                    }
                }
            }
        });
        tx
    })
}

async fn paint(key: IconKey) -> Option<Option<ImageHandle>> {
    let (tx, rx) = async_channel::bounded(1);
    painter().send((key, tx)).await.ok()?;
    let pixels = rx.recv().await.ok()??;
    Some(pixels.and_then(|(w, h, rgba)| ImageHandle::from_rgba(w, h, Bytes::from(rgba), AlphaType::Unpremul)))
}

/// Opens the Bildschirm of the game `key`.
pub fn open(store: Store, key: &str) {
    store.dispatch(AppEvent::LookAtScreen(Some(key.to_owned())));
    sheet::open(store.ui, Screen { key: key.to_owned() });
}

/// The game whose dialog Bildschirm zeigen opens: the connection-only account selected alone, or else the first that
/// shows something unseen, or else the first that shows anything.
pub fn target(store: Store) -> Option<String> {
    let m = store.model.peek();
    let selected = store.ui.selection.peek();
    selected.iter().find(|k| selected.len() == 1 && m.games.get(*k).is_some_and(|g| g.connection)).cloned().or_else(|| first_showing(&m))
}

/// The game whose dialog the palette opens: the one connection-only account selected.
pub fn account_target(store: Store) -> Option<String> {
    let m = store.model.peek();
    let selected = store.ui.selection.peek();
    let [key] = selected.iter().collect::<Vec<_>>()[..] else { return None };
    m.games.get(key).filter(|g| g.connection).map(|_| key.clone())
}

fn shows(g: &Game) -> bool {
    g.connection && g.phase.is_running() && g.shows.any()
}

fn first_showing(m: &Model) -> Option<String> {
    let mut keys: Vec<(bool, &String)> = m.games.iter().filter(|(_, g)| shows(g)).map(|(k, g)| (g.need() != Some(Need::Screen), k)).collect();
    keys.sort();
    keys.first().map(|(_, k)| (*k).clone())
}

fn connected(g: &Game) -> bool {
    g.connection && g.phase.can_chat()
}

#[derive(PartialEq)]
struct Screen {
    key: String,
}

type Picture = Rc<RefCell<Option<(u64, ImageHandle)>>>;

impl Component for Screen {
    fn render(&self) -> impl IntoElement {
        let t = use_theme();
        let store = use_store();
        let mut inventory = use_state(|| false);
        let mut ask = use_state(|| None::<String>);
        let picture: Picture = use_hook(Picture::default);
        use_drop(move || store.dispatch(AppEvent::LookAtScreen(None)));
        let _ = store.screen.read();
        let m = store.model.read();
        let (w, h) = *store.ui.window.read();
        let key = self.key.clone();
        let game = m.games.get(&key);
        let live = game.is_some_and(connected);
        let name = game.and_then(|g| m.account(g.account_id)).map(|a| a.name.clone()).unwrap_or_default();
        let screen = m.screens.get(&key).filter(|_| live);
        let map = screen.and_then(|s| s.map.as_ref().map(|p| (s.map_seq, p)));
        let menu = screen.and_then(|s| s.menu.as_ref());
        let wide = w >= WIDE_MIN;
        let columns = menu.map_or(9, |m| usize::from(m.columns.max(1)).max(9));
        let body_h = body_height(h);
        let room_of = |card: f32| card - space::XL * 2. - GUTTER - if wide { CHAT_W + space::XL } else { 0. };
        let room = if wide { room_of((w - space::L * 2.).min(CARD_MAX)) } else { (w - space::L * 2.).max(frame::SHEET_NARROW) - space::XL * 2. - GUTTER };
        let cell = ((room - columns.saturating_sub(1) as f32 * space::XS) / columns as f32).clamp(CELL_MIN, CELL_W);
        let grid_w = menu.map_or(0., |_| grid_width(columns, cell));
        let beside = menu.is_some() && map.is_some() && grid_w + MAP_SIDE as f32 * MAP_BESIDE + space::XL <= room;
        let scale = if menu.is_some() { MAP_BESIDE } else { MAP_ALONE };
        let side = (MAP_SIDE as f32 * scale).min((body_h - space::XL - space::XS).max(MAP_SIDE as f32));
        let width = if wide {
            (w - space::L * 2.).min(CARD_MAX)
        } else {
            (grid_w.max(if map.is_some() { side } else { 0. }).max(PICTURE_NARROW) + space::XL * 2. + GUTTER).max(frame::SHEET).min((w - space::L * 2.).max(frame::SHEET_NARROW))
        };
        let pictures_w = picture_width(if wide { room } else { width - space::XL * 2. - GUTTER }, body_h);

        let mut body = rect().width(Size::fill()).padding((0., GUTTER, 0., 0.)).spacing(space::L);
        if let Some(titles) = screen.map(|s| &s.titles).filter(|ti| ti.title.is_some() || ti.subtitle.is_some() || ti.actionbar.is_some()) {
            body = body.child(titles_block(&t, titles));
        }
        body = body.child(Pictures { key: key.clone(), live, width: pictures_w }.into_element());
        let shown_map = map.and_then(|(seq, p)| {
            let mut held_picture = picture.borrow_mut();
            if held_picture.as_ref().is_none_or(|(at, _)| *at != seq) {
                *held_picture = ImageHandle::from_rgba(MAP_SIDE as u32, MAP_SIDE as u32, Bytes::from(map_rgba(&p.colors)), AlphaType::Unpremul).map(|i| (seq, i));
            }
            held_picture.as_ref().map(|(_, i)| map_block(&t, i.clone(), side))
        });
        let menu_block = menu.map(|mn| menu_block(&t, store, &key, mn, live, inventory, cell));
        match (shown_map, menu_block) {
            (Some(p), Some(mb)) if beside => body = body.child(rect().key("beside").horizontal().spacing(space::XL).child(p).child(mb)),
            (p, mb) => {
                if let Some(p) = p {
                    body = body.child(rect().key("map").width(Size::fill()).cross_align(Alignment::Center).child(p));
                }
                if let Some(mb) = mb {
                    body = body.child(mb);
                }
            }
        }
        if menu.is_some_and(|mn| mn.readable && mn.slots.len() >= usize::from(mn.top) + PLAYER_SLOTS) {
            let toggle = Button::new("screen.inventory", if *inventory.read() { tr("Inventar ausblenden") } else { tr("Inventar zeigen") }).plain().glyph(if *inventory.read() { Icon::ChevronUp } else { Icon::ChevronDown }).on_press(move |_| {
                let open = *inventory.peek();
                inventory.set(!open);
            });
            body = body.child(rect().key("toggle").horizontal().child(toggle));
        }
        let headless = game.is_some_and(|g| g.headless);
        drop(m);
        let talk = Talk { key: key.clone(), live, focus: true, ask };
        let content = if wide {
            rect()
                .width(Size::fill())
                .height(Size::px(body_h))
                .horizontal()
                .spacing(space::XL)
                .content(Content::flex())
                .child(ScrollView::new().width(Size::flex(1.)).height(Size::fill()).child(body))
                .child(rect().width(Size::px(CHAT_W)).height(Size::fill()).child(talk))
                .into_element()
        } else {
            let chat_h = CHAT_NARROW_H.min(body_h);
            let stacked = body.child(rect().key("talk").width(Size::fill()).height(Size::px(chat_h)).child(talk));
            ScrollView::new().width(Size::fill()).height(Size::auto()).max_height(Size::px(body_h)).child(stacked).into_element()
        };
        let ui = store.ui;
        let done = Primary { label: tr("Fertig"), disabled: None, danger: false, busy: false, run: EventHandler::new(move |_| sheet::close(ui)) };
        let heading = if name.is_empty() { tr("Konto") } else { name };
        let mut card = Card::new("screen", heading).body(content).secondary(done).secondary_id("screen.done").width(width).on_escape(move |()| {
            if ask.peek().is_some() {
                ask.set(None);
            } else {
                sheet::close(ui);
            }
        });
        if headless {
            let shots = key.clone();
            card = card.leading(Button::new("screen.shots", tr("Screenshots")).plain().glyph(Icon::Image).on_press(move |_| crate::view::grid::shots::open(store, &shots)));
        }
        card
    }
}

/// The height the body gets in a window `h` high: what is left under the sheet's top once the card's own title, padding and buttons are paid for.
fn body_height(h: f32) -> f32 {
    (h - frame::SHEET_TOP - space::L - CARD_CHROME).clamp(BODY_MIN, BODY_MAX)
}

/// The width of the big picture in a column `room` wide: as wide as the column allows, but narrow enough that the picture,
/// its button and the strip under it fit a body `body` high.
fn picture_width(room: f32, body: f32) -> f32 {
    room.min(PICTURE_MAX).min(((body - PICTURE_RESERVE) * WIDE).max(PICTURE_MIN)).max(0.)
}

fn grid_width(columns: usize, cell: f32) -> f32 {
    columns as f32 * cell + columns.saturating_sub(1) as f32 * space::XS
}

fn titles_block(t: &Theme, titles: &Titles) -> Element {
    let mut column = rect().key("titles").width(Size::fill()).spacing(space::XXS);
    if let Some(title) = &titles.title {
        column = column.child(strong(t, title.text.clone(), font::TITLE3, t.text1).width(Size::fill()).max_lines(TITLE_LINES));
    }
    if let Some(subtitle) = &titles.subtitle {
        column = column.child(line(t, subtitle.text.clone(), font::BODY, t.text2).width(Size::fill()).max_lines(TITLE_LINES));
    }
    if let Some(bar) = &titles.actionbar {
        column = column.child(line(t, bar.text.clone(), font::CALLOUT, t.text2).width(Size::fill()).max_lines(TITLE_LINES));
    }
    column.into_element()
}

fn map_block(t: &Theme, handle: ImageHandle, side: f32) -> Element {
    let picture = image(handle).sampling_mode(SamplingMode::Nearest).aspect_ratio(AspectRatio::None).width(Size::px(side)).height(Size::px(side));
    rect()
        .spacing(space::XS)
        .child(rect().corner_radius(t.shape.small).background(t.well).overflow(Overflow::Clip).a11y_role(AccessibilityRole::Image).a11y_alt(tr("Karte in der Hand")).child(picture))
        .child(caption(t, tr("Karte in der Hand")))
        .into_element()
}

fn menu_block(t: &Theme, store: Store, key: &str, menu: &Menu, live: bool, inventory: State<bool>, cell: f32) -> Element {
    let carried = menu.carried.as_ref();
    let k = key.to_owned();
    let id = menu.id;
    let close = Button::new("screen.close", tr("Menü schließen"))
        .disabled(if !live { Some(tr("Das Konto ist nicht verbunden.")) } else { carried.filter(|_| menu.readable).map(|_| tr("Lege zuerst ab, was du hältst.")) })
        .on_press(move |_| store.dispatch(AppEvent::CloseMenu { key: k.clone(), menu: id }));
    let title = if menu.title.text.is_empty() { tr("Menü") } else { menu.title.text.clone() };
    let mut head = rect().width(Size::fill()).horizontal().cross_align(Alignment::Center).spacing(space::S).child(strong(t, title, font::BODY, t.text1).max_lines(1).text_overflow(TextOverflow::Ellipsis));
    if let Some(c) = carried {
        head = head.child(ItemChip { slot: c.clone(), size: CHIP }.into_element());
    }
    head = head.child(spacer()).content(Content::flex()).child(close);
    let mut column = rect().key("menu").spacing(space::S).width(Size::px(grid_width(usize::from(menu.columns.max(1)).max(9), cell))).child(head);
    if !menu.readable {
        return column.child(para(t, tr("Dieses Menü kann Manycraft nicht lesen. Schließen geht trotzdem."), font::BODY, t.text2)).into_element();
    }
    let top = usize::from(menu.top).min(menu.slots.len());
    let columns = usize::from(menu.columns.max(1));
    column = column.child(cells(key, menu, 0..top, columns, live, cell));
    if *inventory.read() && menu.slots.len() >= top + PLAYER_SLOTS {
        column = column
            .child(caption(t, tr("Inventar")))
            .child(cells(key, menu, top..top + HOTBAR, 9, live, cell))
            .child(cells(key, menu, top + HOTBAR..top + PLAYER_SLOTS, 9, live, cell));
    }
    Follow { carried: menu.carried.clone(), child: column.into_element() }.into_element()
}

/// The icon of an item, drawn off the UI thread and kept; none while it is not ready or the game's art cannot be read.
fn use_icon(icon_key: Option<IconKey>) -> Option<ImageHandle> {
    let art = use_state(|| icon_key.as_ref().and_then(|k| cached_icon(k).map(|p| (k.clone(), p))));
    use_side_effect_with_deps(&icon_key, move |key| {
        let Some(key) = key.clone() else { return };
        if let Some(picture) = cached_icon(&key) {
            art.settle(Some((key, picture)));
            return;
        }
        spawn(async move {
            if let Some(picture) = paint(key.clone()).await {
                remember_icon(key.clone(), picture.clone());
                art.settle(Some((key, picture)));
            }
        });
    });
    let shown = art.read().as_ref().filter(|(k, _)| Some(k) == icon_key.as_ref()).and_then(|(_, p)| p.clone());
    shown
}

/// A stack as its item icon with its count, its name and lore in a tooltip; its name stands in until the icon is drawn.
#[derive(PartialEq)]
struct ItemChip {
    slot: Slot,
    size: f32,
}

impl Component for ItemChip {
    fn render(&self) -> impl IntoElement {
        let t = use_theme();
        let slot = &self.slot;
        let label = slot_label(slot);
        let shown = use_icon(Some((slot.item.clone(), slot.dye, slot.glint, slot.head.clone())));
        let mut chip = rect().a11y_role(AccessibilityRole::Image).a11y_alt(trf("Hält: %@", &[&label])).padding(space::XXS).corner_radius(t.shape.small).background(t.control).center();
        chip = match shown {
            Some(picture) => chip.width(Size::px(self.size + space::XXS * 2.)).height(Size::px(self.size + space::XXS * 2.)).child(image(picture).width(Size::px(self.size)).height(Size::px(self.size)).aspect_ratio(AspectRatio::None)),
            None => chip.child(line(&t, label.clone(), font::CAPTION, t.text1).max_lines(1).text_overflow(TextOverflow::Ellipsis)),
        };
        if slot.count > 1 {
            chip = chip.child(
                rect()
                    .position(Position::new_absolute().right(0.).bottom(0.))
                    .padding((0., space::XXS + 1.))
                    .corner_radius(t.shape.small / 2.)
                    .background(t.surface)
                    .layer(Layer::Relative(2))
                    .child(figure(&t, slot.count.to_string(), font::CAPTION2, t.text1).font_weight(FontWeight::SEMI_BOLD)),
            );
        }
        WithTip::new(Some(label), chip).styled(tip_lines(slot)).into_element()
    }
}

/// Shows the stack held on the cursor beside the pointer while it is over `child`, the grid of slots.
#[derive(PartialEq)]
struct Follow {
    carried: Option<Slot>,
    child: Element,
}

impl Component for Follow {
    fn render(&self) -> impl IntoElement {
        let mut at = use_state(|| None::<(f32, f32)>);
        let tracking = self.carried.is_some();
        let mut root = rect()
            .on_pointer_move(move |e: Event<PointerEventData>| {
                if tracking {
                    let p = e.element_location();
                    at.set_if_modified(Some((p.x as f32, p.y as f32)));
                }
            })
            .on_pointer_leave(move |_| at.set_if_modified(None))
            .child(self.child.clone());
        if let (Some(slot), Some((x, y))) = (&self.carried, if tracking { *at.read() } else { None }) {
            root = root.child(rect().position(Position::new_absolute().left(x + CARRY_OFFSET).top(y + CARRY_OFFSET)).layer(Layer::Relative(level::FLOAT)).interactive(false).child(ItemChip { slot: slot.clone(), size: ICON }.into_element()));
        }
        root
    }
}

fn cells(key: &str, menu: &Menu, range: std::ops::Range<usize>, columns: usize, live: bool, width: f32) -> Element {
    let indices: Vec<usize> = range.collect();
    let rows = indices.chunks(columns).map(|row| {
        rect()
            .horizontal()
            .spacing(space::XS)
            .children(row.iter().map(|i| Cell { key: key.to_owned(), menu: menu.id, index: *i, slot: menu.slots.get(*i).cloned().flatten(), live, width }.into_element()))
            .into_element()
    });
    rect().spacing(space::XS).children(rows).into_element()
}

fn slot_label(slot: &Slot) -> String {
    if slot.count > 1 { format!("{} ×{}", slot.name.text, slot.count) } else { slot.name.text.clone() }
}

#[derive(PartialEq)]
struct Cell {
    key: String,
    menu: i32,
    index: usize,
    slot: Option<Slot>,
    live: bool,
    width: f32,
}

impl Component for Cell {
    fn render(&self) -> impl IntoElement {
        let t = use_theme();
        let store = use_store();
        let a11y = use_a11y();
        let focus = use_focus(a11y);
        let mut hovered = use_state(|| false);
        let mut pressed = use_state(|| false);
        let label = self.slot.as_ref().map_or_else(|| tr("Leerer Platz"), slot_label);
        let icon_key: Option<IconKey> = self.slot.as_ref().map(|s| (s.item.clone(), s.dye, s.glint, s.head.clone()));
        let shown = use_icon(icon_key.clone());
        let spot = use_spot(&format!("screen.slot.{}", self.index), "slot", &label, self.live);
        let live = self.live;
        let (key, menu) = (self.key.clone(), self.menu);
        let Ok(index) = i16::try_from(self.index) else {
            return rect().into_element();
        };
        let click = move |click: Click| store.dispatch(AppEvent::ClickSlot { key: key.clone(), menu, slot: index, click });
        let right = click.clone();
        let fill = if self.slot.is_some() { t.control } else { t.well };
        let wash = if !live {
            Color::TRANSPARENT
        } else if *pressed.read() {
            t.press
        } else if *hovered.read() {
            t.hover
        } else {
            Color::TRANSPARENT
        };
        let mut cell = rect()
            .a11y_id(a11y)
            .a11y_focusable(live)
            .a11y_role(AccessibilityRole::Button)
            .a11y_alt(label.clone())
            .width(Size::px(self.width))
            .height(Size::px(CELL_H))
            .corner_radius(t.shape.small)
            .background(fill)
            .on_sized(spot)
            .cursor(if live { CursorIcon::Pointer } else { CursorIcon::Default })
            .on_pointer_enter(move |_| hovered.set(true))
            .opacity(if live { 1. } else { WAITING })
            .on_pointer_leave(move |_| {
                hovered.set_if_modified(false);
                pressed.set_if_modified(false);
            })
            .on_mouse_down(move |e: Event<MouseEventData>| {
                if live && e.button == Some(MouseButton::Left) {
                    pressed.set(true);
                }
            })
            .on_mouse_up(move |_| pressed.set_if_modified(false))
            .on_all_press(move |e: Event<PressEventData>| {
                if !live {
                    return;
                }
                let modifiers = match &*e {
                    PressEventData::Mouse(m) if m.button != Some(MouseButton::Left) => return,
                    PressEventData::Keyboard(k) if matches!(k.key, Key::Named(NamedKey::Enter)) => k.modifiers,
                    PressEventData::Keyboard(_) => Modifiers::empty(),
                    _ => held() & Modifiers::SHIFT,
                };
                e.stop_propagation();
                a11y.request_focus();
                click(keyed(modifiers));
            })
            .on_secondary_down(move |e: Event<PressEventData>| {
                if live {
                    e.stop_propagation();
                    right(Click::Right);
                }
            });
        if let Some(border) = ring(&t, focus()) {
            cell = cell.border(border);
        }
        let mut inner = rect().width(Size::fill()).height(Size::fill()).padding(space::XS).spacing(space::XXS).corner_radius(t.shape.small).background(wash);
        if let (Some(slot), Some(picture)) = (&self.slot, &shown) {
            let face = image(picture.clone()).width(Size::px(ICON)).height(Size::px(ICON)).aspect_ratio(AspectRatio::None);
            inner = inner.center().child(face);
            if slot.count > 1 {
                let badge = rect()
                    .position(Position::new_absolute().right(space::XXS).bottom(space::XXS))
                    .padding((0., space::XXS + 1.))
                    .corner_radius(t.shape.small / 2.)
                    .background(t.surface)
                    .layer(Layer::Relative(2))
                    .child(figure(&t, slot.count.to_string(), font::CAPTION2, t.text1).font_weight(FontWeight::SEMI_BOLD));
                cell = cell.child(badge);
            }
        } else if let Some(slot) = &self.slot {
            let mut top = rect().width(Size::fill()).horizontal().cross_align(Alignment::Center).spacing(space::XS);
            if let Some(rgb) = slot.rgb {
                let [_, r, g, b] = rgb.to_be_bytes();
                top = top.child(rect().width(Size::px(frame::DOT)).height(Size::px(frame::DOT)).corner_radius(t.shape.small / 2.).background(Color::from_rgb(r, g, b)));
            }
            if slot.glint {
                top = top.child(icon(&t, Icon::Sparkles, iconsize::XS, t.accent_text));
            }
            top = top.child(spacer()).content(Content::flex());
            if slot.count > 1 {
                top = top.child(figure(&t, slot.count.to_string(), font::CAPTION, t.text1).font_weight(FontWeight::SEMI_BOLD));
            }
            inner = inner.child(top).child(line(&t, slot.name.text.clone(), font::CAPTION2, t.text1).width(Size::fill()).max_lines(NAME_LINES).text_overflow(TextOverflow::Ellipsis));
        }
        let cell = cell.child(inner);
        let tip = self.slot.as_ref().map(|s| std::iter::once(slot_label(s)).chain(s.lore.iter().map(|l| l.text.clone())).collect::<Vec<_>>().join("\n"));
        let lines = self.slot.as_ref().map(tip_lines).unwrap_or_default();
        WithTip::new(tip, cell).styled(lines).into_element()
    }
}

/// The lines of a slot's tooltip: its name in the colours the server gave it, with the count after it, then its lore.
fn tip_lines(slot: &Slot) -> Vec<Vec<Run>> {
    let mut name = chat_text::styled(&slot.name.runs, &slot.name.text);
    if slot.count > 1 {
        name.push(Run { text: format!(" ×{}", slot.count), color: Some(COUNT_INK), ..Run::default() });
    }
    std::iter::once(name).chain(slot.lore.iter().map(|l| chat_text::styled(&l.runs, &l.text))).collect()
}

/// What a key press on a focused slot does: Shift moves the stack, Ctrl, Alt or Cmd takes or puts half, plain is a left click.
fn keyed(modifiers: Modifiers) -> Click {
    if modifiers.contains(Modifiers::SHIFT) {
        Click::Shift
    } else if modifiers.intersects(Modifiers::CONTROL | Modifiers::ALT | Modifiers::META) {
        Click::Right
    } else {
        Click::Left
    }
}

#[cfg(test)]
mod tests {
    use freya::prelude::Modifiers;

    use super::{BODY_MAX, BODY_MIN, CARD_CHROME, COUNT_INK, PICTURE_MIN, body_height, keyed, picture_width, tip_lines};
    use crate::view::theme::{frame, space};
    use crate::core::chat_text::Run;
    use crate::core::ipc::{Click, Slot, Words};

    fn run(text: &str, color: Option<u32>) -> Run {
        Run { text: text.into(), color, ..Run::default() }
    }

    fn slot(name: Words, count: u32, lore: Vec<Words>) -> Slot {
        Slot { item: "diamond_sword".into(), name, count, lore, glint: false, rgb: None, named: true, dye: None, head: None }
    }

    #[test]
    fn a_tooltip_shows_the_coloured_name_the_count_and_every_lore_line() {
        let name = Words { text: "Blade".into(), runs: vec![run("Bl", Some(0xFF5555)), run("ade", Some(0x55FFFF))] };
        let lore = vec![Words { text: "Sharp".into(), runs: vec![run("Sharp", Some(0xAA00AA))] }, Words { text: "§7Old".into(), runs: Vec::new() }];
        let lines = tip_lines(&slot(name, 3, lore));
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], vec![run("Bl", Some(0xFF5555)), run("ade", Some(0x55FFFF)), run(" ×3", Some(COUNT_INK))]);
        assert_eq!(lines[1], vec![run("Sharp", Some(0xAA00AA))]);
        assert_eq!(lines[2][0].text, "Old");
        assert_eq!(lines[2][0].color, Some(0xAAAAAA));
    }

    #[test]
    fn a_single_item_shows_no_count_and_a_plain_name_has_no_colour() {
        let lines = tip_lines(&slot(Words { text: "Stone".into(), runs: Vec::new() }, 1, Vec::new()));
        assert_eq!(lines, vec![vec![run("Stone", None)]]);
    }

    #[test]
    fn keys_on_a_slot_map_to_the_three_clicks() {
        assert_eq!(keyed(Modifiers::empty()), Click::Left);
        assert_eq!(keyed(Modifiers::SHIFT), Click::Shift);
        assert_eq!(keyed(Modifiers::CONTROL), Click::Right);
        assert_eq!(keyed(Modifiers::META), Click::Right);
        assert_eq!(keyed(Modifiers::SHIFT | Modifiers::CONTROL), Click::Shift);
    }

    #[test]
    fn the_card_fits_under_the_titlebar_in_every_window_from_640_by_420() {
        for h in [420., 480., 700., 900., 1300.] {
            let card = body_height(h) + CARD_CHROME;
            assert!(frame::SHEET_TOP + card + space::L <= h || body_height(h) == BODY_MIN, "{h}");
            assert!(body_height(h) <= BODY_MAX);
        }
        assert_eq!(body_height(420.), 420. - frame::SHEET_TOP - space::L - CARD_CHROME);
    }

    #[test]
    fn the_big_picture_shrinks_with_the_window_and_stays_inside_its_column() {
        let (small, medium, large) = (picture_width(512., body_height(420.)), picture_width(544., body_height(700.)), picture_width(720., body_height(900.)));
        assert!(small < medium && medium <= 544. && large <= 720.);
        assert!(small >= PICTURE_MIN && small < 512.);
        assert_eq!(picture_width(150., 700.), 150.);
        assert_eq!(picture_width(-5., 700.), 0.);
    }
}
