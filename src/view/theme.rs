//! Drawing tokens of the Freya front end, built from a JSON theme's palette: colours, shape, type and elevation.
//! Sizes come from [`crate::core::scale`].

use freya::prelude::*;

pub use crate::core::scale::{control, font, iconsize, motion, radius, space};
use crate::core::themes::{self, Density, Library, Rgba, Signature, Token};

/// Paint levels of the window-wide overlays; Freya paints nodes that share a level in no fixed order.
pub mod level {
    pub const DRAWER: u8 = 1;
    pub const SHEET: u8 = 2;
    pub const PALETTE: u8 = 3;
    pub const MENU: u8 = 4;
    pub const TOAST: u8 = 5;
    pub const TIP: u8 = 6;
    /// The edges that resize a window without the system's frame, over everything.
    pub const EDGE: u8 = 7;
    /// Lifts a bar that floats over the page above page content of any depth, still under every overlay level.
    pub const FLOAT: i16 = 512;
}

/// Tiles of the instance grid.
pub mod tile {
    /// The shape tiles stay near, and the shape of a game's picture.
    pub const ASPECT: f32 = 16. / 9.;
    /// Width of the selection, hover and attention outline inside a tile.
    pub const RING: f32 = 2.;
    /// How bright the preview stays behind an account that needs work.
    pub const DIMMED: f32 = 0.7;
}

/// The worlds, screenshots and logs of an instance.
pub mod files {
    /// Height of a world row.
    pub const WORLD_ROW: f32 = 52.;
    /// Side of a world icon.
    pub const WORLD_ICON: f32 = 36.;
    /// Pixels a world icon is decoded at.
    pub const WORLD_ICON_PX: u32 = 72;
    /// Narrowest a screenshot cell gets before the grid drops a column.
    pub const SHOT_MIN: f32 = 168.;
    /// Height of the caption under a screenshot.
    pub const SHOT_CAPTION: f32 = 22.;
    /// Pixels a screenshot thumbnail is decoded at, on its long side.
    pub const THUMB_PX: u32 = 256;
    /// Decoded screenshot thumbnails kept in memory.
    pub const THUMBS_KEPT: usize = 160;
    /// Thumbnails decoded at once.
    pub const DECODERS: usize = 4;
    /// Width of the log file picker.
    pub const LOG_PICKER: f32 = 220.;
    /// Narrowest the log toolbar shows its buttons with their words; narrower, some show only their icon.
    pub const LOG_BAR_WORDS: f32 = 880.;
    /// Width of the account picker of the logs.
    pub const ACCOUNT_PICKER: f32 = 160.;
    /// Width of the search field of the logs.
    pub const FIND_FIELD: f32 = 220.;
    /// Lines shown of a log, the newest; older ones stay in the file.
    pub const LOG_LINES: usize = 200_000;
}

/// How strongly a colour shows over what is under it.
pub mod tint {
    /// The wash behind an account that needs work.
    pub const ATTENTION: f32 = 0.12;
    /// The aqua fill behind a selected row.
    pub const SELECTED: f32 = 0.22;
}

/// The QR code that pairs a phone.
pub mod phone_qr {
    /// Side of the QR code tile, quiet zone included.
    pub const SIZE: f32 = 160.;
    /// Light modules around the code, in modules.
    pub const QUIET: usize = 4;
}

/// The Windows close button under the pointer, as Windows 11 paints it in every theme.
pub const CLOSE_HOVER: Color = Color::from_rgb(0xC4, 0x2B, 0x1C);
/// The Windows close button held down.
pub const CLOSE_PRESS: Color = Color::from_argb(0xE6, 0xC4, 0x2B, 0x1C);
/// The glyph on the Windows close button while it is red.
pub const CLOSE_INK: Color = Color::WHITE;
/// How strongly the title bar's own controls show while a sheet waits for an answer.
pub const WAITING: f32 = 0.45;

const SHADE_DEPTH: f32 = 0.6;
const INITIALS: f64 = 3.;
const KNOB: f64 = 3.;

