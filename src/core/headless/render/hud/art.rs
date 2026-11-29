//! The art the overlay is drawn from, read once from the 26.3 client jar: the font, the GUI sprites, item definitions,
//! item and block models and their textures. Shared by every account's pictures and dropped after a minute unused.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use image::RgbaImage;
use serde_json::Value;

use super::super::bounded::{self, Budget, Taken};
use super::super::font::{self, Font};
use super::super::layers::Cache;
use super::super::super::serverpack::Cached;
use super::super::model::Source;

const VERSION: &str = "26.3";
const IDLE: Duration = Duration::from_secs(60);
const SWEEP: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_secs(10);

struct Lazy {
    bytes: Vec<u8>,
    image: OnceLock<Option<RgbaImage>>,
}

/// What the overlay draws with.
pub struct Art {
    pub font: Font,
    sprites: HashMap<String, RgbaImage>,
    items: HashMap<String, Value>,
    models: HashMap<String, Value>,
    textures: HashMap<String, Lazy>,
}

impl Source for Art {
    fn blockstate(&self, _: &str) -> Option<&Value> {
        None
    }

    fn model(&self, path: &str) -> Option<&Value> {
        self.models.get(path)
    }
}

fn decode(bytes: &[u8]) -> Option<RgbaImage> {
    bounded::decode(bytes)
}

#[derive(Default)]
struct Files {
    fonts: HashMap<String, Vec<Vec<u8>>>,
    sprites: HashMap<String, RgbaImage>,
    items: HashMap<String, Value>,
    models: HashMap<String, Value>,
    textures: HashMap<String, Lazy>,
}

impl Files {
    fn absorb<R: Read + Seek>(&mut self, mut zip: zip::ZipArchive<R>, pack: bool) -> Result<()> {
        let mut budget = if pack { Budget::pack() } else { Budget::jar() };
        let mut bytes = Vec::new();
        let mut defs: Vec<Value> = Vec::new();
        let mut own: HashSet<String> = HashSet::new();
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i)?;
            let Some((ns, path)) = entry.name().ok().and_then(|n| n.strip_prefix("assets/").and_then(|p| p.split_once('/')).map(|(a, b)| (a.to_string(), b.to_string()))) else { continue };
            let vanilla = ns == "minecraft";
            if (!pack && !vanilla) || ns.is_empty() {
                continue;
            }
            let q = |n: &str| if vanilla { n.to_string() } else { format!("{ns}:{n}") };
            let wanted = path.starts_with("font/") || path.starts_with("textures/font/") || path.starts_with("textures/gui/sprites/hud/") || path.starts_with("textures/gui/sprites/boss_bar/") || path.starts_with("items/") || path.starts_with("models/item/") || path.starts_with("models/block/") || path.starts_with("textures/item/") || path.starts_with("textures/block/") || path.starts_with("textures/colormap/") || path == "textures/misc/enchanted_glint_item.png";
            if !wanted || !(path.ends_with(".json") || path.ends_with(".png")) {
                continue;
            }
            match budget.take(entry.size(), &mut entry, &mut bytes)? {
                Taken::Read => {}
                Taken::Skipped => continue,
                Taken::Spent => break,
            }
            if path.ends_with(".png") && !bounded::is_png(&bytes) {
                continue;
            }
            if path.starts_with("font/") || path.starts_with("textures/font/") {
                if path.ends_with(".json") && let Ok(def) = serde_json::from_slice::<Value>(&bytes) {
                    defs.push(def);
                }
                let key = q(&path);
                own.insert(key.clone());
                self.fonts.entry(key).or_default().insert(0, std::mem::take(&mut bytes));
            } else if let Some(name) = path.strip_prefix("textures/gui/sprites/").and_then(|p| p.strip_suffix(".png")) {
                if let Some(img) = decode(&bytes) {
                    if !budget.spend(u64::from(img.width()) * u64::from(img.height()) * 4) {
                        break;
                    }
                    self.sprites.insert(q(name), img);
                }
            } else if let Some(name) = path.strip_prefix("items/").and_then(|p| p.strip_suffix(".json")) {
                if let Ok(v) = serde_json::from_slice(&bytes) {
                    self.items.insert(q(name), v);
                }
            } else if let Some(name) = path.strip_prefix("models/").and_then(|p| p.strip_suffix(".json")) {
                if let Ok(v) = serde_json::from_slice(&bytes) {
                    self.models.insert(q(name), v);
                }
            } else if let Some(name) = path.strip_prefix("textures/").and_then(|p| p.strip_suffix(".png")) {
                self.textures.insert(q(name), Lazy { bytes: std::mem::take(&mut bytes), image: OnceLock::new() });
            }
        }
        if pack {
            for file in defs.iter().flat_map(font::sheets_of) {
                let key = font::locate(&file, "textures");
                if own.contains(&key) {
                    continue;
                }
                let (ns, rest) = key.split_once(':').filter(|(ns, _)| !ns.contains('/')).unwrap_or(("minecraft", key.as_str()));
                if let Ok(mut entry) = zip.by_name(&format!("assets/{ns}/{rest}")) {
                    match budget.take(entry.size(), &mut entry, &mut bytes) {
                        Ok(Taken::Read) if bounded::is_png(&bytes) => {
                            own.insert(key.clone());
                            self.fonts.entry(key).or_default().insert(0, std::mem::take(&mut bytes));
                        }
                        Ok(Taken::Spent) => break,
                        _ => {}
                    }
                }
            }
        }
        Ok(())
    }
}

