//! Checks and formats for the account and batch forms, free of UI so they are tested on their own.

use std::fmt;
use std::io::ErrorKind;

use crate::core::account::Account;
use crate::core::batch::Background;
use crate::core::i18n::{self, tr, trf};

/// Smallest memory a batch can get, in MB.
pub const MEMORY_MIN: u32 = 1024;
/// Memory changes in steps of this many MB.
pub const MEMORY_STEP: u32 = 512;
const FALLBACK_RAM_MB: u64 = 16 * 1024;
const KEPT_FOR_SYSTEM_MB: u64 = 2048;
const NAME_MAX: usize = 40;

/// A failure as the person reads it: plain German with a next step, and the technical cause apart for those who want it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub text: String,
    pub detail: Option<String>,
}

impl Problem {
    /// A problem that needs no technical detail.
    pub fn plain(text: impl Into<String>) -> Self {
        Self { text: text.into(), detail: None }
    }
}

/// An error whose text is already plain German with a next step, so [`explain`] shows it as it is.
#[derive(Debug)]
pub struct Plain(pub String);

impl fmt::Display for Plain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Plain {}

pub use crate::runner::untouched;

/// Turns any failure into a [`Problem`]: what happened in everyday German and what to do next; the raw cause only as detail.
pub fn explain(e: &anyhow::Error) -> Problem {
    if let Some(Plain(text)) = e.chain().find_map(|c| c.downcast_ref::<Plain>()) {
        return Problem::plain(text.clone());
    }
    if let Some(crate::core::instance::Final(text)) = e.chain().find_map(|c| c.downcast_ref::<crate::core::instance::Final>()) {
        return Problem::plain(text.clone());
    }
    let raw = format!("{e:#}");
    if let Some(text) = untouched(e) {
        return Problem { text, detail: Some(raw) };
    }
    let io = e.chain().find_map(|c| c.downcast_ref::<std::io::Error>());
    let text = if io.is_some_and(|i| i.kind() == ErrorKind::PermissionDenied) {
        tr("Manycraft darf diese Datei nicht schreiben. Prüfe die Rechte des Ordners und versuche es noch einmal.")
    } else if io.is_some_and(|i| i.kind() == ErrorKind::StorageFull) {
        tr("Der Speicherplatz ist voll. Schaffe Platz und versuche es noch einmal.")
    } else if super::remote::is_network(e) {
        tr("Keine Verbindung. Prüfe Internet und Proxy und versuche es noch einmal.")
    } else if raw.contains("changed by another Manycraft") {
        tr("Ein anderes Manycraft-Fenster hat das gerade geändert. Versuche es noch einmal.")
    } else if raw.contains("is damaged") || raw.contains("is unreadable") {
        tr("Eine Datei von Manycraft ist beschädigt. Manycraft hat sie nicht verändert. Sichere oder verschiebe sie und versuche es noch einmal.")
    } else if raw.contains("keychain") {
        tr("Der Passwortspeicher deines Systems antwortet nicht. Entsperre ihn und versuche es noch einmal.")
    } else {
        unexplained()
    };
    Problem { text, detail: Some(raw) }
}

/// The text of a failure nothing more specific is known about.
pub fn unexplained() -> String {
    tr("Das hat nicht geklappt. Versuche es noch einmal. Bleibt es so, helfen die Details bei der Fehlersuche.")
}

/// Like [`explain`], with what was being attempted in front of the reason.
pub fn explain_as(what: String, e: &anyhow::Error) -> Problem {
    let mut problem = explain(e);
    let reason = if problem.text == unexplained() { tr("Versuche es noch einmal. Bleibt es so, helfen die Details bei der Fehlersuche.") } else { problem.text };
    problem.text = format!("{what} {reason}");
    problem
}

/// What is wrong with an offline account name, or `None` when vanilla and the saved accounts accept it.
pub fn offline_name_problem(name: &str, accounts: &[Account]) -> Option<String> {
    if name.is_empty() {
        return Some(tr("Gib einen Namen ein."));
    }
    if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Some(tr("Nur Buchstaben ohne Umlaute, Ziffern und _."));
    }
    if name.len() < 3 {
        return Some(tr("Mindestens 3 Zeichen."));
    }
    if name.len() > 16 {
        return Some(tr("Höchstens 16 Zeichen."));
    }
    if accounts.iter().any(|a| a.name.eq_ignore_ascii_case(name)) {
        return Some(tr("Diesen Namen gibt es schon."));
    }
    None
}

