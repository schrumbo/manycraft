//! The chat of one connection-only account in its dialog: its own lines only, clickable where the server made them so, and a
//! field that sends to this account alone.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use freya::prelude::*;
use freya::engine::prelude::{RectHeightStyle, RectWidthStyle};
use freya_core::elements::paragraph::ParagraphHolderInner;

use crate::app::event::Event as AppEvent;
use crate::core::chat_text::{self, Action, Run};
use crate::core::i18n::{tr, trf};
use crate::view::chat::refusal_text;
use crate::view::icons::Icon;
use crate::view::kit::button::Button;
use crate::view::kit::field::Field;
use crate::view::kit::text::{caption, line};
use crate::view::kit::tooltip::Tip;
use crate::view::kit::{Bounds, open_external, ring, toast, use_arrows, use_theme};
use crate::view::native;
use crate::view::store::{Store, use_store};
use crate::view::theme::{Theme, color, font, frame, space};
use crate::core::themes::Rgba;

const KEPT: usize = 80;

/// The local clock time of the Unix second `at`.
pub(super) fn time_of(at: i64) -> String {
    crate::core::i18n::clock(chrono::DateTime::from_timestamp(at, 0).unwrap_or_default().with_timezone(&chrono::Local).time())
}
const TIME_W: f32 = 40.;
const SHOWN_CHARS: usize = 600;
const HOST_MAX: usize = 48;
const REPEAT: Duration = Duration::from_secs(1);
const DRAFTS_KEPT: usize = 200;
const LINE_STEP: i32 = 40;

thread_local! {
    static DRAFTS: RefCell<HashMap<String, (u64, String)>> = RefCell::new(HashMap::new());
    static TICK: Cell<u64> = const { Cell::new(0) };
}

fn kept_draft(key: &str) -> String {
    DRAFTS.with(|d| d.borrow().get(key).map(|(_, text)| text.clone()).unwrap_or_default())
}

fn keep_draft(key: &str, text: &str) {
    DRAFTS.with(|d| {
        let mut d = d.borrow_mut();
        if text.is_empty() {
            d.remove(key);
            return;
        }
        if d.len() >= DRAFTS_KEPT
            && !d.contains_key(key)
            && let Some(oldest) = d.iter().min_by_key(|(_, (at, _))| *at).map(|(k, _)| k.clone())
        {
            d.remove(&oldest);
        }
        let at = TICK.with(|t| t.replace(t.get() + 1));
        d.insert(key.to_owned(), (at, text.to_owned()));
    });
}

/// Whether a press on run `run` of line `id` at `now` repeats the one `last` recorded less than a second ago; records the press when it does not.
fn repeated(last: &mut Option<(u64, usize, Instant)>, id: u64, run: usize, now: Instant) -> bool {
    if last.is_some_and(|(i, r, at)| i == id && r == run && now.saturating_duration_since(at) < REPEAT) {
        return true;
    }
    *last = Some((id, run, now));
    false
}

/// The stop after (or before) `current` among `count` stops, wrapping around; the first (or last) when nothing is current.
fn step(count: usize, current: Option<usize>, forward: bool) -> Option<usize> {
    match (count, current, forward) {
        (0, ..) => None,
        (_, None, true) => Some(0),
        (n, None, false) => Some(n - 1),
        (n, Some(i), true) => Some((i + 1) % n),
        (n, Some(i), false) => Some((i + n - 1) % n),
    }
}

/// The scroll position (negative, as the controller keeps it) that brings the rows `top..bottom` into a view `view` high
/// from where it is `shown`, or `None` when they are in sight.
fn reveal(shown: f32, view: f32, top: f32, bottom: f32) -> Option<i32> {
    if top < shown {
        Some(-(top as i32))
    } else if view > 0. && bottom > shown + view {
        Some(-((bottom - view).ceil() as i32))
    } else {
        None
    }
}

/// The chat column of connection-only account `key`.
#[derive(PartialEq)]
pub struct Talk {
    pub key: String,
    pub live: bool,
    pub focus: bool,
    pub ask: State<Option<String>>,
}

