//! The game's own block art, read once from the client jar: blockstates, block models, block textures and the biome
//! colour maps. Every account's pictures share one copy, loaded on the first picture and dropped after a minute unused.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use serde_json::Value;

use super::bounded::{self, Budget, Taken};
use super::figure::{Models, Sheet};
use super::font::{self, Font};
use super::layers::Cache;
use super::skins::Skins;
use super::super::serverpack::Cached;
use super::model::Source;

const IDLE: Duration = Duration::from_secs(60);
const SWEEP: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_secs(10);
/// The game version whose art and texts the manager reads.
pub const VERSION: &str = "26.3";

/// A square texture with its mip levels, RGBA, rows top down.
pub struct Texture {
    pub size: u32,
    pub levels: Vec<Vec<[u8; 4]>>,
}

/// How a texture's pixels mix with what lies behind them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Transparency {
    Opaque,
    Cutout,
    Translucent,
}

impl Texture {
    fn new(size: u32, pixels: Vec<[u8; 4]>) -> Self {
        let mut levels = vec![pixels];
        let mut side = size;
        while side > 1 && levels.len() < 5 {
            let prev = levels.last().expect("level");
            let half = side / 2;
            let mut next = Vec::with_capacity((half * half) as usize);
            for y in 0..half {
                for x in 0..half {
                    let at = |dx: u32, dy: u32| prev[((y * 2 + dy) * side + x * 2 + dx) as usize];
                    let four = [at(0, 0), at(1, 0), at(0, 1), at(1, 1)];
                    let alpha: u32 = four.iter().map(|p| u32::from(p[3])).sum();
                    let mut px = [0u8; 4];
                    for c in 0..3 {
                        let sum: u32 = four.iter().map(|p| u32::from(p[c]) * u32::from(p[3])).sum();
                        px[c] = if alpha == 0 { (four.iter().map(|p| u32::from(p[c])).sum::<u32>() / 4) as u8 } else { (sum / alpha) as u8 };
                    }
                    px[3] = (alpha / 4) as u8;
                    next.push(px);
                }
            }
            levels.push(next);
            side = half;
        }
        Self { size, levels }
    }

    /// How the pixels inside the rectangle `lo..hi` (texture space, 0..1) mix, as the game decides per face.
    pub fn transparency(&self, lo: [f32; 2], hi: [f32; 2]) -> Transparency {
        let s = self.size as f32;
        let (x0, y0) = ((lo[0] * s).floor().max(0.0) as u32, (lo[1] * s).floor().max(0.0) as u32);
        let (x1, y1) = (((hi[0] * s).ceil() as u32).min(self.size), ((hi[1] * s).ceil() as u32).min(self.size));
        let mut found = Transparency::Opaque;
        for y in y0..y1.max(y0 + 1).min(self.size) {
            for x in x0..x1.max(x0 + 1).min(self.size) {
                match self.levels[0][(y * self.size + x) as usize][3] {
                    255 => {}
                    0 => found = found.max(Transparency::Cutout),
                    _ => return Transparency::Translucent,
                }
            }
        }
        found
    }

    /// The colour at `(u, v)` (clamped to the edges), blended between the four nearest texels.
    pub fn smooth(&self, u: f32, v: f32) -> [f32; 4] {
        let s = self.size as f32;
        let (x, y) = ((u * s - 0.5).clamp(0.0, s - 1.0), (v * s - 0.5).clamp(0.0, s - 1.0));
        let (x0, y0) = (x.floor() as u32, y.floor() as u32);
        let (x1, y1) = ((x0 + 1).min(self.size - 1), (y0 + 1).min(self.size - 1));
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let at = |x: u32, y: u32| self.levels[0][(y * self.size + x) as usize].map(|c| f32::from(c) / 255.0);
        let (a, b, c, d) = (at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1));
        [0, 1, 2, 3].map(|i| (a[i] + (b[i] - a[i]) * fx) * (1.0 - fy) + (c[i] + (d[i] - c[i]) * fx) * fy)
    }

    /// The texel at `(u, v)` (repeating) on mip `level`.
    #[inline]
    pub fn sample(&self, u: f32, v: f32, level: usize) -> [u8; 4] {
        let level = level.min(self.levels.len() - 1);
        let side = (self.size >> level).max(1) as i32;
        let x = ((u * side as f32).floor() as i32).rem_euclid(side);
        let y = ((v * side as f32).floor() as i32).rem_euclid(side);
        self.levels[level][(y * side + x) as usize]
    }
}