/// Fixed sizes of the window's frame around the content.
pub mod frame {
    /// The height of the title bar over both columns.
    pub const TITLEBAR: f32 = 38.;
    /// The title bar with its bottom line: what overlays leave uncovered.
    pub const CHROME: f32 = TITLEBAR + 1.;
    /// The width of a Windows window button.
    pub const CAPTION_W: f32 = 46.;
    /// The size of a Windows window button glyph.
    pub const CAPTION_GLYPH: f32 = 10.;
    /// The side of a Linux window button, and the gap between them.
    pub const CAPTION_ROUND: f32 = 24.;
    pub const CAPTION_GAP: f32 = 8.;
    /// How far into the window a Linux edge resizes it; corners take twice that.
    pub const EDGE: f32 = 6.;
    /// The narrowest and widest the user drags the sidebar.
    pub const SIDEBAR_MIN: f32 = 200.;
    pub const SIDEBAR_MAX: f32 = 320.;
    /// The width of the sidebar folded to icons.
    pub const RAIL: f32 = 56.;
    /// The width of the strip at the sidebar's edge that drags its width.
    pub const SIDEBAR_GRIP: f32 = 6.;
    /// How far under the narrowest width the sidebar is pulled before it folds to its rail.
    pub const SIDEBAR_SNAP: f32 = 40.;
    /// Below this window width the sidebar gives up its column and opens above the page instead.
    pub const SIDEBAR_FOLD: f32 = 900.;
    pub const TOOLBAR: f32 = 56.;
    pub const ROW: f32 = 30.;
    pub const SEARCH: f32 = 220.;
    pub const SEARCH_NARROW: f32 = 160.;
    /// The content width below which the toolbar drops the tile size control, left to the palette and shortcuts.
    pub const TOOLBAR_FULL: f32 = 780.;
    /// The page width from which the instance header spells out Ordner öffnen and keeps the batches and hints in its heading.
    pub const HEADER_WIDE: f32 = 880.;
    /// The content width below which the search field narrows.
    pub const TOOLBAR_SEARCH: f32 = 540.;
    pub const BADGE: f32 = 18.;
    /// A thin line that shows progress along an edge.
    pub const PROGRESS_EDGE: f32 = 2.;
    /// The height of a progress bar.
    pub const BAR: f32 = 6.;
    /// The height a ghost card keeps for its progress or its state line, so cards that wait and cards that work stand level.
    pub const GHOST_WAIT: f32 = 48.;
    pub const SHEET: f32 = 560.;
    /// The width of a sheet that only asks or tells.
    pub const SHEET_NARROW: f32 = 448.;
    pub const SHEET_TOP: f32 = 72.;
    /// The width of a picker on a sheet, such as the Minecraft version or the world to install into.
    pub const PICK_W: f32 = 232.;
    /// The bars a loading row of the content browser shows in place of its name and its text, and their height.
    pub const BAR_NAME: f32 = 120.;
    pub const BAR_TEXT: f32 = 220.;
    pub const BAR_H: f32 = 10.;
    pub const PALETTE: f32 = 560.;
    pub const PALETTE_ROW: f32 = 36.;
    pub const PALETTE_ROWS: usize = 9;
    /// The widest an instance's name shows in front of the palette's field while its actions are listed.
    pub const PALETTE_CRUMB: f32 = 180.;
    /// The widest the account name on the chip beside Play gets.
    pub const CHIP_NAME: f32 = 160.;
    pub const MENU: f32 = 220.;
    pub const MENU_ROW: f32 = 28.;
    /// Rows a long menu shows before it scrolls.
    pub const MENU_ROWS: usize = 12;
    /// The widest the content of an instance tab grows. Pages draw in [`crate::view::kit::page`] instead, which has no such cap.
    pub const CONTENT_MAX: f32 = 760.;
    /// The space around the content of a page, on every side.
    pub const GUTTER: f32 = super::space::XL;
    /// The space between the blocks of a page.
    pub const SECTION: f32 = super::space::XL;
    /// The widest a run of prose gets inside a page: a readme or a long description keeps this measure while the page around it is full width.
    pub const READING: f32 = 720.;
    /// The content width from which a page sets its blocks side by side.
    pub const SPLIT: f32 = 960.;
    /// The width of the welcome card on the first run.
    pub const WELCOME: f32 = 440.;
    /// The side of the instance picture in the hero of the Start page.
    pub const HERO_FACE: f32 = 72.;
    /// The width of the version select of Schnell spielen.
    pub const QUICK_SELECT: f32 = 160.;
    pub const TOAST: f32 = 420.;
    pub const TOASTS: usize = 3;
    pub const TOOLTIP: f32 = 280.;
    pub const SWITCH_W: f32 = 44.;
    pub const SWITCH_H: f32 = 22.;
    /// The gap between a switch's knob and the edge of its track, on every side.
    pub const SWITCH_INSET: f32 = 2.;
    /// How much wider the knob grows while it is pressed.
    pub const SWITCH_STRETCH: f32 = 4.;
    /// How strongly the ink of secondary text tints the track of a switch that is off, enough to stand out at 3:1.
    pub const SWITCH_OFF: f32 = 0.7;
    /// How visible a switch stays while it cannot be changed: dimmed, yet on still reads as on.
    pub const SWITCH_LOCKED: f32 = 0.85;
    pub const RING: f32 = 2.;
    pub const RING_GAP: f32 = 2.;
    pub const PROGRESS: f32 = 3.;
    /// The frame around the window while files are dragged over it.
    pub const DROP_FRAME: f32 = 3.;
    /// The soft edge over a list that scrolls on, and how far above the list it paints.
    pub const FADE: f32 = 20.;
    pub const FADE_LAYER: i16 = 64;
    /// How strongly the track of a progress ring shows.
    pub const RING_TRACK: f32 = 0.25;
    /// The hairline that divides the rows of a group.
    pub const HAIRLINE: f32 = 1.;
    pub const FACE: f32 = 18.;
    pub const DOT: f32 = 7.;
    pub const NOTICE: f32 = 32.;
    /// How strongly the attention colour washes a notice strip.
    pub const NOTICE_WASH: f32 = 0.12;
    /// How strongly the accent washes the glyph tile of an entry.
    pub const TILE_WASH: f32 = 0.14;
    /// How long the waiting arc takes for one turn, in milliseconds.
    pub const SPIN_MS: u64 = 900;
    /// The line height of wrapped paragraphs, as a multiple of the font size.
    pub const PARA_LINE: f32 = 1.35;
    /// The outline of an empty checkbox.
    pub const BOX_EDGE: f32 = 1.5;
    /// The height of a version or dependency row on a project page.
    pub const VERSION_ROW: f32 = 44.;
    /// The widest the add button of a version row lets its label grow.
    pub const VERSION_ACTION_LABEL: f32 = 220.;
    /// How far an arrow key scrolls a project page.
    pub const LINE_STEP: f32 = 40.;
    /// The width of the bullet or number column of a list in markdown.
    pub const MARKER_W: f32 = 24.;
    /// The width of the bar beside a quote in markdown.
    pub const QUOTE_BAR: f32 = 2.;
}