impl Component for Talk {
    fn render(&self) -> impl IntoElement {
        let t = use_theme();
        let store = use_store();
        let draft = use_state(|| kept_draft(&self.key));
        let mut ask = self.ask;
        let a11y = use_a11y();
        let list_a11y = use_a11y();
        let list_focus = use_focus(list_a11y);
        use_arrows(list_a11y);
        let mut cursor = use_state(|| None::<(u64, usize)>);
        let mut view_h = use_state(|| 0f32);
        let heights = use_hook(|| Rc::new(RefCell::new(HashMap::<u64, f32>::new())));
        let last = use_hook(|| Rc::new(Cell::new(None::<(u64, usize, Instant)>)));
        let mut scroll = use_scroll_controller(|| ScrollConfig { default_vertical_position: ScrollPosition::End, ..Default::default() });
        let _ = store.chat.read();
        let m = store.model.read();
        let refused = m.session.click.as_ref().filter(|c| c.key == self.key).and_then(|c| c.refused);
        let lines: Vec<(u64, i64, Vec<Run>, String)> = m
            .chat
            .iter()
            .enumerate()
            .filter(|(_, l)| l.reached(&self.key))
            .map(|(i, l)| (m.chat_base() + i as u64, l.at, runs_of(l), l.text.clone()))
            .collect();
        drop(m);
        let skip = lines.len().saturating_sub(KEPT);
        let newest = lines.last().map(|l| l.0);
        use_side_effect_with_deps(&newest, move |_| scroll.scroll_to(ScrollPosition::End, Direction::Vertical));
        let key = self.key.clone();
        let act = EventHandler::new({
            let key = key.clone();
            let mut draft = draft;
            let last = last.clone();
            move |(id, run, action): (u64, usize, Action)| match action {
                Action::RunCommand(command) => {
                    let mut seen = last.get();
                    let again = repeated(&mut seen, id, run, Instant::now());
                    last.set(seen);
                    if !again {
                        store.dispatch(AppEvent::RunCommand { key: key.clone(), command });
                    }
                }
                Action::SuggestCommand(text) => {
                    draft.set(text);
                    a11y.request_focus();
                }
                Action::OpenUrl(url) => ask.set(Some(url)),
                Action::Copy(text) => {
                    let said = if native::copy_text(text) { tr("Kopiert.") } else { tr("Der Text wurde nicht kopiert.") };
                    toast::show(store.ui, said, None);
                }
            }
        });
        let shown: Vec<(u64, i64, Vec<Run>, String)> = lines.into_iter().skip(skip).collect();
        let mut stops: Vec<(u64, usize, Action)> = Vec::new();
        for (id, _, runs, _) in &shown {
            for (i, _) in pieces(runs).1 {
                if let Some(action) = runs.get(i).and_then(|r| r.act.clone()) {
                    stops.push((id.to_owned(), i, action));
                }
            }
        }
        let at_stop = cursor.read().and_then(|c| stops.iter().position(|(id, i, _)| (*id, *i) == c));
        let keyboard = list_focus() == Focus::Keyboard;
        let order: Vec<u64> = shown.iter().map(|l| l.0).collect();
        let mut list = rect().width(Size::fill()).padding((space::XS, 0.));
        for (id, at, runs, text) in shown {
            let lit = (keyboard && at_stop.is_some_and(|s| stops[s].0 == id)).then(|| at_stop.map(|s| stops[s].1)).flatten();
            let sized = heights.clone();
            list = list.child(rect().key(id).width(Size::fill()).on_sized(move |e: Event<SizedEventData>| {
                sized.borrow_mut().insert(id, e.area.height());
            }).child(Row { id, at, runs, text, act: act.clone(), lit }));
        }
        if skip == 0 && newest.is_none() {
            list = list.child(rect().width(Size::fill()).padding(space::M).child(line(&t, tr("Noch nichts gehört. Was der Server diesem Konto schreibt, steht hier."), font::CALLOUT, t.text2).width(Size::fill())));
        }
        let scrolled = ScrollView::new_controlled(scroll)
            .scroll_with_arrows(false)
            .width(Size::fill())
            .height(Size::flex(1.))
            .on_sized(move |e: Event<SizedEventData>| view_h.set_if_modified(e.area.height()))
            .child(list);
        let stops = Rc::new(stops);
        let keyed = {
            let (stops, heights, act) = (Rc::clone(&stops), Rc::clone(&heights), act.clone());
            move |e: Event<KeyboardEventData>| {
                let mut scroll = scroll;
                let current = cursor.peek().and_then(|c| stops.iter().position(|(id, i, _)| (*id, *i) == c));
                match &e.key {
                    Key::Named(named @ (NamedKey::ArrowRight | NamedKey::ArrowLeft)) => {
                        if let Some(next) = step(stops.len(), current, *named == NamedKey::ArrowRight) {
                            let (id, run, _) = &stops[next];
                            cursor.set(Some((*id, *run)));
                            let sizes = heights.borrow();
                            let before: f32 = space::XS + order.iter().take_while(|o| *o != id).map(|o| sizes.get(o).copied().unwrap_or(0.)).sum::<f32>();
                            let own = sizes.get(id).copied().unwrap_or(0.);
                            if let Some(to) = reveal(-scroll.peek_position().y, *view_h.peek(), before, before + own) {
                                scroll.scroll_to_y(to);
                            }
                        }
                    }
                    Key::Named(named @ (NamedKey::ArrowUp | NamedKey::ArrowDown)) => {
                        let y = scroll.peek_position().y as i32;
                        scroll.scroll_to_y(if *named == NamedKey::ArrowUp { y + LINE_STEP } else { y - LINE_STEP });
                    }
                    Key::Named(NamedKey::Enter) => {
                        let Some((id, run, action)) = current.map(|s| &stops[s]) else { return };
                        act.call((*id, *run, action.clone()));
                    }
                    _ => return,
                }
                e.stop_propagation();
            }
        };
        let mut region = rect().a11y_id(list_a11y).a11y_focusable(true).a11y_role(AccessibilityRole::List).a11y_alt(tr("Chat")).width(Size::fill()).height(Size::flex(1.)).corner_radius(t.shape.small).on_key_down(keyed).child(scrolled);
        if let Some(border) = ring(&t, list_focus()) {
            region = region.border(border);
        }
        let mut column = rect().width(Size::fill()).height(Size::fill()).spacing(space::S).content(Content::flex()).child(region);
        if let Some(url) = ask.read().clone() {
            let open = url.clone();
            let row = rect()
                .key("ask")
                .width(Size::fill())
                .horizontal()
                .cross_align(Alignment::Center)
                .spacing(space::S)
                .padding((space::XS, space::S))
                .corner_radius(t.shape.control)
                .background(t.well)
                .content(Content::flex())
                .child(rect().width(Size::flex(1.)).child(line(&t, trf("Link öffnen: %@", &[&host(&url)]), font::CALLOUT, t.text1).max_lines(1).text_overflow(TextOverflow::Ellipsis)))
                .child(Button::new("screen.link.cancel", tr("Abbrechen")).plain().on_press(move |_| ask.set(None)))
                .child(Button::new("screen.link.open", tr("Öffnen")).primary().on_press(move |_| {
                    open_external("chat link", open.clone());
                    ask.set(None);
                }));
            column = column.child(row);
        }
        if let Some(why) = refused {
            column = column.child(rect().key("refused").width(Size::fill()).padding((space::XS, space::S)).child(line(&t, trf("Nicht gesendet: %@", &[&refusal_text(why)]), font::CALLOUT, t.text2).width(Size::fill())));
        }
        use_side_effect_with_deps(&self.key, move |key| keep_draft(key, &draft.read()));
        column.child(Composer { key, draft, live: self.live, focus: self.focus, a11y }).into_element()
    }
}

