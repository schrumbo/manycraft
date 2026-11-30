//! Heads of Microsoft accounts' skins as small PNGs in the cache folder, and the skin a profile wears on the session server.

use std::io::Cursor;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use image::{ImageFormat, Rgba, RgbaImage};
use serde::Deserialize;
use uuid::Uuid;

use super::account::{Account, AccountKind};
use super::skin_change::Model;
use super::{net, paths};

const SESSION_PROFILE: &str = "https://sessionserver.mojang.com/session/minecraft/profile/";
const TEXTURE_HOST: &str = "textures.minecraft.net";
const MAX_SKIN: u64 = 256 << 10;
const SCALE: u32 = 8;

/// The cached head PNG of `account`'s own skin, read from disk only; `None` for offline accounts and before the first fetch.
pub fn own_head(account: &Account) -> Option<PathBuf> {
    own_head_in(&paths::data_dir().join("cache").join("skins"), account)
}

fn own_head_in(dir: &Path, account: &Account) -> Option<PathBuf> {
    if account.kind != AccountKind::Microsoft {
        return None;
    }
    let hash = std::fs::read_to_string(dir.join(format!("{}.skin", account.id.simple()))).ok()?;
    let hash = hash.trim();
    valid_hash(hash).then(|| dir.join(format!("head-{hash}.png"))).filter(|p| p.is_file())
}

/// Shows `skin`, the PNG with texture id `hash` that `account` now wears, as its head right away.
pub fn adopt(account: &Account, hash: &str, skin: &[u8]) -> Result<()> {
    adopt_in(&paths::data_dir().join("cache").join("skins"), account, hash, skin)
}

fn adopt_in(dir: &Path, account: &Account, hash: &str, skin: &[u8]) -> Result<()> {
    if !valid_hash(hash) {
        bail!("invalid texture id");
    }
    store_head(dir, &dir.join(format!("{}.skin", account.id.simple())), hash, skin)?;
    Ok(())
}

fn store_head(dir: &Path, index: &Path, hash: &str, skin: &[u8]) -> Result<PathBuf> {
    let path = dir.join(format!("head-{hash}.png"));
    if !path.is_file() {
        let decoded = image::load_from_memory_with_format(skin, ImageFormat::Png).context("the skin is not a PNG")?.to_rgba8();
        let face = face(&decoded).context("the skin has an unexpected size")?;
        std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
        net::write_atomic(&path, &png(&scaled(&face))?)?;
    }
    std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    net::write_atomic(index, hash.as_bytes())?;
    Ok(path)
}

#[derive(Deserialize)]
struct Profile {
    #[serde(default)]
    properties: Vec<Property>,
}

#[derive(Deserialize)]
struct Property {
    name: String,
    value: String,
}

#[derive(Deserialize)]
struct Textures {
    textures: TextureSet,
}

#[derive(Deserialize)]
struct TextureSet {
    #[serde(rename = "SKIN")]
    skin: Option<Skin>,
}

#[derive(Deserialize)]
struct Skin {
    url: String,
    #[serde(default)]
    metadata: Option<SkinMeta>,
}

#[derive(Deserialize)]
struct SkinMeta {
    model: Option<String>,
}

fn valid_hash(hash: &str) -> bool {
    !hash.is_empty() && hash.len() <= 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The texture id and arm model of the skin the session server names, only when it lives on Mojang's texture host.
fn skin_texture(profile: &Profile) -> Option<(String, Model)> {
    let value = &profile.properties.iter().find(|p| p.name == "textures")?.value;
    let json = base64_decode(value)?;
    let textures: Textures = serde_json::from_slice(&json).ok()?;
    let skin = textures.textures.skin?;
    let rest = skin.url.strip_prefix("https://").or_else(|| skin.url.strip_prefix("http://"))?;
    let (host, path) = rest.split_once('/')?;
    let hash = path.strip_prefix("texture/")?;
    let model = if skin.metadata.and_then(|m| m.model).as_deref() == Some("slim") { Model::Slim } else { Model::Classic };
    (host == TEXTURE_HOST && valid_hash(hash)).then(|| (hash.to_ascii_lowercase(), model))
}

/// The skin a player wears, as the session server names it.
pub struct ProfileSkin {
    pub png: Vec<u8>,
    pub hash: String,
    pub model: Model,
}

/// Downloads the skin the profile `id` wears from Mojang's session and texture servers; `None` when the profile wears none of its own.
pub fn profile_skin(agent: &ureq::Agent, id: Uuid) -> Result<Option<ProfileSkin>> {
    let profile: Profile = net::get_json(agent, &format!("{SESSION_PROFILE}{}", id.simple()))?;
    let Some((hash, model)) = skin_texture(&profile) else { return Ok(None) };
    let url = format!("https://{TEXTURE_HOST}/texture/{hash}");
    let mut reply = agent.get(&url).call().context("cannot load the skin")?;
    let png = reply.body_mut().with_config().limit(MAX_SKIN).read_to_vec().context("cannot read the skin")?;
    Ok(Some(ProfileSkin { png, hash, model }))
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut bits, mut have) = (0u32, 0u32);
    for b in text.bytes().filter(|b| *b != b'=' && !b.is_ascii_whitespace()) {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        bits = bits << 6 | u32::from(v);
        have += 6;
        if have >= 8 {
            have -= 8;
            out.push((bits >> have) as u8);
            bits &= (1 << have) - 1;
        }
    }
    Some(out)
}