/// The fonts the UI asks for, tried in order before the system's own.
pub mod faces {
    pub const BODY: [&str; 4] = ["Segoe UI Variable Text", "SF Pro Text", "Segoe UI", "Inter"];
    pub const DISPLAY: [&str; 4] = ["Segoe UI Variable Display", "SF Pro Display", "Segoe UI", "Inter"];
    pub const MONO: [&str; 4] = ["Cascadia Mono", "SF Mono", "Consolas", "Menlo"];
}

/// Corner radii, scaled by the theme's roundness.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    pub tile: f32,
    pub control: f32,
    pub field: f32,
    pub sheet: f32,
    pub chip: f32,
    pub small: f32,
}

/// Shadows and rims that lift surfaces.
#[derive(Clone, Debug, PartialEq)]
pub struct Elevation {
    pub card: Option<Shadow>,
    pub float: Shadow,
    pub rim: Option<Color>,
    pub glow: Option<Shadow>,
}

/// The tokens one screen is drawn with.
#[derive(Clone, Debug, PartialEq)]
pub struct Theme {
    pub dark: bool,
    pub surface: Color,
    pub sidebar: Color,
    pub raised: Color,
    pub control: Color,
    pub well: Color,
    pub text1: Color,
    pub text2: Color,
    pub text3: Color,
    pub separator: Color,
    pub accent: Color,
    pub accent_text: Color,
    pub on_accent: Color,
    pub attention: Color,
    pub attention_text: Color,
    pub on_attention: Color,
    pub danger: Color,
    pub danger_text: Color,
    pub on_danger: Color,
    pub success: Color,
    pub success_text: Color,
    pub focus: Color,
    pub tile_ring: Color,
    pub selection: Color,
    pub scrim: Color,
    /// Washes over a control on hover and press.
    pub hover: Color,
    pub press: Color,
    /// The palest and the deepest of the palette's grounds and primary text, in place of white and black: knobs, ink on
    /// identity colours, washes over pictures.
    pub pale: Color,
    pub deep: Color,
    /// The colour of shadows and of darkening washes: the deepest colour, taken further down in the dark appearance.
    pub shade: Color,
    /// The knob of a switch that is on: the palest colour where it stands out from the accent, else the text on the accent.
    pub knob: Color,
    pub identity: Vec<Color>,
    pub shape: Shape,
    pub elevation: Elevation,
    pub grid_gap: f32,
    pub grid_pad: f32,
    pub icon_stroke: f32,
    pub hidden_dim: f32,
    pub font: Option<String>,
}