fn runs_of(l: &crate::app::model::ChatLine) -> Vec<Run> {
    if chat_text::needs_runs(&l.runs, &l.text) {
        return match &l.from {
            Some(from) if l.runs.is_empty() => [vec![Run { text: format!("{from}: "), ..Run::default() }], chat_text::styled(&[], &l.text)].concat(),
            _ => chat_text::styled(&l.runs, &l.text),
        };
    }
    let text = l.from.as_ref().map_or_else(|| l.text.clone(), |f| format!("{f}: {}", l.text));
    vec![Run { text, ..Run::default() }]
}

fn host(url: &str) -> String {
    let bare = url.trim_start_matches("https://").trim_start_matches("http://");
    let authority = bare.split(['/', '\\', '?', '#']).next().unwrap_or(bare);
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let n = host.chars().count();
    if n > HOST_MAX { format!("…{}", host.chars().skip(n - HOST_MAX).collect::<String>()) } else { host.to_owned() }
}

fn send(store: Store, key: &str, mut draft: State<String>) {
    let text = draft.peek().trim().to_owned();
    if text.is_empty() {
        return;
    }
    store.dispatch(AppEvent::SendChat { key: key.to_owned(), text });
    draft.set(String::new());
}

#[derive(PartialEq)]
struct Composer {
    key: String,
    draft: State<String>,
    live: bool,
    focus: bool,
    a11y: AccessibilityId,
}