const MOON: [&str; 8] = ["/full_moon", "/waning_gibbous", "/third_quarter", "/waning_crescent", "/new_moon", "/waxing_crescent", "/first_quarter", "/waxing_gibbous"];

/// The art one picture needs.
pub struct Assets {
    blockstates: HashMap<String, Value>,
    models: HashMap<String, Value>,
    textures: Vec<Texture>,
    names: HashMap<String, u32>,
    pub(super) grass: Option<Texture>,
    pub(super) foliage: Option<Texture>,
    pub(super) dry_foliage: Option<Texture>,
    pub(super) sun: Option<Texture>,
    pub(super) end_sky: Option<Texture>,
    pub(super) moon: [Option<Texture>; 8],
    pub(super) vignette: Option<Texture>,
    pub(super) figures: Models,
    pngs: HashMap<String, Vec<u8>>,
    sheets: Mutex<HashMap<String, Option<Arc<Sheet>>>>,
    data: HashMap<String, Value>,
    /// Player skins fetched for these pictures.
    pub(super) skins: Skins,
    /// The default font, for name tags and text displays.
    pub(super) font: Option<Font>,
}

impl Source for Assets {
    fn blockstate(&self, name: &str) -> Option<&Value> {
        self.blockstates.get(name)
    }

    fn model(&self, path: &str) -> Option<&Value> {
        self.models.get(path)
    }
}

fn texture(bytes: &[u8], square: bool) -> Option<Texture> {
    let image = bounded::decode(bytes)?;
    let (w, h) = image.dimensions();
    let side = if square { w.min(h) } else { w };
    if side == 0 || !square && w != h {
        return None;
    }
    let pixels = (0..side * side).map(|i| image.get_pixel(i % side, i / side).0).collect();
    Some(Texture::new(side, pixels))
}

impl Assets {
    /// Reads what pictures need from a client jar.
    pub fn from_jar(reader: impl Read + Seek) -> Result<Self> {
        Self::from_layers(reader, &[])
    }

    /// Reads a client jar and layers the resource packs at `packs` over it, later packs over earlier ones. A pack that cannot be read is skipped.
    pub fn from_layers(reader: impl Read + Seek, packs: &[PathBuf]) -> Result<Self> {
        let mut assets = Assets { blockstates: HashMap::new(), models: HashMap::new(), textures: Vec::new(), names: HashMap::new(), grass: None, foliage: None, dry_foliage: None, sun: None, end_sky: None, moon: Default::default(), vignette: None, figures: Models::load()?, pngs: HashMap::new(), sheets: Mutex::default(), data: HashMap::new(), skins: Skins::cached(), font: None };
        let mut fonts: HashMap<String, Vec<Vec<u8>>> = HashMap::new();
        assets.absorb(zip::ZipArchive::new(reader).context("not a jar")?, &mut fonts, false)?;
        for path in packs {
            let read = std::fs::File::open(path).map_err(anyhow::Error::from).and_then(|f| zip::ZipArchive::new(std::io::BufReader::new(f)).map_err(anyhow::Error::from));
            if let Err(e) = read.and_then(|zip| assets.absorb(zip, &mut fonts, true)) {
                eprintln!("server pack not used: {e:#}");
            }
        }
        anyhow::ensure!(!assets.blockstates.is_empty() && !assets.textures.is_empty(), "the jar has no block art");
        assets.font = Font::load(|p| fonts.get(p).cloned().unwrap_or_default());
        Ok(assets)
    }

