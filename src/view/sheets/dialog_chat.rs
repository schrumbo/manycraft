//! The chat of one connection-only account in its dialog: its own lines only, clickable where the server made them so, and a
//! field that sends to this account alone.

use std::cell::Cell;
use std::rc::Rc;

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
use crate::view::kit::{Bounds, open_external, toast, use_theme};
use crate::view::native;
use crate::view::store::{Store, use_store};
use crate::view::theme::{Theme, color, font, frame, level, space};
use crate::core::themes::Rgba;

const KEPT: usize = 80;

/// The local clock time of the Unix second `at`.
pub(super) fn time_of(at: i64) -> String {
    crate::core::i18n::clock(chrono::DateTime::from_timestamp(at, 0).unwrap_or_default().with_timezone(&chrono::Local).time())
}
const TIME_W: f32 = 40.;
const SHOWN_CHARS: usize = 600;
const HOST_MAX: usize = 48;

/// The chat column of connection-only account `key`.
#[derive(PartialEq)]
pub struct Talk {
    pub key: String,
    pub live: bool,
    pub focus: bool,
}

impl Component for Talk {
    fn render(&self) -> impl IntoElement {
        let t = use_theme();
        let store = use_store();
        let draft = use_state(String::new);
        let mut ask = use_state(|| None::<String>);
        let a11y = use_a11y();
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
            move |action: Action| match action {
                Action::RunCommand(command) => store.dispatch(AppEvent::RunCommand { key: key.clone(), command }),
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
        let mut list = rect().width(Size::fill()).padding((space::XS, 0.));
        for (id, at, runs, text) in lines.into_iter().skip(skip) {
            list = list.child(rect().key(id).width(Size::fill()).child(Row { id, at, runs, text, act: act.clone() }));
        }
        if skip == 0 && newest.is_none() {
            list = list.child(rect().width(Size::fill()).padding(space::M).child(line(&t, tr("Noch nichts gehört. Was der Server diesem Konto schreibt, steht hier."), font::CALLOUT, t.text2).width(Size::fill())));
        }
        let scrolled = ScrollView::new_controlled(scroll).width(Size::fill()).height(Size::flex(1.)).child(list);
        let mut column = rect().width(Size::fill()).height(Size::fill()).spacing(space::S).content(Content::flex()).child(scrolled);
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
        column.child(composer(store, &key, draft, self.live, self.focus, a11y)).into_element()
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

fn composer(store: Store, key: &str, draft: State<String>, live: bool, focus: bool, a11y: AccessibilityId) -> Element {
    let offline = (!live).then(|| tr("Das Konto ist nicht verbunden."));
    let (typed, pressed) = (key.to_owned(), key.to_owned());
    let empty = draft.read().trim().is_empty();
    let mut field = Field::new("screen.chat", draft).placeholder(tr("Nachricht oder /Befehl")).a11y(a11y).disabled(offline.clone()).on_submit(move |_: String| send(store, &typed, draft));
    if focus && live {
        field = field.auto_focus();
    }
    let button = Button::icon("screen.send", Icon::Send, tr("Senden")).disabled(offline.or_else(|| empty.then(|| tr("Schreib zuerst etwas.")))).on_press(move |_| send(store, &pressed, draft));
    rect().key("chat").width(Size::fill()).horizontal().cross_align(Alignment::Center).spacing(space::S).child(rect().width(Size::flex(1.)).child(field)).child(button).content(Content::flex()).into_element()
}

#[derive(PartialEq)]
struct Row {
    id: u64,
    at: i64,
    runs: Vec<Run>,
    text: String,
    act: EventHandler<Action>,
}

/// The text each run shows, with the index of its run, and the utf-16 range of each run that does something in the
/// text laid out from them, as the layout counts. Runs with nothing to show have neither.
fn pieces(runs: &[Run]) -> (Vec<(usize, String)>, Vec<(usize, std::ops::Range<usize>)>) {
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
        let mut origin = use_state(Bounds::default);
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
        let live = body
            .cursor(if over.read().is_some_and(|i| runs.get(i).is_some_and(|r| r.act.is_some())) { CursorIcon::Pointer } else { CursorIcon::Default })
            .on_sized(move |e: Event<SizedEventData>| origin.set_if_modified(Bounds::of(&e)))
            .on_pointer_move(move |e: Event<PointerEventData>| {
                let found = run_at(&find_move, &moved, e.element_location());
                over.set_if_modified(found.as_ref().map(|(i, _)| *i));
                let mut ui = ui;
                match found.and_then(|(i, b)| tip_runs.get(i).filter(|r| !r.tip.is_empty()).map(|r| (r, b))) {
                    Some((run, b)) => {
                        let o = *origin.peek();
                        let lines: Vec<Vec<Run>> = split_lines(&run.tip);
                        let text = lines.iter().map(|l| chat_text::plain(l)).collect::<Vec<_>>().join("\n");
                        ui.tip.set_if_modified(Some(Tip { text, lines, anchor: Bounds { x: o.x + b.x, y: o.y + b.y, w: b.w, h: b.h } }));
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
                let began = pressed.peek().clone();
                pressed.set_if_modified(None);
                if let Some((i, _)) = run_at(&find_up, &released, e.element_location())
                    && began == Some(i)
                    && let Some(action) = press_runs.get(i).and_then(|r| r.act.as_ref())
                {
                    e.stop_propagation();
                    act.call(action.clone());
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
}