/// What is wrong with a proxy address (`socks5://` or `http://`, optional `user:pass@`, then `host:port`); empty means no proxy.
pub fn proxy_problem(proxy: &str) -> Option<String> {
    if proxy.is_empty() {
        return None;
    }
    let rest = ["socks5://", "http://"].iter().find_map(|scheme| proxy.strip_prefix(scheme));
    let Some(rest) = rest else {
        return Some(tr("Beginnt mit socks5:// oder http://"));
    };
    let address = match rest.rsplit_once('@') {
        Some((user, address)) => {
            let name = user.split_once(':').map_or(user, |(name, _)| name);
            if name.is_empty() {
                return Some(tr("Vor dem @ fehlt der Benutzername."));
            }
            address
        }
        None => rest,
    };
    address_problem(address.strip_suffix('/').unwrap_or(address), true)
}

/// What is wrong with a server address (`host` or `host:port`); empty means no server.
pub fn server_problem(server: &str) -> Option<String> {
    if server.is_empty() {
        return None;
    }
    address_problem(server, false)
}

fn address_problem(address: &str, port_needed: bool) -> Option<String> {
    let (host, port) = match address.strip_prefix('[') {
        Some(v6) => match v6.split_once(']') {
            Some((host, rest)) => (host, rest.strip_prefix(':')),
            None => return Some(tr("Die Adresse ist unvollständig.")),
        },
        None => match address.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (address, None),
        },
    };
    let v6 = address.starts_with('[');
    if host.is_empty() {
        return Some(tr("Es fehlt die Adresse."));
    }
    if !v6 && !host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_') {
        return Some(tr("Die Adresse enthält ungültige Zeichen."));
    }
    if v6 && !host.bytes().all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.') {
        return Some(tr("Die Adresse enthält ungültige Zeichen."));
    }
    match port {
        None if port_needed => Some(tr("Es fehlt der Port, z. B. :1080")),
        None => None,
        Some(port) if port.parse::<u16>().is_ok_and(|p| p > 0) => None,
        Some(_) => Some(tr("Der Port ist eine Zahl von 1 bis 65535.")),
    }
}

/// A proxy address without its password, safe to show.
pub fn proxy_display(proxy: &str) -> String {
    let Some((scheme, rest)) = proxy.split_once("://") else { return proxy.to_owned() };
    match rest.rsplit_once('@') {
        Some((user, address)) => {
            let name = user.split_once(':').map_or(user, |(name, _)| name);
            format!("{scheme}://{name}@{address}")
        }
        None => proxy.to_owned(),
    }
}

/// What is wrong with a batch name.
pub fn batch_name_problem(name: &str) -> Option<String> {
    if name.trim().is_empty() {
        Some(tr("Gib dem Batch einen Namen."))
    } else if name.trim().chars().count() > NAME_MAX {
        Some(trf("Höchstens %lld Zeichen.", &[&NAME_MAX]))
    } else {
        None
    }
}

/// `base`, or `base (2)`, `base (3)` … when a batch of that name exists.
pub fn unique_name(base: &str, taken: &[&str]) -> String {
    let free = |name: &str| !taken.iter().any(|t| t.eq_ignore_ascii_case(name));
    if free(base) {
        return base.to_owned();
    }
    (2..).map(|n| format!("{base} ({n})")).find(|name| free(name)).unwrap_or_default()
}

/// The first `Batch N` that no batch uses yet.
pub fn next_batch_name(taken: &[&str]) -> String {
    (1..).map(|n| trf("Batch %lld", &[&n])).find(|name| !taken.iter().any(|t| t.eq_ignore_ascii_case(name))).unwrap_or_default()
}

