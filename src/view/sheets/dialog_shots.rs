//! The pictures of a connection-only account in its dialog: the newest screenshot large with Bild machen, and the few before
//! it as a strip. A click on any of them opens the viewer.

use std::sync::Arc;

use freya::prelude::*;

use crate::app::event::Event as AppEvent;
use super::dialog_chat::time_of;
use crate::core::i18n::{tr, trf};
use crate::view::icons::{Icon, icon};
use crate::view::instance::shots_thumbs::{Held, Source, full, load_full};
use crate::view::kit::button::Button;
use crate::view::kit::text::{caption, para};
use crate::view::kit::{ring, use_theme};
use crate::view::store::use_store;
use crate::view::theme::{font, iconsize, space};

const STRIP_W: f32 = 112.;
pub(super) const WIDE: f32 = 16. / 9.;
const TALLEST: f32 = 0.75;

/// The pictures column of connection-only account `key`, `width` wide.
#[derive(PartialEq)]
pub struct Pictures {
    pub key: String,
    pub live: bool,
    pub width: f32,
}

/// The height of a picture `width` wide whose file is `original` pixels, kept to a sensible share of its width.
fn fitted(width: f32, original: Option<(u32, u32)>) -> f32 {
    match original {
        Some((w, h)) if w > 0 && h > 0 => (width * h as f32 / w as f32).clamp(width / 3., width * TALLEST),
        _ => width / WIDE,
    }
}

impl Component for Pictures {
    fn render(&self) -> impl IntoElement {
        let t = use_theme();
        let store = use_store();
        let moments: Vec<(Arc<[u8]>, i64)> = store.model.read().moments.get(&self.key).map(|v| v.iter().map(|m| (Arc::clone(&m.eyes), m.taken)).collect()).unwrap_or_default();
        let key = self.key.clone();
        let take = {
            let key = key.clone();
            Button::new("screen.shot", tr("Bild machen")).primary().glyph(Icon::Image).disabled((!self.live).then(|| tr("Das Konto ist nicht verbunden."))).on_press(move |_| store.dispatch(AppEvent::Capture(vec![key.clone()])))
        };
        let mut column = rect().key("pictures").width(Size::px(self.width)).spacing(space::S);
        let stamp = moments.first().map(|(_, taken)| time_of(*taken));
        let head = rect()
            .width(Size::fill())
            .horizontal()
            .cross_align(Alignment::Center)
            .spacing(space::S)
            .content(Content::flex())
            .child(rect().width(Size::flex(1.)).child(caption(&t, stamp.map_or_else(|| tr("Noch kein Bild"), |s| trf("Stand %@", &[&s]))).max_lines(1)))
            .child(take);
        match moments.first() {
            Some((png, taken)) => {
                let open = {
                    let key = key.clone();
                    move || crate::view::grid::shots::open_from_dialog(store, &key, Some(0))
                };
                column = column.child(Shot { source: Held(Arc::clone(png)), stamp: *taken, width: self.width, height: None, label: tr("Neuestes Bild ansehen"), on_open: EventHandler::new(move |()| open()) }.into_element());
            }
            None => {
                column = column.child(
                    rect()
                        .width(Size::fill())
                        .height(Size::px(self.width / WIDE))
                        .corner_radius(t.shape.small)
                        .background(t.well)
                        .center()
                        .spacing(space::S)
                        .padding(space::L)
                        .child(icon(&t, Icon::Image, iconsize::L, t.text3))
                        .child(para(&t, tr("Mit „Bild machen“ siehst du, was das Konto gerade sieht."), font::CALLOUT, t.text2).text_align(TextAlign::Center)),
                );
            }
        }
        column = column.child(head);
        if moments.len() > 1 {
            let mut strip = rect().key("strip").width(Size::fill()).horizontal().spacing(space::S);
            for (i, (png, taken)) in moments.iter().enumerate() {
                let key = key.clone();
                let label = trf("Bild von %@ ansehen", &[&time_of(*taken)]);
                strip = strip.child(Shot { source: Held(Arc::clone(png)), stamp: *taken, width: STRIP_W, height: Some(STRIP_W / WIDE), label, on_open: EventHandler::new(move |()| crate::view::grid::shots::open_from_dialog(store, &key, Some(i))) }.into_element());
            }
            column = column.child(strip);
        }
        column.into_element()
    }
}

/// One screenshot kept in memory, decoded off the UI thread once; a press opens it in the viewer. Without `height` it
/// takes the height of its own picture.
#[derive(PartialEq)]
struct Shot {
    source: Held,
    stamp: i64,
    width: f32,
    height: Option<f32>,
    label: String,
    on_open: EventHandler<()>,
}

impl Component for Shot {
    fn render(&self) -> impl IntoElement {
        let t = use_theme();
        let a11y = use_a11y();
        let focus = use_focus(a11y);
        let mut ready = use_state(|| 0u32);
        let _ = ready.read();
        let source = Source::Held(self.source.clone());
        let deps = (source.clone(), self.stamp);
        use_side_effect_with_deps(&deps, move |(source, stamp)| {
            if full(source, *stamp).is_some() {
                return;
            }
            let (source, stamp) = (source.clone(), *stamp);
            spawn(async move {
                load_full(source, stamp).await;
                let next = ready.peek().wrapping_add(1);
                ready.set(next);
            });
        });
        let decoded = full(&source, self.stamp).flatten();
        let height = self.height.unwrap_or_else(|| fitted(self.width, decoded.as_ref().map(|f| f.original)));
        let open = self.on_open.clone();
        let mut frame = rect()
            .a11y_id(a11y)
            .a11y_focusable(true)
            .a11y_role(AccessibilityRole::Button)
            .a11y_alt(self.label.clone())
            .width(Size::px(self.width))
            .height(Size::px(height))
            .corner_radius(t.shape.small)
            .background(t.well)
            .overflow(Overflow::Clip)
            .center()
            .cursor(CursorIcon::Pointer)
            .on_all_press(move |e: Event<PressEventData>| {
                if matches!(&*e, PressEventData::Mouse(m) if m.button != Some(MouseButton::Left)) {
                    return;
                }
                e.stop_propagation();
                open.call(());
            });
        if let Some(border) = ring(&t, focus()) {
            frame = frame.border(border);
        }
        match decoded {
            Some(f) => frame.child(image(f.handle).width(Size::px(self.width)).height(Size::px(height)).aspect_ratio(AspectRatio::None).sampling_mode(SamplingMode::Trilinear)),
            None => frame,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_keeps_its_shape_within_sensible_bounds() {
        assert_eq!(fitted(400., Some((800, 450))), 225.);
        assert_eq!(fitted(400., None), 400. / WIDE);
        assert_eq!(fitted(400., Some((100, 1000))), 300.);
        assert_eq!(fitted(300., Some((1000, 10))), 100.);
        assert_eq!(fitted(400., Some((0, 0))), 400. / WIDE);
    }
}