/// A theme colour as a Freya colour.
fn rgba(c: Color) -> Rgba {
    Rgba { r: c.r(), g: c.g(), b: c.b(), a: 255 }
}

pub fn color(c: Rgba) -> Color {
    Color::from(u32::from_be_bytes([c.a, c.r, c.g, c.b]))
}

const FOCUS_APART: f32 = 60.;
const FOCUS_SHIFT: f32 = 0.55;

fn apart(a: Color, b: Color) -> f32 {
    let d = |x: u8, y: u8| f32::from(x) - f32::from(y);
    (d(a.r(), b.r()).powi(2) + d(a.g(), b.g()).powi(2) + d(a.b(), b.b()).powi(2)).sqrt()
}

fn focus_ring(focus: Color, accent: Color, text: Color) -> Color {
    if apart(focus, accent) >= FOCUS_APART {
        return focus;
    }
    let m = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * FOCUS_SHIFT).round() as u8;
    Color::from_argb(255, m(accent.r(), text.r()), m(accent.g(), text.g()), m(accent.b(), text.b()))
}

fn shadow(x: f32, y: f32, blur: f32, spread: f32, color: Color) -> Shadow {
    Shadow::from((x, y, blur, spread, color))
}

impl Theme {
    /// The tokens of `source` in the dark or light appearance, or in the only one it ships.
    pub fn new(source: &themes::Theme, dark: bool) -> Self {
        let dark = if source.has(dark) { dark } else { !dark };
        let p = source.palette(dark);
        let get = |t: Token| color(p.get(t));
        let r = source.radius;
        let (grid_gap, grid_pad, icon_stroke) = match source.density {
            Density::Compact => (space::S, space::L, 1.5),
            Density::Comfortable => (space::M, space::XL, 1.5),
            Density::Spacious => (space::L, space::XXL, 1.75),
        };
        let text1 = get(Token::Text1);
        let attention = get(Token::Attention);
        let accent = get(Token::Accent);
        let tones = [Token::Surface, Token::Sidebar, Token::Raised, Token::Sunken, Token::Control, Token::Text1].map(|t| p.get(t));
        let light = |c: &Rgba| c.contrast(Rgba::BLACK);
        let pale = tones.iter().copied().max_by(|a, b| light(a).total_cmp(&light(b))).unwrap_or(Rgba::WHITE);
        let deep = tones.iter().copied().min_by(|a, b| light(a).total_cmp(&light(b))).unwrap_or(Rgba::BLACK);
        let shade = color(if dark { deep.mix(Rgba::BLACK, SHADE_DEPTH) } else { deep });
        let knob = color(if pale.contrast(p.get(Token::Accent)) >= KNOB { pale } else { p.get(Token::OnAccent) });
        let (pale, deep) = (color(pale), color(deep));
        Self {
            dark,
            surface: get(Token::Surface),
            sidebar: get(Token::Sidebar),
            raised: get(Token::Raised),
            control: get(Token::Control),
            well: get(Token::Sunken),
            text1,
            text2: get(Token::Text2),
            text3: get(Token::Text3),
            separator: get(Token::Separator),
            accent,
            accent_text: get(Token::AccentText),
            on_accent: get(Token::OnAccent),
            attention,
            attention_text: get(Token::AttentionText),
            on_attention: get(Token::OnAttention),
            danger: get(Token::Danger),
            danger_text: get(Token::DangerText),
            on_danger: get(Token::OnDanger),
            success: get(Token::Success),
            success_text: get(Token::SuccessText),
            focus: focus_ring(get(Token::FocusRing), accent, text1),
            tile_ring: get(Token::TileRing),
            selection: get(Token::Selection),
            scrim: get(Token::Scrim),
            hover: text1.with_af32(if dark { 0.07 } else { 0.05 }),
            press: text1.with_af32(if dark { 0.12 } else { 0.09 }),
            pale,
            deep,
            shade,
            knob,
            identity: p.identity.iter().map(|&c| color(c)).collect(),
            shape: Shape {
                tile: radius::CARD * r,
                control: radius::INNER * r,
                field: radius::INNER * r,
                sheet: (radius::CARD + space::XS) * r,
                chip: if r < 0.6 { radius::SMALL * r } else { radius::FULL },
                small: radius::SMALL * r,
            },
            elevation: Elevation {
                card: (!dark).then(|| shadow(0., 1., 3., 0., text1.with_af32(0.08))),
                float: if dark { shadow(0., 16., 40., 0., shade.with_af32(0.55)) } else { shadow(0., 14., 36., 0., text1.with_af32(0.18)) },
                rim: dark.then(|| text1.with_af32(0.06)),
                glow: (source.signature == Signature::Glow).then(|| if dark { shadow(0., 0., 28., 2., attention.with_af32(0.42)) } else { shadow(0., 0., 22., 1., attention.with_af32(0.30)) }),
            },
            grid_gap,
            grid_pad,
            icon_stroke,
            hidden_dim: 0.4,
            font: source.font.clone(),
        }
    }