impl Component for Composer {
    fn render(&self) -> impl IntoElement {
        let (store, draft, key) = (use_store(), self.draft, &self.key);
        let offline = (!self.live).then(|| tr("Das Konto ist nicht verbunden."));
        let (typed, pressed) = (key.clone(), key.clone());
        let empty = draft.read().trim().is_empty();
        let mut field = Field::new("screen.chat", draft).placeholder(tr("Nachricht oder /Befehl")).a11y(self.a11y).disabled(offline.clone()).on_submit(move |_: String| send(store, &typed, draft));
        if self.focus && self.live {
            field = field.auto_focus();
        }
        let button = Button::icon("screen.send", Icon::Send, tr("Senden")).disabled(offline.or_else(|| empty.then(|| tr("Schreib zuerst etwas.")))).on_press(move |_| send(store, &pressed, draft));
        rect().key("chat").width(Size::fill()).horizontal().cross_align(Alignment::Center).spacing(space::S).child(rect().width(Size::flex(1.)).child(field)).child(button).content(Content::flex()).into_element()
    }
}

#[derive(PartialEq)]
struct Row {
    id: u64,
    at: i64,
    runs: Vec<Run>,
    text: String,
    act: EventHandler<(u64, usize, Action)>,
    lit: Option<usize>,
}

type Reach = (usize, std::ops::Range<usize>);

/// The text each run shows, with the index of its run, and the utf-16 range of each run that does something in the
/// text laid out from them, as the layout counts. Runs with nothing to show have neither.
fn pieces(runs: &[Run]) -> (Vec<(usize, String)>, Vec<Reach>) {
    let mut left = SHOWN_CHARS;
    let mut at = 0;
    let mut texts = Vec::new();
    let mut ranges = Vec::new();
    for (i, run) in runs.iter().enumerate() {
        let piece = chat_text::printable(&run.text);
        if piece.is_empty() {
            continue;
        }
        let n = piece.chars().count();
        let cut = n > left;
        let mut text: String = if cut { piece.chars().take(left).collect() } else { piece.into_owned() };
        if cut {
            text.push('…');
        }
        left = left.saturating_sub(n);
        let len = text.encode_utf16().count();
        if run.act.is_some() || !run.tip.is_empty() {
            ranges.push((i, at..at + len));
        }
        at += len;
        texts.push((i, text));
        if cut {
            break;
        }
    }
    (texts, ranges)
}

fn run_at(holder: &ParagraphHolder, ranges: &[(usize, std::ops::Range<usize>)], at: CursorPoint) -> Option<(usize, Bounds)> {
    let at = holder.visible_location(at);
    let inner = holder.0.borrow();
    let ParagraphHolderInner { paragraph, scale_factor, .. } = inner.as_ref()?;
    let (x, y) = ((at.x * scale_factor) as f32, (at.y * scale_factor) as f32);
    ranges.iter().find_map(|(i, range)| {
        paragraph
            .get_rects_for_range(range.clone(), RectHeightStyle::Tight, RectWidthStyle::Tight)
            .iter()
            .find(|b| b.rect.left <= x && x <= b.rect.right && b.rect.top <= y && y <= b.rect.bottom)
            .map(|b| {
                let s = *scale_factor as f32;
                (*i, Bounds { x: b.rect.left / s, y: b.rect.top / s, w: (b.rect.right - b.rect.left) / s, h: (b.rect.bottom - b.rect.top) / s })
            })
    })
}