/// The host of `server` without its port, for naming a batch after it; None for an IP address, an empty or broken
/// address.
pub fn server_host(server: &str) -> Option<String> {
    let server = server.trim();
    if server.is_empty() || server.starts_with('[') || server_problem(server).is_some() {
        return None;
    }
    let host = server.rsplit_once(':').map_or(server, |(host, _)| host).trim_end_matches('.');
    if host.parse::<std::net::IpAddr>().is_ok() || !host.chars().any(|c| c.is_alphabetic()) {
        return None;
    }
    Some(host.chars().take(NAME_MAX - 5).collect())
}

/// What keeps a name of a pasted list from becoming an offline account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Listed {
    Fine,
    /// An account of that name exists already.
    Taken,
    /// The list names it further up already.
    Twice,
    Invalid(String),
}

/// The names in `text`, one per line; commas, semicolons and spaces separate them too.
pub fn split_names(text: &str) -> Vec<&str> {
    text.split(|c: char| c == ',' || c == ';' || c.is_whitespace()).filter(|n| !n.is_empty()).collect()
}

/// Every name of a pasted list in order, checked against `accounts` and the names above it.
pub fn check_names(text: &str, accounts: &[Account]) -> Vec<(String, Listed)> {
    let mut seen: Vec<&str> = Vec::new();
    split_names(text)
        .into_iter()
        .map(|name| {
            let verdict = if seen.iter().any(|s| s.eq_ignore_ascii_case(name)) {
                Listed::Twice
            } else if accounts.iter().any(|a| a.name.eq_ignore_ascii_case(name)) {
                Listed::Taken
            } else {
                offline_name_problem(name, accounts).map_or(Listed::Fine, Listed::Invalid)
            };
            seen.push(name);
            (name.to_owned(), verdict)
        })
        .collect()
}

/// Memory in MB as people read it: `1 GB`, `2,5 GB`.
pub fn memory_label(mb: u32) -> String {
    format!("{} GB", memory_gb(mb))
}

/// Memory in MB as the number of GB alone: `1`, `2,5`.
pub fn memory_gb(mb: u32) -> String {
    let tenths = (u64::from(mb) * 10 + 512) / 1024;
    let text = if tenths % 10 == 0 { format!("{}", tenths / 10) } else { format!("{}.{}", tenths / 10, tenths % 10) };
    crate::core::i18n::decimal(text)
}

/// MB for a number of GB typed by a person: `4`, `2,5`, `2.5 GB`; `None` for anything that is not a plain positive number.
pub fn parse_memory_gb(text: &str) -> Option<u32> {
    let lower = text.trim().to_lowercase();
    let number = lower.strip_suffix("gb").or_else(|| lower.strip_suffix('g')).unwrap_or(&lower).trim().replace(',', ".");
    if number.is_empty() || !number.chars().all(|c| c.is_ascii_digit() || c == '.') || number.matches('.').count() > 1 {
        return None;
    }
    let gb: f64 = number.parse().ok()?;
    let mb = (gb * 1024.).round();
    (mb >= 1. && mb <= f64::from(u32::MAX)).then_some(mb as u32)
}

/// `mb` of free memory as [`memory_label`] shows it, rounded down so that it never reads as more than there is.
pub fn free_memory_label(mb: u64) -> String {
    memory_label(u32::try_from(mb * 10 / 1024 * 1024 / 10).unwrap_or(u32::MAX))
}

/// What `count` games of `each_mb` need together and what a machine with `total_mb` can give them beside the system,
/// when they need more than that.
pub fn memory_need(count: usize, each_mb: u32, total_mb: u64) -> Option<(u32, u32)> {
    let budget = memory_max(total_mb);
    let total = u64::from(each_mb).saturating_mul(count as u64);
    (total > u64::from(budget)).then(|| (u32::try_from(total).unwrap_or(u32::MAX), budget))
}

/// The most memory per game, in whole steps and at least the minimum, that lets `count` games share `budget_mb`.
pub fn memory_fit(count: usize, budget_mb: u32) -> Option<u32> {
    let each = u64::from(budget_mb) / (count.max(1) as u64) / u64::from(MEMORY_STEP) * u64::from(MEMORY_STEP);
    u32::try_from(each).ok().filter(|each| *each >= MEMORY_MIN)
}