    fn absorb<R: Read + Seek>(&mut self, mut zip: zip::ZipArchive<R>, fonts: &mut HashMap<String, Vec<Vec<u8>>>, pack: bool) -> Result<()> {
        let assets = self;
        let mut budget = if pack { Budget::pack() } else { Budget::jar() };
        let mut bytes = Vec::new();
        let mut defs: Vec<Value> = Vec::new();
        let mut own: HashSet<String> = HashSet::new();
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i)?;
            let Some(name) = entry.name().ok().map(|n| n.to_string()) else { continue };
            if !pack
                && let Some(key) = name.strip_prefix("data/minecraft/").and_then(|p| p.strip_suffix(".json")).filter(|p| p.split('/').next().is_some_and(|dir| dir.ends_with("_variant")))
            {
                match budget.take(entry.size(), &mut entry, &mut bytes)? {
                    Taken::Read => {
                        if let Ok(v) = serde_json::from_slice(&bytes) {
                            assets.data.insert(key.to_string(), v);
                        }
                    }
                    Taken::Skipped => {}
                    Taken::Spent => break,
                }
                continue;
            }
            let Some((ns, path)) = name.strip_prefix("assets/").and_then(|p| p.split_once('/')) else { continue };
            let vanilla = ns == "minecraft";
            if (!pack && !vanilla) || ns.is_empty() {
                continue;
            }
            let path = path.to_string();
            let q = |n: &str| if vanilla { n.to_string() } else { format!("{ns}:{n}") };
            if path.ends_with(".png.mcmeta") && path.starts_with("textures/entity/") {
                match budget.take(entry.size(), &mut entry, &mut bytes)? {
                    Taken::Read => {}
                    Taken::Skipped => continue,
                    Taken::Spent => break,
                }
                if let Ok(v) = serde_json::from_slice(&bytes) {
                    assets.data.insert(q(&(path.trim_end_matches(".png.mcmeta").trim_start_matches("textures/").to_string() + ".mcmeta")), v);
                }
                continue;
            }
            let png = path.ends_with(".png");
            let extra = pack && png && path.starts_with("textures/") && !["block/", "colormap/", "environment/", "font/", "gui/", "particle/"].iter().any(|d| path.starts_with(&format!("textures/{d}"))) && path != "textures/misc/vignette.png";
            let sheet = ((path.starts_with("textures/entity/") || path.starts_with("textures/item/") || path.starts_with("textures/trims/") || path == "textures/misc/shadow.png" || path.starts_with("textures/map/")) && png) || extra;
            let font = (path.starts_with("font/") || path.starts_with("textures/font/")) && (path.ends_with(".json") || png);
            let wanted = sheet || font || path.starts_with("blockstates/") || path.starts_with("models/block/") || path.starts_with("models/item/") || path.starts_with("items/") || path.starts_with("equipment/") || path.starts_with("textures/block/") || path.starts_with("textures/colormap/") || path.starts_with("textures/environment/") || path == "textures/misc/vignette.png" || (pack && path.starts_with("models/"));
            if !wanted {
                continue;
            }
            match budget.take(entry.size(), &mut entry, &mut bytes)? {
                Taken::Read => {}
                Taken::Skipped => continue,
                Taken::Spent => break,
            }
            if (png || font && !path.ends_with(".json")) && !bounded::is_png(&bytes) {
                continue;
            }
            if font {
                if path.ends_with(".json") && let Ok(def) = serde_json::from_slice::<Value>(&bytes) {
                    defs.push(def);
                }
                let key = q(&path);
                own.insert(key.clone());
                fonts.entry(key).or_default().insert(0, std::mem::take(&mut bytes));
                continue;
            }
            if sheet {
                let key = path.strip_prefix("textures/").and_then(|p| p.strip_suffix(".png")).unwrap_or(&path);
                assets.pngs.insert(q(key), std::mem::take(&mut bytes));
                continue;
            }
            if let Some(key) = path.strip_prefix("items/").or_else(|| path.strip_prefix("equipment/").map(|_| path.as_str())).and_then(|p| p.strip_suffix(".json")) {
                if let Ok(v) = serde_json::from_slice(&bytes) {
                    assets.data.insert(q(key), v);
                }
            } else if let Some(name) = path.strip_prefix("blockstates/").and_then(|p| p.strip_suffix(".json")) {
                if let Ok(v) = serde_json::from_slice(&bytes) {
                    assets.blockstates.insert(q(name), v);
                }
            } else if let Some(name) = path.strip_prefix("models/").and_then(|p| p.strip_suffix(".json")) {
                if let Ok(v) = serde_json::from_slice(&bytes) {
                    assets.models.insert(q(name), v);
                }
            } else if let Some(name) = path.strip_prefix("textures/").and_then(|p| p.strip_suffix(".png")) {
                match name {
                    "colormap/grass" if vanilla => assets.grass = texture(&bytes, false),
                    "colormap/foliage" if vanilla => assets.foliage = texture(&bytes, false),
                    "colormap/dry_foliage" if vanilla => assets.dry_foliage = texture(&bytes, false),
                    "environment/celestial/sun" if vanilla => assets.sun = texture(&bytes, true),
                    "environment/end_sky" if vanilla => assets.end_sky = texture(&bytes, true),
                    "misc/vignette" if vanilla => assets.vignette = texture(&bytes, true),
                    _ if vanilla && name.starts_with("environment/celestial/moon/") => {
                        if let Some(phase) = MOON.iter().position(|p| name.ends_with(p)) {
                            assets.moon[phase] = texture(&bytes, true);
                        }
                    }
                    _ if name.starts_with("block/") => {
                        if let Some(t) = texture(&bytes, true) {
                            if !budget.spend(t.levels[0].len() as u64 * 4) {
                                break;
                            }
                            assets.names.insert(q(name), assets.textures.len() as u32);
                            assets.textures.push(t);
                        }
                    }
                    _ => {}
                }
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
                            fonts.entry(key).or_default().insert(0, std::mem::take(&mut bytes));
                        }
                        Ok(Taken::Spent) => break,
                        _ => {}
                    }
                }
            }
        }
        Ok(())
    }

    /// Reads a client jar file.
    pub fn open(path: &Path) -> Result<Self> {
        let file = std::fs::File::open(path).with_context(|| format!("cannot open {}", path.display()))?;
        Self::from_jar(std::io::BufReader::new(file))
    }

    /// The id of texture `name` (`block/stone`).
    pub fn texture_id(&self, name: &str) -> Option<u32> {
        self.names.get(name).copied()
    }

    pub fn texture(&self, id: u32) -> &Texture {
        &self.textures[id as usize]
    }

    /// The model sheet `path` (`entity/cow/cow`, `item/stick`), decoded on first use.
    pub fn sheet(&self, path: &str) -> Option<Arc<Sheet>> {
        let mut sheets = self.sheets.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(found) = sheets.get(path) {
            return found.clone();
        }
        let bytes = self.pngs.get(path)?;
        let decoded = Sheet::png(bytes).map(Arc::new);
        sheets.insert(path.to_string(), decoded.clone());
        decoded
    }

    /// A data file by path without extension: an item definition (`diamond_sword`), an equipment asset
    /// (`equipment/iron`) or a mob variant (`cow_variant/temperate`).
    pub fn data(&self, key: &str) -> Option<&Value> {
        self.data.get(key)
    }
}