impl Art {
    /// Reads the overlay's art from a client jar.
    pub fn from_jar(reader: impl Read + Seek) -> Result<Self> {
        Self::from_layers(reader, &[])
    }

    /// Reads a client jar and layers the resource packs at `packs` over it, later packs over earlier ones. A pack that cannot be read is skipped.
    pub fn from_layers(reader: impl Read + Seek, packs: &[PathBuf]) -> Result<Self> {
        let mut art = Files::default();
        art.absorb(zip::ZipArchive::new(reader).context("not a jar")?, false)?;
        for path in packs {
            let read = std::fs::File::open(path).map_err(anyhow::Error::from).and_then(|f| zip::ZipArchive::new(std::io::BufReader::new(f)).map_err(anyhow::Error::from));
            if let Err(e) = read.and_then(|zip| art.absorb(zip, true)) {
                eprintln!("server pack not used: {e:#}");
            }
        }
        let font = Font::load(|p| art.fonts.get(p).cloned().unwrap_or_default()).context("the jar has no font")?;
        anyhow::ensure!(art.sprites.contains_key("hud/hotbar"), "the jar has no overlay art");
        Ok(Art { font, sprites: art.sprites, items: art.items, models: art.models, textures: art.textures })
    }

    /// Reads a client jar file.
    pub fn open(path: &Path) -> Result<Self> {
        let file = std::fs::File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
        Self::from_jar(std::io::BufReader::new(file))
    }

    /// The GUI sprite `name` (`hud/hotbar`).
    pub fn sprite(&self, name: &str) -> Option<&RgbaImage> {
        self.sprites.get(name)
    }

    /// The item definition of item `name` (`stone`).
    pub fn item(&self, name: &str) -> Option<&Value> {
        self.items.get(name)
    }

    /// The texture `name` (`item/stick`), its first frame when it is an animation strip.
    pub fn texture(&self, name: &str) -> Option<&RgbaImage> {
        let lazy = self.textures.get(name)?;
        lazy.image
            .get_or_init(|| {
                let img = decode(&lazy.bytes)?;
                let side = img.width();
                Some(if img.height() > side && side > 0 { image::imageops::crop_imm(&img, 0, 0, side, side).to_image() } else { img })
            })
            .as_ref()
    }
}

struct Held {
    art: Arc<Art>,
    used: Instant,
}

static HELD: Mutex<Option<Held>> = Mutex::new(None);
static LOADING: Mutex<Option<(Instant, String)>> = Mutex::new(None);
static SWEEPING: AtomicBool = AtomicBool::new(false);

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn fresh() -> Option<Arc<Art>> {
    let mut held = lock(&HELD);
    let held = held.as_mut()?;
    held.used = Instant::now();
    Some(Arc::clone(&held.art))
}

/// The shared overlay art, loaded from the 26.3 client jar on first use and dropped after a minute without a picture.
/// After a failed load every caller gets that error for ten seconds instead of trying again.
pub fn shared() -> Result<Arc<Art>> {
    if let Some(art) = fresh() {
        return Ok(art);
    }
    let mut failure = lock(&LOADING);
    if let Some(art) = fresh() {
        return Ok(art);
    }
    if let Some((_, error)) = failure.as_ref().filter(|(at, _)| at.elapsed() < RETRY) {
        return Err(anyhow!("{error}"));
    }
    match crate::core::install::with_client_jar(VERSION, Art::open) {
        Ok(art) => {
            let art = Arc::new(art);
            *failure = None;
            *lock(&HELD) = Some(Held { art: Arc::clone(&art), used: Instant::now() });
            sweep();
            Ok(art)
        }
        Err(e) => {
            *failure = Some((Instant::now(), format!("{e:#}")));
            Err(e)
        }
    }
}

fn sweep() {
    if SWEEPING.swap(true, Ordering::SeqCst) {
        return;
    }
    let started = std::thread::Builder::new().name("hud-art".into()).spawn(|| {
        loop {
            std::thread::sleep(SWEEP);
            let mut held = lock(&HELD);
            if held.as_ref().is_none_or(|h| h.used.elapsed() >= IDLE) {
                *held = None;
                SWEEPING.store(false, Ordering::SeqCst);
                return;
            }
        }
    });
    if started.is_err() {
        *lock(&HELD) = None;
        SWEEPING.store(false, Ordering::SeqCst);
    }
}

static LAYERED: Cache<Art> = Cache::new();