/// The most memory one instance may get on a machine with `total_mb`: all but 2 GB for the system, in whole steps.
pub fn memory_max(total_mb: u64) -> u32 {
    let usable = total_mb.saturating_sub(KEPT_FOR_SYSTEM_MB).min(u64::from(u32::MAX));
    let stepped = usable / u64::from(MEMORY_STEP) * u64::from(MEMORY_STEP);
    (stepped as u32).max(MEMORY_MIN)
}

/// `mb` moved by `steps` memory steps, kept between the minimum and `max`, on a step.
pub fn memory_step(mb: u32, steps: i32, max: u32) -> u32 {
    let snapped = (mb / MEMORY_STEP) as i64 + i64::from(steps);
    let value = (snapped * i64::from(MEMORY_STEP)).clamp(i64::from(MEMORY_MIN), i64::from(max.max(MEMORY_MIN)));
    value as u32
}

/// Frames per second a custom background level steps through.
pub const FPS_STEPS: [u8; 10] = [1, 2, 3, 5, 10, 15, 20, 30, 45, 60];
/// Sight in chunks a custom background level steps through.
pub const SIGHT_STEPS: [u8; 10] = [2, 3, 4, 6, 8, 10, 12, 16, 24, 32];

/// What a custom background level costs, by how often the hidden game draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cost {
    /// The game draws only for previews.
    Little,
    Noticeable,
    Much,
}

/// The cost of a hidden game at `fps` frames per second; up to `SKIP_DRAW_MAX_FPS` it does not draw at all.
pub fn custom_cost(fps: u8) -> Cost {
    if fps <= SKIP_DRAW_MAX_FPS {
        Cost::Little
    } else if fps <= 30 {
        Cost::Noticeable
    } else {
        Cost::Much
    }
}

/// From this sight on the loaded chunks cost on their own, whatever the frame rate.
pub const FAR_SIGHT: u8 = 16;
/// Up to this many frames per second a hidden custom game skips drawing, like the Sparsam level.
pub const SKIP_DRAW_MAX_FPS: u8 = 10;

/// The level and the kept custom pair after picking segment `n` (the presets, then custom). Leaving custom keeps its pair, so a misclick on a preset can be undone with the custom segment.
pub fn pick_background(current: Background, kept: Option<Background>, n: usize) -> (Background, Option<Background>) {
    let custom = matches!(current, Background::Custom { .. });
    match Background::PRESETS.get(n) {
        Some(preset) => (*preset, if custom { Some(current) } else { kept }),
        None if custom => (current, kept),
        None => (kept.unwrap_or_else(|| current.to_custom()), None),
    }
}

/// The next value of `steps` above `value` (`up`) or below it, or `value` when there is none.
pub fn ladder_step(value: u8, up: bool, steps: &[u8]) -> u8 {
    let next = if up { steps.iter().find(|&&s| s > value) } else { steps.iter().rev().find(|&&s| s < value) };
    next.copied().unwrap_or(value)
}

/// Downloads as a compact count: `950`, `1,2 Tsd.`, `12 Tsd.`, `1,2 Mio.` (English: `1.2K`, `12K`, `1.2M`).
pub fn downloads_short(n: u64) -> String {
    if n < 1000 {
        return n.to_string();
    }
    let (unit, key) = if n >= 999_500 { (1_000_000, "%@ Mio.") } else { (1000, "%@ Tsd.") };
    let number = if n >= 10 * unit {
        ((n + unit / 2) / unit).to_string()
    } else {
        let tenths = (n * 10 + unit / 2) / unit;
        if tenths.is_multiple_of(10) { (tenths / 10).to_string() } else { format!("{}.{}", tenths / 10, tenths % 10) }
    };
    trf(key, &[&crate::core::i18n::decimal(number)])
}

/// Physical memory of this machine in MB, or 16 GB when the system does not say.
pub fn total_ram_mb() -> u64 {
    system_ram_mb().filter(|mb| *mb > 0).unwrap_or(FALLBACK_RAM_MB)
}