enum Slot {
    Empty,
    Loading,
    Ready { assets: Arc<Assets>, used: Instant },
    Failed { at: Instant, error: String },
}

static SLOT: Mutex<Slot> = Mutex::new(Slot::Empty);
static SETTLED: Condvar = Condvar::new();

fn slot() -> MutexGuard<'static, Slot> {
    SLOT.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Loading;

impl Drop for Loading {
    fn drop(&mut self) {
        let mut slot = slot();
        if matches!(*slot, Slot::Loading) {
            *slot = Slot::Empty;
        }
        SETTLED.notify_all();
    }
}

/// The shared art, loaded from the 26.3 client jar on first use (fetching the jar into the shared versions folder if
/// needed) and dropped after a minute without a picture. One caller loads while the others wait; after a failed load
/// every caller gets that error for ten seconds instead of trying again.
pub fn shared() -> Result<Arc<Assets>> {
    let mut guard = slot();
    loop {
        match &mut *guard {
            Slot::Ready { assets, used } => {
                *used = Instant::now();
                return Ok(Arc::clone(assets));
            }
            Slot::Loading => guard = SETTLED.wait(guard).unwrap_or_else(PoisonError::into_inner),
            Slot::Failed { at, error } if at.elapsed() < RETRY => return Err(anyhow!("{error}")),
            _ => break,
        }
    }
    *guard = Slot::Loading;
    drop(guard);
    let loading = Loading;
    let loaded = crate::core::install::with_client_jar(VERSION, Assets::open).map(Arc::new);
    let mut guard = slot();
    *guard = match &loaded {
        Ok(assets) => Slot::Ready { assets: Arc::clone(assets), used: Instant::now() },
        Err(e) => Slot::Failed { at: Instant::now(), error: format!("{e:#}") },
    };
    drop(guard);
    drop(loading);
    if loaded.is_ok() {
        let sweeper = std::thread::Builder::new().name("render-assets".into()).spawn(|| {
            loop {
                std::thread::sleep(SWEEP);
                let mut slot = slot();
                match &*slot {
                    Slot::Ready { used, .. } if used.elapsed() < IDLE => {}
                    Slot::Ready { .. } => {
                        *slot = Slot::Empty;
                        return;
                    }
                    _ => return,
                }
            }
        });
        if sweeper.is_err() {
            *slot() = Slot::Empty;
        }
    }
    loaded
}