impl Component for Row {
    fn render(&self) -> impl IntoElement {
        let t = use_theme();
        let ui = use_store().ui;
        let holder = use_hook(ParagraphHolder::default);
        let mut over = use_state(|| None::<usize>);
        let mut pressed = use_state(|| None::<usize>);
        let shown = use_hook(|| Rc::new(Cell::new(false)));
        let gone = shown.clone();
        use_drop(move || {
            if gone.get() {
                let mut ui = ui;
                ui.tip.set(None);
            }
        });
        let (move_shown, leave_shown) = (shown.clone(), shown);
        let (pieces, ranges) = pieces(&self.runs);
        let mut body = paragraph().width(Size::fill()).font_size(font::CALLOUT).color(t.text1).line_height(frame::PARA_LINE).holder(holder.clone());
        body = body.spans_iter(spans(&t, &self.runs, pieces).into_iter());
        if let Some((_, range)) = self.lit.and_then(|i| ranges.iter().find(|(r, _)| *r == i)) {
            body = body.highlights(vec![(range.start, range.end)]).highlight_color(t.focus.with_a(140));
        }
        let summary = chat_text::plain(&self.runs);
        let mut row = rect()
            .a11y_role(AccessibilityRole::ListItem)
            .a11y_alt(summary)
            .width(Size::fill())
            .padding((space::XXS, space::S))
            .horizontal()
            .spacing(space::S)
            .content(Content::flex())
            .child(rect().width(Size::px(TIME_W)).child(caption(&t, time_of(self.at)).font_tabular()));
        if ranges.is_empty() {
            return row.child(rect().width(Size::flex(1.)).child(body)).into_element();
        }
        let (moved, grabbed, released, find_move, find_down, find_up) = (ranges.clone(), ranges.clone(), ranges, holder.clone(), holder.clone(), holder);
        let runs = self.runs.clone();
        let (tip_runs, press_runs) = (self.runs.clone(), self.runs.clone());
        let act = self.act.clone();
        let own = self.id;
        let live = body
            .cursor(if over.read().is_some_and(|i| runs.get(i).is_some_and(|r| r.act.is_some())) { CursorIcon::Pointer } else { CursorIcon::Default })
            .on_pointer_move(move |e: Event<PointerEventData>| {
                let found = run_at(&find_move, &moved, e.element_location());
                over.set_if_modified(found.as_ref().map(|(i, _)| *i));
                let mut ui = ui;
                match found.and_then(|(i, b)| tip_runs.get(i).filter(|r| !r.tip.is_empty()).map(|r| (r, b))) {
                    Some((run, b)) => {
                        let (global, local) = (e.global_location(), e.element_location());
                        let (ox, oy) = ((global.x - local.x) as f32, (global.y - local.y) as f32);
                        let lines: Vec<Vec<Run>> = split_lines(&run.tip);
                        let text = lines.iter().map(|l| chat_text::plain(l)).collect::<Vec<_>>().join("\n");
                        ui.tip.set_if_modified(Some(Tip { text, lines, anchor: Bounds { x: ox + b.x, y: oy + b.y, w: b.w, h: b.h }, above: true }));
                        move_shown.set(true);
                    }
                    None => {
                        if move_shown.get() {
                            move_shown.set(false);
                            ui.tip.set_if_modified(None);
                        }
                    }
                }
            })
            .on_pointer_leave(move |_| {
                over.set_if_modified(None);
                pressed.set_if_modified(None);
                if leave_shown.get() {
                    leave_shown.set(false);
                    let mut ui = ui;
                    ui.tip.set_if_modified(None);
                }
            })
            .on_pointer_down(move |e: Event<PointerEventData>| {
                if e.data().is_primary() {
                    pressed.set_if_modified(run_at(&find_down, &grabbed, e.element_location()).map(|(i, _)| i));
                }
            })
            .on_pointer_press(move |e: Event<PointerEventData>| {
                if !e.data().is_primary() {
                    return;
                }
                let began = *pressed.peek();
                pressed.set_if_modified(None);
                if let Some((i, _)) = run_at(&find_up, &released, e.element_location())
                    && began == Some(i)
                    && let Some(action) = press_runs.get(i).and_then(|r| r.act.as_ref())
                {
                    e.stop_propagation();
                    act.call((own, i, action.clone()));
                }
            });
        row = row.child(rect().width(Size::flex(1.)).child(live));
        row.into_element()
    }
}