/// The overlay art with the server packs `packs` layered over it, in push order; one copy per list of packs. Plain [`shared`] art when
/// there are none or a pack list cannot be built.
pub fn layered(packs: &[Cached]) -> Result<Arc<Art>> {
    if packs.is_empty() {
        return shared();
    }
    let key: Vec<String> = packs.iter().map(|p| p.hash.clone()).collect();
    if let Some(found) = LAYERED.get(&key) {
        return Ok(found);
    }
    let paths: Vec<PathBuf> = packs.iter().map(|p| p.path.clone()).collect();
    let built = crate::core::install::with_client_jar(VERSION, |jar| {
        let file = std::fs::File::open(jar).with_context(|| format!("cannot open {}", jar.display()))?;
        Art::from_layers(std::io::BufReader::new(file), &paths)
    });
    let art = match built {
        Ok(art) => Arc::new(art),
        Err(e) => {
            eprintln!("server packs not layered: {e:#}");
            shared()?
        }
    };
    LAYERED.put(key, Arc::clone(&art));
    Ok(art)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::super::super::assets::fixtures::zip;
    use super::*;

    fn solid(side: u32, color: [u8; 4]) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(side, side, image::Rgba(color))).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn half8() -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(RgbaImage::from_fn(8, 8, |x, _| image::Rgba(if x < 4 { [9, 9, 9, 255] } else { [0; 4] }))).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn jar() -> Vec<u8> {
        zip(&[
            ("assets/minecraft/textures/gui/sprites/hud/hotbar.png", solid(4, [1, 1, 1, 255])),
            ("assets/minecraft/font/default.json", br#"{"providers":[{"type":"bitmap","file":"minecraft:font/ascii.png","ascent":7,"height":8,"chars":["A"]}]}"#.to_vec()),
            ("assets/minecraft/textures/font/ascii.png", solid(8, [255, 255, 255, 255])),
        ])
    }

    fn pack(dir: &Path, name: &str, entries: &[(&str, Vec<u8>)]) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, zip(entries)).unwrap();
        path
    }

    #[test]
    fn a_later_pack_wins_a_font_sheet_that_lies_outside_font() {
        let dir = tempfile::tempdir().unwrap();
        let first = pack(dir.path(), "a.zip", &[
            ("assets/minecraft/font/default.json", br#"{"providers":[{"type":"bitmap","file":"myns:gui/glyph.png","ascent":7,"height":8,"chars":["\ue000"]}]}"#.to_vec()),
            ("assets/myns/textures/gui/glyph.png", solid(8, [1, 2, 3, 255])),
        ]);
        let second = pack(dir.path(), "b.zip", &[
            ("assets/minecraft/font/default.json", br#"{"providers":[{"type":"bitmap","file":"myns:gui/glyph.png","ascent":7,"height":8,"chars":["\ue001"]}]}"#.to_vec()),
            ("assets/myns/textures/gui/glyph.png", half8()),
        ]);
        let one = Art::from_layers(Cursor::new(jar()), std::slice::from_ref(&first)).unwrap();
        assert_eq!(one.font.text_width("\u{e000}"), 9);
        let both = Art::from_layers(Cursor::new(jar()), &[first, second]).unwrap();
        assert_eq!((both.font.text_width("\u{e000}"), both.font.text_width("\u{e001}")), (5, 5), "both glyphs are cut from the later pack's sheet");
    }

    #[test]
    fn a_pack_with_many_entries_is_read_until_its_budget_is_spent() {
        let dir = tempfile::tempdir().unwrap();
        let names: Vec<String> = (0..40).map(|i| format!("assets/myns/textures/item/t{i:02}.png")).collect();
        let padded = || {
            let mut bytes = solid(2, [1, 1, 1, 255]);
            bytes.resize(4 << 20, 0);
            bytes
        };
        let entries: Vec<(&str, Vec<u8>)> = names.iter().map(|n| (n.as_str(), padded())).collect();
        let art = Art::from_layers(Cursor::new(jar()), &[pack(dir.path(), "many.zip", &entries)]).unwrap();
        assert_eq!(art.textures.keys().filter(|k| k.starts_with("myns:")).count(), 24);
    }

    #[test]
    fn a_bomb_a_wide_picture_and_a_fake_picture_are_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let mut wide = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(RgbaImage::new(5000, 1)).write_to(&mut wide, image::ImageFormat::Png).unwrap();
        let path = pack(dir.path(), "bad.zip", &[
            ("assets/myns/textures/item/bomb.png", vec![0; (bounded::MAX_ENTRY + 1) as usize]),
            ("assets/myns/textures/gui/sprites/hud/wide.png", wide.into_inner()),
            ("assets/myns/textures/item/fake.png", b"GIF89a".to_vec()),
            ("assets/myns/textures/item/fine.png", solid(2, [1, 1, 1, 255])),
        ]);
        let art = Art::from_layers(Cursor::new(jar()), &[path]).unwrap();
        assert!(art.texture("myns:item/bomb").is_none() && art.texture("myns:item/fake").is_none());
        assert!(art.sprite("myns:hud/wide").is_none());
        assert!(art.texture("myns:item/fine").is_some());
    }
}