#[cfg(windows)]
fn system_ram_mb() -> Option<u64> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    status.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    (unsafe { GlobalMemoryStatusEx(&mut status) } != 0).then_some(status.ullTotalPhys / (1024 * 1024))
}

#[cfg(target_os = "macos")]
fn system_ram_mb() -> Option<u64> {
    let mut bytes: u64 = 0;
    let mut size = std::mem::size_of::<u64>();
    let name = c"hw.memsize";
    let ok = unsafe { libc::sysctlbyname(name.as_ptr(), (&raw mut bytes).cast(), &mut size, std::ptr::null_mut(), 0) } == 0;
    ok.then_some(bytes / (1024 * 1024))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn system_ram_mb() -> Option<u64> {
    meminfo_mb(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

#[cfg(any(test, all(unix, not(target_os = "macos"))))]
fn meminfo_mb(text: &str) -> Option<u64> {
    let line = text.lines().find(|l| l.starts_with("MemTotal:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb / 1024)
}

/// Whether `e` failed on this machine's files rather than on the network, a missing permission or a full disk.
pub fn local_io(e: &anyhow::Error) -> bool {
    let io = e.chain().find_map(|c| c.downcast_ref::<std::io::Error>());
    let network = e.chain().any(|c| c.downcast_ref::<ureq::Error>().is_some()) || ["cannot download", "cannot look the mods up", "cannot find the Fabric loader"].iter().any(|m| format!("{e:#}").contains(m));
    io.is_some_and(|i| !matches!(i.kind(), ErrorKind::PermissionDenied | ErrorKind::StorageFull)) && !network
}

fn local(secs: i64) -> Option<chrono::DateTime<chrono::Local>> {
    chrono::DateTime::from_timestamp(secs, 0).map(|d| d.with_timezone(&chrono::Local))
}

/// "Heute, 14:03", "Gestern, 14:03" or "15.11.2026, 14:03" for unix seconds `secs`.
pub fn when(secs: i64) -> String {
    let Some(at) = local(secs) else { return String::new() };
    let today = chrono::Local::now().date_naive();
    let clock = i18n::clock(at.time());
    if at.date_naive() == today {
        trf("Heute, %@", &[&clock])
    } else if today.pred_opt() == Some(at.date_naive()) {
        trf("Gestern, %@", &[&clock])
    } else {
        format!("{}, {clock}", i18n::date(at.date_naive(), true))
    }
}

/// "15.11.2026, 14:03" for unix seconds `secs`.
pub fn stamp(secs: i64) -> String {
    local(secs).map(|at| format!("{}, {}", i18n::date(at.date_naive(), true), i18n::clock(at.time()))).unwrap_or_default()
}

/// A file size the way a file manager writes it: "640 KB", "5,2 MB", "150 MB", "3,0 GB".
pub fn bytes(n: u64) -> String {
    let (value, unit) = match n {
        n if n < 1 << 20 => return format!("{} KB", n.div_ceil(1 << 10)),
        n if n < 1 << 30 => (n as f64 / f64::from(1u32 << 20), "MB"),
        n => (n as f64 / f64::from(1u32 << 30), "GB"),
    };
    let text = if value >= 100. { format!("{value:.0}") } else { format!("{value:.1}") };
    format!("{} {unit}", i18n::decimal(text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::account::Account;

    #[test]
    fn games_over_the_memory_budget_get_a_per_game_size_that_fits() {
        let total = 16 * 1024;
        assert_eq!(memory_need(3, 4096, total), None, "12 GB fit in 14 GB");
        assert_eq!(memory_need(4, 4096, total), Some((16384, 14336)));
        assert_eq!(memory_fit(4, 14336), Some(3584));
        assert_eq!(memory_fit(14, 14336), Some(1024));
        assert_eq!(memory_fit(15, 14336), None, "below the minimum each");
        assert_eq!(memory_need(0, 4096, total), None);
    }

    #[test]
    fn a_batch_takes_its_name_from_the_server_host() {
        assert_eq!(server_host("play.example.net"), Some("play.example.net".to_owned()));
        assert_eq!(server_host(" mc.example.net:25570 "), Some("mc.example.net".to_owned()));
        assert_eq!(server_host("127.0.0.1:25565"), None);
        assert_eq!(server_host("[::1]:25565"), None);
        assert_eq!(server_host("10.0.0.7"), None);
        assert_eq!(server_host(""), None);
    }

    #[test]
    fn a_pasted_list_checks_every_name_once() {
        let mine = Account::offline("Steve").unwrap();
        let checked = check_names("Alex
steve, Bob;bob  x

No-Dash
", &[mine]);
        let verdicts: Vec<(&str, &Listed)> = checked.iter().map(|(n, v)| (n.as_str(), v)).collect();
        assert_eq!(verdicts[0], ("Alex", &Listed::Fine));
        assert_eq!(verdicts[1], ("steve", &Listed::Taken));
        assert_eq!(verdicts[2], ("Bob", &Listed::Fine));
        assert_eq!(verdicts[3], ("bob", &Listed::Twice));
        assert!(matches!(verdicts[4], ("x", Listed::Invalid(_))));
        assert!(matches!(verdicts[5], ("No-Dash", Listed::Invalid(_))));
        assert_eq!(verdicts.len(), 6);
    }

    #[test]
    fn a_file_from_a_newer_version_reads_as_plain_german_for_each_kind() {
        let dir = tempfile::tempdir().unwrap();
        let mut seen = Vec::new();
        for name in ["accounts.json", "batch.json", "instance.json", "settings.json", "history.json"] {
            let path = dir.path().join(name);
            std::fs::write(&path, br#"{"id":5}"#).unwrap();
            let e = crate::core::store::load::<Vec<u32>>(&path).unwrap_err().context("cannot load");
            let problem = explain(&e);
            assert!(!problem.text.contains("newer Manycraft") && !problem.text.contains(&*dir.path().to_string_lossy()), "{}", problem.text);
            assert_eq!(untouched(&e).as_deref(), Some(problem.text.as_str()));
            assert!(problem.detail.is_some_and(|d| d.contains(name)));
            seen.push(problem.text);
        }
        seen.dedup();
        assert_eq!(seen.len(), 5);
        assert!(seen[4].contains("history.json"));
        assert_eq!(untouched(&anyhow::anyhow!("other")), None);
    }

    #[test]
    fn failures_read_as_plain_german_and_keep_the_cause_apart() {
        crate::core::i18n::init("de");
        let wrapped = anyhow::Error::new(Plain("Diesen Batch gibt es nicht mehr.".into())).context("saving");
        assert_eq!(explain(&wrapped), Problem::plain("Diesen Batch gibt es nicht mehr."));
        let net = anyhow::Error::from(std::io::Error::other("reset")).context("cannot reach Modrinth");
        let p = explain(&net);
        assert!(p.text.starts_with("Keine Verbindung.") && p.detail.as_deref().is_some_and(|d| d.contains("cannot reach")), "{p:?}");
        let stale = explain(&anyhow::anyhow!("accounts.json was changed by another Manycraft since it was read; reload and try again"));
        assert!(stale.text.contains("anderes Manycraft-Fenster") && !stale.text.contains("accounts.json"), "{stale:?}");
        let keychain = explain(&anyhow::anyhow!("system keychain is not available"));
        assert!(keychain.text.contains("Passwortspeicher"), "{keychain:?}");
        let denied = explain(&anyhow::Error::from(std::io::Error::from(ErrorKind::PermissionDenied)).context("cannot write x"));
        assert!(denied.text.contains("nicht schreiben"), "{denied:?}");
        let other = explain(&anyhow::anyhow!("something odd"));
        assert!(other.text.starts_with("Das hat nicht geklappt.") && other.detail.as_deref() == Some("something odd"), "{other:?}");
        for p in [p, stale, keychain, denied, other] {
            assert!(p.text.contains("noch einmal"), "{p:?}");
        }
        let search = explain_as("Die Suche hat nicht geklappt.".into(), &anyhow::anyhow!("something odd"));
        assert_eq!(search.text.matches("nicht geklappt").count(), 1, "{search:?}");
    }

    #[test]
    fn offline_names_follow_vanilla_and_refuse_duplicates() {
        let saved = vec![Account::offline("Steve").unwrap()];
        for ok in ["Alex", "a_b", "Player_1234567_"] {
            assert_eq!(offline_name_problem(ok, &saved), None, "{ok}");
        }
        for bad in ["", "ab", "a_b_c_d_e_f_g_h_i", "has space", "näme", "a-b", "steve", "STEVE"] {
            assert!(offline_name_problem(bad, &saved).is_some(), "{bad:?}");
        }
    }

    #[test]
    fn proxies_need_scheme_host_and_port() {
        for ok in ["", "socks5://127.0.0.1:1080", "http://proxy.example.net:8080", "socks5://user:pass@host:1", "socks5://user@host:65535", "http://[::1]:3128", "http://h:8080/"] {
            assert_eq!(proxy_problem(ok), None, "{ok}");
        }
        for bad in ["127.0.0.1:1080", "https://h:1", "socks4://h:1", "socks5://h", "socks5://:1080", "socks5://h:0", "socks5://h:70000", "socks5://h:port", "socks5://@h:1", "socks5://:pw@h:1", "http://bad host:1", "http://[::1:3128"] {
            assert!(proxy_problem(bad).is_some(), "{bad:?}");
        }
    }

    #[test]
    fn servers_may_omit_the_port() {
        for ok in ["", "play.example.net", "1.2.3.4:25565", "[2001:db8::1]:25565", "[::1]", "my_server"] {
            assert_eq!(server_problem(ok), None, "{ok}");
        }
        for bad in [":25565", "host:", "host:0", "host:99999", "two words", "host/path", "ü.de"] {
            assert!(server_problem(bad).is_some(), "{bad:?}");
        }
    }

    #[test]
    fn shown_proxies_hide_the_password() {
        assert_eq!(proxy_display("socks5://me:secret@h:1080"), "socks5://me@h:1080");
        assert_eq!(proxy_display("socks5://me:se@cret@h:1080"), "socks5://me@h:1080");
        assert_eq!(proxy_display("http://h:1"), "http://h:1");
        assert!(!proxy_display("http://u:p4ss@h:1").contains("p4ss"));
    }

    #[test]
    fn batch_names_are_needed_and_numbered() {
        assert!(batch_name_problem("  ").is_some());
        assert!(batch_name_problem(&"x".repeat(41)).is_some());
        assert_eq!(batch_name_problem("Farm"), None);
        crate::core::i18n::init("de");
        assert_eq!(next_batch_name(&[]), "Batch 1");
        assert_eq!(next_batch_name(&["batch 1", "Batch 2", "Farm"]), "Batch 3");
    }

    #[test]
    fn unique_name_counts_up_only_when_taken() {
        assert_eq!(unique_name("Farm", &["Other"]), "Farm");
        assert_eq!(unique_name("Farm", &["farm"]), "Farm (2)");
        assert_eq!(unique_name("Farm", &["Farm", "Farm (2)"]), "Farm (3)");
    }

    #[test]
    fn ladder_steps_to_the_neighbours_and_stops_at_the_ends() {
        assert_eq!(ladder_step(5, true, &FPS_STEPS), 10);
        assert_eq!(ladder_step(5, false, &FPS_STEPS), 3);
        assert_eq!(ladder_step(7, true, &FPS_STEPS), 10);
        assert_eq!(ladder_step(7, false, &FPS_STEPS), 5);
        assert_eq!(ladder_step(60, true, &FPS_STEPS), 60);
        assert_eq!(ladder_step(1, false, &FPS_STEPS), 1);
        assert_eq!(ladder_step(32, true, &SIGHT_STEPS), 32);
        assert_eq!(ladder_step(2, false, &SIGHT_STEPS), 2);
    }

    #[test]
    fn custom_cost_follows_the_drawing() {
        assert_eq!(custom_cost(1), Cost::Little);
        assert_eq!(custom_cost(SKIP_DRAW_MAX_FPS), Cost::Little);
        assert_eq!(custom_cost(15), Cost::Noticeable);
        assert_eq!(custom_cost(30), Cost::Noticeable);
        assert_eq!(custom_cost(45), Cost::Much);
    }

    #[test]
    fn a_misclick_on_a_preset_keeps_the_tuned_pair() {
        let tuned = Background::Custom { fps: 7, sight: 9 };
        let (level, kept) = pick_background(tuned, None, 0);
        assert_eq!(level, Background::Saving);
        assert_eq!(kept, Some(tuned));
        let (level, kept) = pick_background(level, kept, 1);
        assert_eq!((level, kept), (Background::Balanced, Some(tuned)));
        assert_eq!(pick_background(level, kept, 3), (tuned, None));
        assert_eq!(pick_background(tuned, None, 3), (tuned, None));
        assert_eq!(pick_background(Background::Balanced, None, 3), (Background::Balanced.to_custom(), None));
    }

    #[test]
    fn typed_gigabytes_become_megabytes() {
        assert_eq!(parse_memory_gb("4"), Some(4096));
        assert_eq!(parse_memory_gb(" 2,5 "), Some(2560));
        assert_eq!(parse_memory_gb("2.5 GB"), Some(2560));
        assert_eq!(parse_memory_gb("3g"), Some(3072));
        for bad in ["", "gb", "abc", "-2", "1.2.3", "0", "2 MB", "1e3"] {
            assert_eq!(parse_memory_gb(bad), None, "{bad}");
        }
    }

    #[test]
    fn memory_steps_stay_in_range() {
        assert_eq!(memory_max(16 * 1024), 14 * 1024);
        assert_eq!(memory_max(2048), MEMORY_MIN);
        assert_eq!(memory_max(0), MEMORY_MIN);
        assert_eq!(memory_max(8000), 5632);
        assert_eq!(memory_step(2048, 1, 8192), 2560);
        assert_eq!(memory_step(2048, -1, 8192), 1536);
        assert_eq!(memory_step(1024, -1, 8192), 1024);
        assert_eq!(memory_step(8192, 1, 8192), 8192);
        assert_eq!(memory_step(2100, 0, 8192), 2048);
        assert_eq!(memory_step(9000, 0, 4096), 4096);
    }

    #[test]
    fn labels_read_like_people_talk() {
        crate::core::i18n::init("de");
        assert_eq!(memory_label(1024), "1 GB");
        assert_eq!(memory_label(2560), "2,5 GB");
        assert_eq!(downloads_short(950), "950");
        assert_eq!(downloads_short(1_250), "1,3 Tsd.");
        assert_eq!(downloads_short(12_400), "12 Tsd.");
        assert_eq!(downloads_short(12_450), "12 Tsd.");
        assert_eq!(downloads_short(12_500), "13 Tsd.");
        assert_eq!(downloads_short(999_450), "999 Tsd.");
        assert_eq!(downloads_short(999_700), "1 Mio.");
        assert_eq!(downloads_short(1_250_000), "1,3 Mio.");
        assert_eq!(downloads_short(61_240_000), "61 Mio.");
        assert_eq!(downloads_short(3_000_000), "3 Mio.");
    }

    #[test]
    fn meminfo_gives_total_memory() {
        assert_eq!(meminfo_mb("MemFree: 1 kB\nMemTotal:       16303128 kB\n"), Some(15921));
        assert_eq!(meminfo_mb("nothing"), None);
        assert!(total_ram_mb() > 0);
    }

    #[test]
    fn sizes_read_like_a_file_manager() {
        assert_eq!(bytes(0), "0 KB");
        assert_eq!(bytes(1), "1 KB");
        assert_eq!(bytes(5 << 20).replace(',', "."), "5.0 MB");
        assert_eq!(bytes(150 << 20), "150 MB");
        assert_eq!(bytes(3 << 30).replace(',', "."), "3.0 GB");
    }

    #[test]
    fn german_stamps_keep_day_month_year_and_the_24_hour_clock() {
        crate::core::i18n::init("de");
        let at = chrono::NaiveDate::from_ymd_opt(2026, 11, 15).unwrap().and_hms_opt(14, 3, 0).unwrap().and_local_timezone(chrono::Local).unwrap().timestamp();
        assert_eq!(stamp(at), "15.11.2026, 14:03");
        assert_eq!(when(at), "15.11.2026, 14:03");
    }
}