fn split_lines(runs: &[Run]) -> Vec<Vec<Run>> {
    let mut lines: Vec<Vec<Run>> = vec![Vec::new()];
    for run in runs {
        let mut parts = run.text.split('\n');
        if let Some(first) = parts.next() {
            lines.last_mut().expect("one line").push(Run { text: first.to_owned(), ..run.clone() });
        }
        for part in parts {
            lines.push(vec![Run { text: part.to_owned(), ..run.clone() }]);
        }
    }
    lines
}

fn spans(t: &Theme, runs: &[Run], pieces: Vec<(usize, String)>) -> Vec<Span<'static>> {
    let back = Rgba { r: t.surface.r(), g: t.surface.g(), b: t.surface.b(), a: 255 };
    let mut out = Vec::new();
    for (i, text) in pieces {
        let Some(run) = runs.get(i) else { continue };
        let ink = run.color.map_or(t.text1, |c| color(Rgba::rgb(c).readable_on(back, 4.5)));
        let mut span = Span::new(text).color(ink);
        if run.bold {
            span = span.font_weight(FontWeight::BOLD);
        }
        if run.italic {
            span = span.font_slant(FontSlant::Italic);
        }
        match (run.strike, run.underline || run.act.is_some()) {
            (true, true) => span = span.text_decoration(TextDecoration::UnderlineLineThrough),
            (true, false) => span = span.text_decoration(TextDecoration::LineThrough),
            (false, true) => span = span.text_decoration(TextDecoration::Underline),
            (false, false) => {}
        }
        out.push(span);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str, act: Option<Action>) -> Run {
        Run { text: text.into(), act, ..Run::default() }
    }

    fn laid(runs: &[Run]) -> (String, Vec<(usize, std::ops::Range<usize>)>) {
        let (pieces, ranges) = pieces(runs);
        (pieces.into_iter().map(|(_, text)| text).collect(), ranges)
    }

    #[test]
    fn only_runs_that_do_something_are_hit_and_their_ranges_count_utf16() {
        let runs = vec![run("ab", None), run("😀x", Some(Action::Copy("c".into()))), run("z", None)];
        assert_eq!(laid(&runs).1, vec![(1, 2..5)]);
    }

    #[test]
    fn ranges_follow_the_text_that_is_drawn_not_the_text_that_came() {
        let go = |s: &str| run(s, Some(Action::RunCommand(format!("/{s}"))));
        let runs = vec![run("\u{E000} \u{E001}  ", None), run("\u{E002}", None), run("[", None), go("ACCEPT"), run("] ", None), go("DENY")];
        let (text, ranges) = laid(&runs);
        assert_eq!(text, "[ACCEPT] DENY");
        assert_eq!(ranges, vec![(3, 1..7), (5, 9..13)]);
    }

    #[test]
    fn a_cut_line_has_ranges_only_inside_what_is_drawn() {
        let runs = vec![run(&"x".repeat(SHOWN_CHARS - 2), None), run("abcdef", Some(Action::Copy("c".into()))), run("more", Some(Action::Copy("d".into())))];
        let (text, ranges) = laid(&runs);
        assert_eq!(ranges, vec![(1, SHOWN_CHARS - 2..SHOWN_CHARS + 1)]);
        assert_eq!(text.encode_utf16().count(), SHOWN_CHARS + 1);
    }

    #[test]
    fn tooltips_split_on_newlines_and_keep_styles() {
        let tip = vec![Run { text: "a\nb".into(), bold: true, ..Run::default() }, run("c", None)];
        let lines = split_lines(&tip);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0][0].text, "a");
        assert!(lines[1][0].bold);
        assert_eq!(chat_text::plain(&lines[1]), "bc");
    }

    #[test]
    fn the_host_of_a_link_is_what_the_confirm_shows() {
        assert_eq!(host("https://example.com/a?b=1"), "example.com");
        assert_eq!(host("http://x.y#top"), "x.y");
        assert!(host(&format!("https://{}", "a".repeat(80))).chars().count() <= HOST_MAX + 1);
    }

    #[test]
    fn the_confirm_shows_the_real_domain_not_a_lookalike_in_front_of_it() {
        assert_eq!(host("https://paypal.com@evil.example/x"), "evil.example");
        assert_eq!(host("https://user:pw@evil.example:8080/x"), "evil.example:8080");
        assert_eq!(host("https://good.example\\@evil.example/x"), "good.example");
        let long = host(&format!("https://{}.evil.example", "a".repeat(80)));
        assert!(long.starts_with('…') && long.ends_with(".evil.example") && long.chars().count() <= HOST_MAX + 1, "{long}");
    }

    #[test]
    fn a_second_press_on_the_same_run_within_a_second_is_ignored() {
        let start = Instant::now();
        let mut last = None;
        assert!(!repeated(&mut last, 3, 1, start));
        assert!(repeated(&mut last, 3, 1, start + Duration::from_millis(400)));
        assert!(!repeated(&mut last, 3, 2, start + Duration::from_millis(500)), "another run");
        assert!(!repeated(&mut last, 4, 2, start + Duration::from_millis(600)), "another line");
        assert!(!repeated(&mut last, 4, 2, start + Duration::from_millis(600) + REPEAT), "after the second");
    }

    #[test]
    fn the_keyboard_cycles_through_the_stops_and_wraps() {
        assert_eq!(step(0, None, true), None);
        assert_eq!(step(3, None, true), Some(0));
        assert_eq!(step(3, None, false), Some(2));
        assert_eq!(step(3, Some(2), true), Some(0));
        assert_eq!(step(3, Some(0), false), Some(2));
        assert_eq!(step(1, Some(0), true), Some(0));
    }

    #[test]
    fn a_row_out_of_sight_is_scrolled_in_from_the_nearer_edge() {
        assert_eq!(reveal(100., 200., 120., 150.), None);
        assert_eq!(reveal(100., 200., 40., 70.), Some(-40));
        assert_eq!(reveal(100., 200., 280., 330.), Some(-130));
        assert_eq!(reveal(0., 0., 280., 330.), None);
    }

    #[test]
    fn a_draft_is_kept_per_account_and_forgotten_when_emptied() {
        keep_draft("a", "hello");
        keep_draft("b", "/home");
        assert_eq!((kept_draft("a"), kept_draft("b"), kept_draft("c")), ("hello".into(), "/home".into(), String::new()));
        keep_draft("a", "");
        assert_eq!(kept_draft("a"), "");
        for i in 0..DRAFTS_KEPT + 5 {
            keep_draft(&format!("k{i}"), "x");
        }
        assert!(DRAFTS.with(|d| d.borrow().len()) <= DRAFTS_KEPT);
    }

    #[test]
    fn a_full_store_forgets_the_oldest_draft_only() {
        DRAFTS.with(|d| d.borrow_mut().clear());
        for i in 0..DRAFTS_KEPT {
            keep_draft(&format!("k{i}"), "x");
        }
        keep_draft("k0", "edited");
        keep_draft("new", "y");
        assert_eq!(DRAFTS.with(|d| d.borrow().len()), DRAFTS_KEPT);
        assert_eq!((kept_draft("k0"), kept_draft("new"), kept_draft("k199")), ("edited".into(), "y".into(), "x".into()));
        assert_eq!(kept_draft("k1"), "", "the oldest went");
    }
}