/// The face of a skin with its hat layer on top, 8 × 8 pixels; `None` for an image that is not a skin.
fn face(skin: &RgbaImage) -> Option<RgbaImage> {
    if skin.width() < 64 || skin.height() < 16 {
        return None;
    }
    let mut out = RgbaImage::new(8, 8);
    for y in 0..8 {
        for x in 0..8 {
            let base = skin.get_pixel(8 + x, 8 + y).0;
            let hat = skin.get_pixel(40 + x, 8 + y).0;
            let a = u32::from(hat[3]);
            let mix = |i: usize| ((u32::from(hat[i]) * a + u32::from(base[i]) * (255 - a)) / 255) as u8;
            out.put_pixel(x, y, Rgba([mix(0), mix(1), mix(2), 255]));
        }
    }
    Some(out)
}

fn scaled(face: &RgbaImage) -> RgbaImage {
    RgbaImage::from_fn(face.width() * SCALE, face.height() * SCALE, |x, y| *face.get_pixel(x / SCALE, y / SCALE))
}

fn png(image: &RgbaImage) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    image.write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png).context("cannot encode the head")?;
    if bytes.is_empty() {
        bail!("empty head image");
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn microsoft(n: u128) -> Account {
        Account { id: Uuid::from_u128(n), name: format!("P{n}"), kind: AccountKind::Microsoft, proxy: None, color: None }
    }

    fn skin_png(face: [u8; 4], hat: [u8; 4]) -> Vec<u8> {
        let mut skin = RgbaImage::new(64, 64);
        for y in 0..8 {
            for x in 0..8 {
                skin.put_pixel(8 + x, 8 + y, Rgba(face));
                skin.put_pixel(40 + x, 8 + y, Rgba(hat));
            }
        }
        png(&skin).unwrap()
    }

    #[test]
    fn the_face_shows_the_hat_where_it_is_opaque() {
        let mut skin = RgbaImage::from_pixel(64, 64, Rgba([10, 20, 30, 255]));
        skin.put_pixel(40, 8, Rgba([200, 0, 0, 255]));
        skin.put_pixel(41, 8, Rgba([0, 0, 0, 0]));
        let face = face(&skin).unwrap();
        assert_eq!(face.get_pixel(0, 0).0, [200, 0, 0, 255]);
        assert_eq!(face.get_pixel(1, 0).0, [10, 20, 30, 255]);
        assert!(super::face(&RgbaImage::new(32, 8)).is_none());
    }

    #[test]
    fn a_session_profile_names_the_skin_only_on_mojangs_host() {
        let profile = |url: &str| {
            let json = format!(r#"{{"textures":{{"SKIN":{{"url":"{url}"}}}}}}"#);
            let table = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let mut text = String::new();
            for chunk in json.as_bytes().chunks(3) {
                let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
                for i in 0..=chunk.len() {
                    text.push(table[(n >> (18 - 6 * i) & 63) as usize] as char);
                }
                text.extend(std::iter::repeat_n('=', 3 - chunk.len()));
            }
            Profile { properties: vec![Property { name: "textures".into(), value: text }] }
        };
        assert_eq!(skin_texture(&profile("http://textures.minecraft.net/texture/AB12cd")).map(|(h, _)| h).as_deref(), Some("ab12cd"));
        assert_eq!(skin_texture(&profile("https://evil.example/texture/ab12")).map(|(h, _)| h), None);
        assert_eq!(skin_texture(&profile("https://textures.minecraft.net.evil.example/texture/ab12")).map(|(h, _)| h), None);
        assert_eq!(skin_texture(&profile("https://textures.minecraft.net/texture/../../x")).map(|(h, _)| h), None);
        assert!(skin_texture(&Profile { properties: Vec::new() }).is_none());
    }

    #[test]
    fn base64_reads_padded_and_unpadded_text() {
        assert_eq!(base64_decode("aGVsbG8=").unwrap(), b"hello");
        assert_eq!(base64_decode("aGVsbG8").unwrap(), b"hello");
        assert!(base64_decode("a$b").is_none());
    }


    #[test]
    fn an_adopted_skin_becomes_the_head_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let ms = microsoft(14);
        adopt_in(dir.path(), &ms, "aa11", &skin_png([1, 1, 1, 255], [0, 0, 0, 0])).unwrap();
        adopt_in(dir.path(), &ms, "bb22", &skin_png([9, 9, 9, 255], [0, 0, 0, 0])).unwrap();
        let shown = dir.path().join("head-bb22.png");
        assert_eq!(own_head_in(dir.path(), &ms), Some(shown.clone()));
        assert_eq!(own_head_in(dir.path(), &Account::offline("Steve").unwrap()), None);
        let drawn = image::open(&shown).unwrap().to_rgba8();
        assert_eq!((drawn.width(), drawn.height(), drawn.get_pixel(0, 0).0), (64, 64, [9, 9, 9, 255]));
        assert!(adopt_in(dir.path(), &ms, "../x", &skin_png([9, 9, 9, 255], [0, 0, 0, 0])).is_err());
    }

    #[test]
    fn a_skin_is_at_most_a_quarter_megabyte() {
        assert_eq!(MAX_SKIN, 262_144);
    }
}
