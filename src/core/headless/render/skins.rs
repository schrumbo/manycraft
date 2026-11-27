//! Player skins fetched from the game's texture server, once per skin, in the background and kept on disk by texture
//! hash. A skin not here yet, or one that failed, draws as the default skin, so a picture never waits on the network.
//! Heads given by name or id are resolved through the session server, one request a second at most.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;
use uuid::Uuid;

use super::entity::Profile;
use super::figure::Sheet;

const HOST: &str = "textures.minecraft.net/texture/";
const MAX_SKINS: usize = 512;
const MAX_FETCHING: usize = 4;
const MAX_BYTES: u64 = 64 * 1024;
const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_ON_DISK: usize = 1000;
const MAX_RESOLVING: usize = 2;
const MAX_PROFILES: usize = 512;
const SESSION_GAP: Duration = Duration::from_millis(1100);
const RETRY_AFTER: Duration = Duration::from_secs(600);
const NAME_LOOKUP: &str = "https://api.minecraftservices.com/minecraft/profile/lookup/name/";

static NEXT_CALL: Mutex<Option<Instant>> = Mutex::new(None);

enum Who {
    Resolving,
    Known(String),
    Unknown(Instant),
}

enum Slot {
    Fetching,
    Ready(Arc<Sheet>),
    Failed,
}

/// Skins by texture hash, shared by every picture of a set of assets.
#[derive(Default)]
pub struct Skins {
    slots: Arc<Mutex<HashMap<String, Slot>>>,
    who: Arc<Mutex<HashMap<String, Who>>>,
    disk: Option<PathBuf>,
}