    /// The theme `id` of `library`, or the default theme, in the given appearance; `None` only when no theme parses.
    pub fn load(library: &Library, id: Option<&str>, dark: bool) -> Option<Self> {
        library.chosen(id).map(|source| Self::new(source, dark))
    }

    /// The font chain for body text: the theme's own font first.
    pub fn body(&self) -> Vec<String> {
        self.font.iter().cloned().chain(faces::BODY.iter().map(|f| (*f).to_string())).collect()
    }

    /// The font chain for titles.
    pub fn display(&self) -> Vec<String> {
        self.font.iter().cloned().chain(faces::DISPLAY.iter().map(|f| (*f).to_string())).collect()
    }

    /// The identity colour of account colour index `index`.
    pub fn identity(&self, index: usize) -> Color {
        self.identity.get(index % self.identity.len().max(1)).copied().unwrap_or(self.accent)
    }

    /// Text colour that reads on identity colour `fill`: the palette's deepest or palest colour, whichever stands out more;
    /// when neither reaches 3:1, the one on the far side of `fill`, taken further out.
    pub fn ink_on(&self, fill: Color) -> Color {
        let back = rgba(fill);
        let (deep, pale) = (rgba(self.deep).contrast(back), rgba(self.pale).contrast(back));
        let ink = if deep.max(pale) >= INITIALS { if deep >= pale { self.deep } else { self.pale } } else if back.ink() == Rgba::BLACK { self.deep } else { self.pale };
        color(rgba(ink).readable_on(back, INITIALS))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hue(c: Color) -> f32 {
        let (r, g, b) = (f32::from(c.r()) / 255., f32::from(c.g()) / 255., f32::from(c.b()) / 255.);
        let (max, min) = (r.max(g).max(b), r.min(g).min(b));
        let d = max - min;
        if d == 0. {
            return 0.;
        }
        let h = if max == r { ((g - b) / d).rem_euclid(6.) } else if max == g { (b - r) / d + 2. } else { (r - g) / d + 4. };
        h * 60.
    }

    fn over(top: Color, under: Color) -> Color {
        let a = f32::from(top.a()) / 255.;
        let m = |x: u8, y: u8| (f32::from(x) * a + f32::from(y) * (1. - a)).round() as u8;
        Color::from_rgb(m(top.r(), under.r()), m(top.g(), under.g()), m(top.b(), under.b()))
    }

    #[test]
    fn the_default_theme_reads_everywhere_it_paints() {
        let library = Library::load(&std::env::temp_dir().join("manycraft-no-user-themes"));
        let source = library.chosen(None).unwrap_or_else(|| panic!("no default theme"));
        assert_eq!(source.id, themes::DEFAULT);
        for dark in [false, true] {
            let t = Theme::new(source, dark);
            assert_eq!(t.dark, dark);
            let side = if dark { "dark" } else { "light" };
            let grounds = [t.surface, t.sidebar, t.raised, t.well, t.control];
            let mut backs: Vec<Color> = grounds.to_vec();
            for base in [t.surface, t.sidebar, t.raised, t.control] {
                backs.extend([over(t.hover, base), over(t.press, base)]);
            }
            for base in [t.surface, t.raised] {
                backs.extend([over(t.selection, base), over(t.accent.with_af32(frame::NOTICE_WASH), base)]);
            }
            if dark {
                backs.push(t.separator);
            }
            let mut pairs: Vec<(&str, Color, Color, f64)> = Vec::new();
            for back in &backs {
                pairs.extend([("text-1", t.text1, *back, 4.5), ("text-2", t.text2, *back, 4.5)]);
            }
            for base in grounds {
                pairs.extend([("text-3", t.text3, base, 4.5), ("text-3 on hover", t.text3, over(t.hover, base), 4.5)]);
            }
            for base in [t.surface, t.raised] {
                for (name, ink) in [("accent-text", t.accent_text), ("attention-text", t.attention_text), ("danger-text", t.danger_text), ("success-text", t.success_text)] {
                    pairs.push((name, ink, base, 4.5));
                }
                pairs.push(("accent-text on selection", t.accent_text, over(t.selection, base), 4.5));
                pairs.push(("danger-text on its wash", t.danger_text, over(t.danger.with_af32(frame::NOTICE_WASH), base), 4.5));
                pairs.push(("attention-text on its wash", t.attention_text, over(t.attention.with_af32(frame::NOTICE_WASH), base), 4.5));
                for (name, mark) in [("accent", t.accent), ("attention", t.attention), ("danger", t.danger), ("success", t.success), ("focus", t.focus)] {
                    pairs.push((name, mark, base, 3.));
                }
            }
            pairs.extend([("tile-ring", t.tile_ring, t.surface, 3.), ("on-accent", t.on_accent, t.accent, 4.5), ("on-attention", t.on_attention, t.attention, 4.5), ("on-danger", t.on_danger, t.danger, 4.5)]);
            pairs.push(("switch knob", t.knob, t.accent, 3.));
            for fill in &t.identity {
                pairs.push(("initials", t.ink_on(*fill), *fill, 3.));
            }
            for (name, ink, back, need) in pairs {
                let ratio = rgba(ink).contrast(rgba(back));
                assert!(ratio >= need, "{side}: {name} {ratio:.2}:1 on {back:?}, needs {need}:1");
            }
            for c in [t.surface, t.sidebar, t.raised, t.well, t.control, t.separator, t.text1, t.text2, t.text3, t.accent, t.on_accent, t.on_danger, t.pale, t.deep, t.shade] {
                assert!(rgba(c) != Rgba::WHITE && rgba(c) != Rgba::BLACK, "{side}: pure white or black {c:?}");
            }
            assert!(rgba(t.danger).contrast(rgba(t.accent)) >= 1.4, "{side}: the danger mark differs from the accent in hue only");
            for (danger, accent) in [(t.danger, t.accent), (t.danger_text, t.accent_text)] {
                let apart = (hue(danger) - hue(accent)).abs();
                assert!(apart.min(360. - apart) >= 25., "{side}: danger {danger:?} too close in hue to the accent {accent:?}");
            }
        }
    }

    #[test]
    fn every_built_in_keeps_ink_knobs_and_shadows_apart_from_what_they_sit_on() {
        let library = Library::load(&std::env::temp_dir().join("manycraft-no-user-themes"));
        for source in &library.themes {
            for dark in [false, true].into_iter().filter(|d| source.has(*d)) {
                let t = Theme::new(source, dark);
                let side = format!("{} {}", source.id, if dark { "dark" } else { "light" });
                for fill in &t.identity {
                    let ratio = rgba(t.ink_on(*fill)).contrast(rgba(*fill));
                    assert!(ratio >= INITIALS, "{side}: initials {ratio:.2}:1 on {fill:?}");
                }
                let knob = rgba(t.knob).contrast(rgba(t.accent));
                assert!(knob >= 3., "{side}: switch knob {knob:.2}:1 on the accent");
                for ground in [t.surface, t.sidebar, t.raised, t.well, t.control] {
                    assert!(rgba(t.shade).contrast(Rgba::BLACK) <= rgba(ground).contrast(Rgba::BLACK), "{side}: shadow lighter than {ground:?}");
                }
            }
        }
    }

    #[test]
    fn the_focus_ring_stands_apart_from_the_accent() {
        let accent = Color::from_rgb(0x0B, 0x7A, 0x74);
        let text = Color::from_rgb(0x1C, 0x1B, 0x18);
        assert!(apart(focus_ring(accent, accent, text), accent) >= FOCUS_APART);
        assert!(apart(focus_ring(Color::from_rgb(0x82, 0xD9, 0xD2), Color::from_rgb(0x5E, 0xC9, 0xC1), Color::from_rgb(0xEE, 0xEE, 0xEE)), Color::from_rgb(0x5E, 0xC9, 0xC1)) >= FOCUS_APART);
        let own = Color::from_rgb(0xFF, 0xB0, 0x00);
        assert_eq!(focus_ring(own, accent, text), own);
    }
}