static LAYERED: Cache<Assets> = Cache::new();

/// The shared art with the server packs `packs` layered over it, in push order; one copy per list of packs, dropped after a minute
/// without a picture. Plain [`shared`] art when there are none or a pack list cannot be built.
pub fn layered(packs: &[Cached]) -> Result<Arc<Assets>> {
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
        Assets::from_layers(std::io::BufReader::new(file), &paths)
    });
    let assets = match built {
        Ok(assets) => Arc::new(assets),
        Err(e) => {
            eprintln!("server packs not layered: {e:#}");
            shared()?
        }
    };
    LAYERED.put(key, Arc::clone(&assets));
    Ok(assets)
}

#[cfg(test)]
pub(super) mod fixtures {
    use std::io::{Cursor, Write};

    pub fn png(color: [u8; 4]) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(2, 2, image::Rgba(color))).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    pub fn zip(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    pub fn jar() -> Vec<u8> {
        zip(&[
            ("assets/minecraft/blockstates/stone.json", br#"{"variants":{"":{"model":"block/stone"}}}"#.to_vec()),
            ("assets/minecraft/models/block/stone.json", br#"{"textures":{"all":"block/stone"}}"#.to_vec()),
            ("assets/minecraft/textures/block/stone.png", png([255, 0, 0, 255])),
            ("assets/minecraft/textures/item/stick.png", png([1, 1, 1, 255])),
            ("assets/minecraft/items/stick.json", br#"{"model":{"type":"minecraft:model","model":"minecraft:item/stick"}}"#.to_vec()),
            ("assets/minecraft/models/item/stick.json", br#"{"parent":"builtin/generated","textures":{"layer0":"minecraft:item/stick"}}"#.to_vec()),
            ("assets/other/textures/item/ignored.png", png([9, 9, 9, 255])),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::{jar, png, zip};
    use super::*;
    use std::io::Cursor;

    fn pack(dir: &Path, name: &str, entries: &[(&str, Vec<u8>)]) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, zip(entries)).unwrap();
        path
    }

    fn first_pixel(a: &Assets, name: &str) -> [u8; 4] {
        a.texture(a.texture_id(name).unwrap()).levels[0][0]
    }

    #[test]
    fn a_pack_retextures_blocks_adds_models_and_namespaces_and_later_packs_win() {
        let dir = tempfile::tempdir().unwrap();
        let first = pack(dir.path(), "a.zip", &[
            ("assets/minecraft/textures/block/stone.png", png([0, 0, 255, 255])),
            ("assets/minecraft/models/item/custom.json", br#"{"parent":"builtin/generated","textures":{"layer0":"myns:item/sword"}}"#.to_vec()),
            ("assets/myns/textures/item/sword.png", png([5, 6, 7, 255])),
            ("assets/myns/textures/block/glow.png", png([8, 8, 8, 255])),
            ("assets/myns/items/sword.json", br#"{"model":{"type":"minecraft:model","model":"myns:item/sword"}}"#.to_vec()),
        ]);
        let second = pack(dir.path(), "b.zip", &[("assets/minecraft/textures/block/stone.png", png([0, 255, 0, 255]))]);
        let plain = Assets::from_layers(Cursor::new(jar()), &[]).unwrap();
        assert_eq!(first_pixel(&plain, "block/stone"), [255, 0, 0, 255]);
        assert!(plain.sheet("other:item/ignored").is_none(), "a jar has no namespaces but its own");
        let one = Assets::from_layers(Cursor::new(jar()), std::slice::from_ref(&first)).unwrap();
        assert_eq!(first_pixel(&one, "block/stone"), [0, 0, 255, 255]);
        assert_eq!(one.sheet("myns:item/sword").unwrap().texture.levels[0][0], [5, 6, 7, 255]);
        assert!(one.texture_id("myns:block/glow").is_some());
        assert!(one.model("item/custom").is_some());
        assert!(one.data("myns:sword").is_some());
        assert!(one.sheet("item/stick").is_some(), "what the pack does not touch stays the game's");
        let both = Assets::from_layers(Cursor::new(jar()), &[first, second]).unwrap();
        assert_eq!(first_pixel(&both, "block/stone"), [0, 255, 0, 255]);
    }

    #[test]
    fn a_pack_that_is_not_a_zip_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("bad.zip");
        std::fs::write(&bad, b"not a zip").unwrap();
        let assets = Assets::from_layers(Cursor::new(jar()), &[bad, dir.path().join("missing.zip")]).unwrap();
        assert_eq!(first_pixel(&assets, "block/stone"), [255, 0, 0, 255]);
    }

    fn solid8(color: [u8; 4]) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(8, 8, image::Rgba(color))).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn a_pack_adds_its_glyphs_in_front_of_the_games_font_and_finds_sheets_anywhere_in_its_namespaces() {
        let base = zip(&[
            ("assets/minecraft/blockstates/stone.json", br#"{}"#.to_vec()),
            ("assets/minecraft/textures/block/stone.png", png([255, 0, 0, 255])),
            ("assets/minecraft/font/default.json", br#"{"providers":[{"type":"bitmap","file":"minecraft:font/ascii.png","ascent":7,"height":8,"chars":["A"]}]}"#.to_vec()),
            ("assets/minecraft/textures/font/ascii.png", solid8([255, 255, 255, 255])),
        ]);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.zip");
        std::fs::write(&path, zip(&[
            ("assets/minecraft/font/default.json", br#"{"providers":[{"type":"bitmap","file":"myns:gui/glyph.png","ascent":7,"height":8,"chars":["\ue000"]},{"type":"bitmap","file":"minecraft:font/ascii.png","ascent":7,"height":8,"chars":["B"]}]}"#.to_vec()),
            ("assets/myns/textures/gui/glyph.png", solid8([1, 2, 3, 255])),
        ])).unwrap();
        let plain = Assets::from_layers(Cursor::new(base.clone()), &[]).unwrap();
        let plain = plain.font.as_ref().unwrap();
        assert_eq!((plain.text_width("A"), plain.text_width("\u{e000}")), (9, 6), "an unknown glyph has the fallback width");
        let layered = Assets::from_layers(Cursor::new(base), &[path]).unwrap();
        let font = layered.font.as_ref().unwrap();
        assert_eq!((font.text_width("A"), font.text_width("\u{e000}"), font.text_width("B")), (9, 9, 9), "the game's glyphs stay and the pack's come with theirs");
    }

    fn half8() -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_fn(8, 8, |x, _| image::Rgba(if x < 4 { [9, 9, 9, 255] } else { [0; 4] }))).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn wide(w: u32) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(image::RgbaImage::new(w, 1)).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn padded(size: usize) -> Vec<u8> {
        let mut bytes = png([1, 1, 1, 255]);
        bytes.resize(size, 0);
        bytes
    }

    #[test]
    fn a_pack_entry_that_declares_more_than_the_cap_is_skipped_whatever_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let bomb = vec![0u8; (bounded::MAX_ENTRY + 1) as usize];
        let path = pack(dir.path(), "bomb.zip", &[
            ("assets/myns/textures/entity/bomb.png.mcmeta", bomb),
            ("assets/myns/textures/entity/bomb.png", padded(bounded::MAX_ENTRY as usize + 1)),
            ("assets/myns/items/ok.json", br#"{"model":{"type":"minecraft:model","model":"myns:item/ok"}}"#.to_vec()),
        ]);
        let assets = Assets::from_layers(Cursor::new(jar()), &[path]).unwrap();
        assert!(assets.data("myns:entity/bomb.mcmeta").is_none() && assets.sheet("myns:entity/bomb").is_none());
        assert!(assets.data("myns:ok").is_some(), "the entries around it still count");
    }

    #[test]
    fn a_pack_with_many_entries_is_read_until_its_budget_is_spent() {
        let dir = tempfile::tempdir().unwrap();
        let names: Vec<String> = (0..40).map(|i| format!("assets/myns/textures/entity/e{i:02}.png")).collect();
        let mut entries: Vec<(&str, Vec<u8>)> = names.iter().map(|n| (n.as_str(), padded(4 << 20))).collect();
        entries.push(("assets/myns/textures/block/late.png", png([4, 4, 4, 255])));
        let path = pack(dir.path(), "many.zip", &entries);
        let assets = Assets::from_layers(Cursor::new(jar()), &[path]).unwrap();
        assert_eq!(assets.pngs.keys().filter(|k| k.starts_with("myns:")).count(), 24);
        assert!(assets.pngs.contains_key("myns:entity/e23") && !assets.pngs.contains_key("myns:entity/e24"));
        assert!(assets.texture_id("myns:block/late").is_none(), "nothing after the budget is read");
        assert_eq!(first_pixel(&assets, "block/stone"), [255, 0, 0, 255], "the game's art is not under the pack's budget");
    }

    #[test]
    fn pictures_above_the_size_limit_and_files_that_are_not_pictures_are_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let path = pack(dir.path(), "big.zip", &[
            ("assets/myns/textures/block/wide.png", wide(5000)),
            ("assets/myns/textures/block/fine.png", png([3, 3, 3, 255])),
            ("assets/myns/textures/entity/wide.png", wide(5000)),
            ("assets/myns/textures/entity/fake.png", b"GIF89a".to_vec()),
        ]);
        let assets = Assets::from_layers(Cursor::new(jar()), &[path]).unwrap();
        assert!(assets.texture_id("myns:block/wide").is_none());
        assert!(assets.texture_id("myns:block/fine").is_some());
        assert!(assets.sheet("myns:entity/wide").is_none());
        assert!(!assets.pngs.contains_key("myns:entity/fake"));
    }

    #[test]
    fn a_later_pack_wins_a_font_sheet_that_lies_outside_font() {
        let base = zip(&[
            ("assets/minecraft/blockstates/stone.json", br#"{}"#.to_vec()),
            ("assets/minecraft/textures/block/stone.png", png([255, 0, 0, 255])),
            ("assets/minecraft/font/default.json", br#"{"providers":[{"type":"bitmap","file":"minecraft:font/ascii.png","ascent":7,"height":8,"chars":["A"]}]}"#.to_vec()),
            ("assets/minecraft/textures/font/ascii.png", solid8([255, 255, 255, 255])),
        ]);
        let dir = tempfile::tempdir().unwrap();
        let first = pack(dir.path(), "a.zip", &[
            ("assets/minecraft/font/default.json", br#"{"providers":[{"type":"bitmap","file":"myns:gui/glyph.png","ascent":7,"height":8,"chars":["\ue000"]}]}"#.to_vec()),
            ("assets/myns/textures/gui/glyph.png", solid8([1, 2, 3, 255])),
        ]);
        let second = pack(dir.path(), "b.zip", &[
            ("assets/minecraft/font/default.json", br#"{"providers":[{"type":"bitmap","file":"myns:gui/glyph.png","ascent":7,"height":8,"chars":["\ue001"]}]}"#.to_vec()),
            ("assets/myns/textures/gui/glyph.png", half8()),
        ]);
        let one = Assets::from_layers(Cursor::new(base.clone()), std::slice::from_ref(&first)).unwrap();
        assert_eq!(one.font.as_ref().unwrap().text_width("\u{e000}"), 9);
        let both = Assets::from_layers(Cursor::new(base), &[first, second]).unwrap();
        let font = both.font.as_ref().unwrap();
        assert_eq!((font.text_width("\u{e000}"), font.text_width("\u{e001}")), (5, 5), "both glyphs are cut from the later pack's sheet");
    }
}