/// The texture hash of a skin address on the game's texture server, or `None` for any other address.
pub fn texture_hash(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let hash = rest.strip_prefix(HOST)?;
    (!hash.is_empty() && hash.len() <= 128 && hash.bytes().all(|b| b.is_ascii_hexdigit())).then_some(hash)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn is_name(name: &str) -> bool {
    (1..=16).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn who_key(profile: &Profile) -> Option<String> {
    match (&profile.id, &profile.name) {
        (Some(id), _) if !id.is_nil() => Some(format!("id:{}", id.simple())),
        (_, Some(name)) if is_name(name) => Some(format!("name:{}", name.to_ascii_lowercase())),
        _ => None,
    }
}

fn pace() {
    let at = {
        let mut next = lock(&NEXT_CALL);
        let at = next.map_or_else(Instant::now, |n| n.max(Instant::now()));
        *next = Some(at + SESSION_GAP);
        at
    };
    std::thread::sleep(at.saturating_duration_since(Instant::now()));
}

impl Skins {
    /// Skins that are also kept in the cache folder, so a texture is downloaded once.
    pub fn cached() -> Self {
        Self { disk: Some(crate::core::paths::data_dir().join("cache").join("textures")), ..Self::default() }
    }

    /// The skin `profile` wears when it is here; otherwise starts fetching or resolving it and returns `None`.
    pub fn head(&self, profile: &Profile) -> Option<Arc<Sheet>> {
        if let Some(url) = &profile.url {
            return self.get(url);
        }
        let key = who_key(profile)?;
        let mut who = lock(&self.who);
        match who.get(&key) {
            Some(Who::Known(hash)) => {
                let url = format!("https://{HOST}{hash}");
                drop(who);
                return self.get(&url);
            }
            Some(Who::Resolving) => return None,
            Some(Who::Unknown(at)) if at.elapsed() < RETRY_AFTER => return None,
            _ => {}
        }
        let resolving = who.values().filter(|w| matches!(w, Who::Resolving)).count();
        if who.len() >= MAX_PROFILES || resolving >= MAX_RESOLVING {
            return None;
        }
        who.insert(key.clone(), Who::Resolving);
        drop(who);
        let (slots, names, disk, profile) = (self.slots.clone(), self.who.clone(), self.disk.clone(), profile.clone());
        let spawned = std::thread::Builder::new().name("skin-profile".into()).spawn({
            let key = key.clone();
            move || {
                let found = resolve(&profile);
                let mut names = lock(&names);
                match found {
                    Some((hash, png, sheet)) => {
                        if let Some(dir) = &disk {
                            store(dir, &hash, &png);
                        }
                        lock(&slots).insert(hash.clone(), Slot::Ready(Arc::new(sheet)));
                        names.insert(key, Who::Known(hash));
                    }
                    None => {
                        names.insert(key, Who::Unknown(Instant::now()));
                    }
                }
            }
        });
        if spawned.is_err() {
            lock(&self.who).remove(&key);
        }
        None
    }

    /// Like [`Skins::head`], but waits up to `within` for the skin; for callers that draw once and are off the UI thread.
    pub fn wait(&self, profile: &Profile, within: Duration) -> Option<Arc<Sheet>> {
        let end = Instant::now() + within;
        loop {
            if let Some(sheet) = self.head(profile) {
                return Some(sheet);
            }
            if Instant::now() >= end || self.failed(profile) {
                return None;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn failed(&self, profile: &Profile) -> bool {
        if let Some(url) = &profile.url {
            return texture_hash(url).is_none_or(|h| matches!(lock(&self.slots).get(&h.to_ascii_lowercase()), Some(Slot::Failed)));
        }
        match who_key(profile) {
            None => true,
            Some(key) => match lock(&self.who).get(&key) {
                Some(Who::Unknown(at)) => at.elapsed() < RETRY_AFTER,
                Some(Who::Known(hash)) => matches!(lock(&self.slots).get(hash), Some(Slot::Failed)),
                _ => false,
            },
        }
    }

    /// The skin at `url` when it is here; otherwise starts fetching it and returns `None`.
    pub fn get(&self, url: &str) -> Option<Arc<Sheet>> {
        let hash = texture_hash(url)?.to_ascii_lowercase();
        let mut slots = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        match slots.get(&hash) {
            Some(Slot::Ready(sheet)) => return Some(sheet.clone()),
            Some(_) => return None,
            None => {}
        }
        let fetching = slots.values().filter(|s| matches!(s, Slot::Fetching)).count();
        if slots.len() >= MAX_SKINS || fetching >= MAX_FETCHING {
            return None;
        }
        slots.insert(hash.clone(), Slot::Fetching);
        drop(slots);
        let key = hash.clone();
        let slots = self.slots.clone();
        let disk = self.disk.clone();
        let spawned = std::thread::Builder::new().name("skin".into()).spawn(move || {
            let slot = fetch(&hash, disk.as_deref()).map_or(Slot::Failed, |s| Slot::Ready(Arc::new(s)));
            slots.lock().unwrap_or_else(|e| e.into_inner()).insert(hash, slot);
        });
        if spawned.is_err() {
            self.slots.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
        }
        None
    }
}

fn cached_path(dir: &Path, hash: &str) -> PathBuf {
    dir.join(format!("{hash}.png"))
}

fn store(dir: &Path, hash: &str, png: &[u8]) {
    if std::fs::create_dir_all(dir).is_err() || crate::core::net::write_atomic(&cached_path(dir, hash), png).is_err() {
        return;
    }
    prune(dir, MAX_ON_DISK);
}

/// Deletes the oldest tenth of the cached textures once more than `keep` are there.
fn prune(dir: &Path, keep: usize) {
    let Ok(read) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<_> = read.filter_map(Result::ok).filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path()))).collect();
    if files.len() <= keep {
        return;
    }
    files.sort();
    for (_, path) in files.into_iter().take(keep / 10 + 1) {
        let _ = std::fs::remove_file(path);
    }
}

fn fetch(hash: &str, disk: Option<&Path>) -> Option<Sheet> {
    if let Some(sheet) = disk.and_then(|dir| std::fs::read(cached_path(dir, hash)).ok()).and_then(|b| decode(&b)) {
        return Some(sheet);
    }
    let agent = crate::core::net::agent_within(TIMEOUT);
    let mut res = agent.get(&format!("https://{HOST}{hash}")).call().ok()?;
    let bytes = res.body_mut().with_config().limit(MAX_BYTES).read_to_vec().ok()?;
    let sheet = decode(&bytes)?;
    if let Some(dir) = disk {
        store(dir, hash, &bytes);
    }
    Some(sheet)
}

#[derive(Deserialize)]
struct Named {
    id: String,
}

fn resolve(profile: &Profile) -> Option<(String, Vec<u8>, Sheet)> {
    let agent = crate::core::net::agent_within(TIMEOUT);
    let id = match profile.id.filter(|id| !id.is_nil()) {
        Some(id) => id,
        None => {
            let name = profile.name.as_deref().filter(|n| is_name(n))?;
            pace();
            let named: Named = crate::core::net::get_json(&agent, &format!("{NAME_LOOKUP}{name}")).ok()?;
            Uuid::parse_str(&named.id).ok()?
        }
    };
    pace();
    let skin = crate::core::skins::profile_skin(&agent, id).ok()??;
    let sheet = decode(&skin.png)?;
    Some((skin.hash, skin.png, sheet))
}

/// A skin image as the game uses it: 64x64, with old 64x32 skins widened and the base layer made opaque.
fn decode(bytes: &[u8]) -> Option<Sheet> {
    let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Png).ok()?.into_rgba8();
    let (w, h) = image.dimensions();
    if w != 64 || (h != 64 && h != 32) {
        return None;
    }
    let mut px = vec![[0u8; 4]; 64 * 64];
    for (i, p) in image.pixels().enumerate() {
        px[i] = p.0;
    }
    if h == 32 {
        const COPIES: [(usize, usize, i32, i32, usize, usize); 12] = [
            (4, 16, 16, 32, 4, 4), (8, 16, 16, 32, 4, 4), (0, 20, 24, 32, 4, 12), (4, 20, 16, 32, 4, 12), (8, 20, 8, 32, 4, 12), (12, 20, 16, 32, 4, 12),
            (44, 16, -8, 32, 4, 4), (48, 16, -8, 32, 4, 4), (40, 20, 0, 32, 4, 12), (44, 20, -8, 32, 4, 12), (48, 20, -16, 32, 4, 12), (52, 20, -8, 32, 4, 12),
        ];
        for (x, y, dx, dy, cw, ch) in COPIES {
            for row in 0..ch {
                for col in 0..cw {
                    let from = (y + row) * 64 + x + col;
                    let to_x = (x as i32 + dx) as usize + cw - 1 - col;
                    let to = (y as i32 + dy) as usize * 64 + row * 64 + to_x;
                    px[to] = px[from];
                }
            }
        }
        opaque(&mut px, 0, 0, 32, 16);
        let hat: Vec<usize> = (0..32).flat_map(|y| (32..64).map(move |x| y * 64 + x)).collect();
        if hat.iter().all(|&i| px[i][3] >= 128) {
            for i in hat {
                px[i] = [0; 4];
            }
        }
        opaque(&mut px, 0, 16, 64, 32);
        opaque(&mut px, 16, 48, 48, 64);
    } else {
        opaque(&mut px, 0, 0, 32, 16);
        opaque(&mut px, 0, 16, 64, 32);
        opaque(&mut px, 16, 48, 48, 64);
    }
    Sheet::new(64, 64, &px)
}

fn opaque(px: &mut [[u8; 4]], x0: usize, y0: usize, x1: usize, y1: usize) {
    for y in y0..y1 {
        for x in x0..x1 {
            px[y * 64 + x][3] = 255;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_texture_server_addresses_are_fetched() {
        assert_eq!(texture_hash("http://textures.minecraft.net/texture/1a2B3c"), Some("1a2B3c"));
        assert_eq!(texture_hash("https://textures.minecraft.net/texture/abc"), Some("abc"));
        assert_eq!(texture_hash("https://textures.minecraft.net/texture/../x"), None);
        assert_eq!(texture_hash("https://evil.example/textures.minecraft.net/texture/abc"), None);
        assert_eq!(texture_hash("https://textures.minecraft.net.evil/texture/abc"), None);
        assert_eq!(texture_hash("https://textures.minecraft.net/texture/"), None);
        assert!(Skins::default().get("file:///etc/passwd").is_none());
    }

    fn png_of(fill: [u8; 4]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let image = image::RgbaImage::from_pixel(64, 64, image::Rgba(fill));
        image::DynamicImage::ImageRgba8(image).write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
        bytes
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("manycraft-skins-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_texture_already_on_disk_is_never_downloaded() {
        let dir = scratch("hit");
        std::fs::write(cached_path(&dir, "0a1b2c"), png_of([9, 8, 7, 255])).unwrap();
        let skins = Skins { disk: Some(dir.clone()), ..Skins::default() };
        let sheet = skins.wait(&Profile { url: Some("https://textures.minecraft.net/texture/0A1B2C".into()), ..Profile::default() }, Duration::from_secs(5)).expect("read from disk");
        assert_eq!(sheet.texture.levels[0][0][..3], [9, 8, 7]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_broken_file_on_disk_is_not_a_skin() {
        assert!(decode(b"not a png").is_none());
        assert!(decode(&png_of([1, 2, 3, 255])[..20]).is_none());
    }

    #[test]
    fn the_disk_keeps_a_bounded_number_of_textures_and_drops_the_oldest() {
        let dir = scratch("prune");
        for i in 0..12 {
            store(&dir, &format!("{i:02x}"), &png_of([i, 0, 0, 255]));
            std::thread::sleep(Duration::from_millis(15));
        }
        prune(&dir, 10);
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(Result::ok).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(left.len(), 10);
        assert!(!left.contains(&"00.png".to_owned()) && left.contains(&"0b.png".to_owned()));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn names_and_ids_are_checked_before_they_reach_a_url() {
        assert!(is_name("jeb_") && is_name("Notch") && !is_name("") && !is_name("a/b") && !is_name("seventeen_chars__") && !is_name("x y"));
        let named = |n: &str| Profile { name: Some(n.into()), ..Profile::default() };
        assert_eq!(who_key(&named("Notch")).as_deref(), Some("name:notch"));
        assert_eq!(who_key(&named("../x")), None);
        let id = Uuid::from_u128(1);
        assert_eq!(who_key(&Profile { id: Some(id), name: Some("x".into()), url: None }), Some(format!("id:{}", id.simple())));
        assert_eq!(who_key(&Profile::default()), None);
        assert!(Skins::default().head(&Profile { url: Some("https://evil.example/texture/ab".into()), ..Profile::default() }).is_none());
    }

    #[test]
    fn old_skins_get_their_left_limbs_mirrored_from_the_right() {
        let mut image = image::RgbaImage::new(64, 32);
        image.put_pixel(4, 20, image::Rgba([200, 10, 10, 255]));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image).write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
        let sheet = decode(&bytes).unwrap();
        let at = |x: usize, y: usize| sheet.texture.levels[0][y * 64 + x];
        assert_eq!(at(23, 52), [200, 10, 10, 255]);
        assert_eq!(at(40, 0)[3], 0);
        assert_eq!(at(1, 17)[3], 255);
    }
}
