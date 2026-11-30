use std::collections::BTreeMap;

use uuid::Uuid;

use super::*;
use crate::core::batch::{self, AfterDeath, Batch, Conduct, Packs, RunMode, Unattended};
use crate::core::instance::{Instance, Loader};

const OLD: &str = "0.9.4";
const OLD_BATCH_KEYS: [&str; 11] = ["id", "name", "instance_id", "server", "accounts", "join_commands", "join_delay_ms", "background", "memory_override", "launch_parallel", "full_speed"];
const OLD_WINDOW_KEYS: [&str; 6] = ["frame", "maximized", "display", "page", "batch", "sidebar"];

fn files(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap().filter_map(Result::ok) {
            let meta = fs::symlink_metadata(entry.path()).unwrap();
            if meta.is_dir() {
                walk(root, &entry.path(), out);
            } else if meta.is_file() && !entry.file_name().to_string_lossy().ends_with(".lock") {
                out.insert(entry.path().strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"), fs::read(entry.path()).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn rel(root: &Path, path: &Path) -> String {
    path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/")
}

fn json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn put(path: &Path, value: &Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
}

/// The batch folders 0.9.4 moves into an instance at start, as its `migrate::pending` picks them.
fn old_would_migrate(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for entry in fs::read_dir(root.join(BATCHES)).unwrap().filter_map(Result::ok) {
        let id = entry.file_name().to_string_lossy().into_owned();
        let file = entry.path().join(BATCH_FILE);
        if !instance::valid_id(&id) || !file.is_file() {
            continue;
        }
        let Ok(value) = serde_json::from_slice::<Value>(&fs::read(&file).unwrap()) else { continue };
        let migrated = value.get("instance_id").and_then(Value::as_str).is_some_and(|s| !s.is_empty());
        if !migrated && value.get("id").and_then(Value::as_str) == Some(id.as_str()) {
            found.push(id);
        }
    }
    found
}

/// The batches 0.9.4 lists, as its `batch::load_all_in` picks them.
fn old_lists(root: &Path) -> Vec<String> {
    let mut found: Vec<String> = fs::read_dir(root.join(BATCHES))
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.path().join(BATCH_FILE).is_file())
        .filter(|e| json(&e.path().join(BATCH_FILE)).get("instance_id").and_then(Value::as_str).is_some_and(|s| !s.is_empty()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    found.sort();
    found
}

/// What 0.9.4 leaves of a file when it saves it: only the fields it knows.
fn saved_by_old(root: &Path, home: &Home) {
    let path = root.join(BATCHES).join(&home.game.id).join(BATCH_FILE);
    let mut value = json(&path);
    value.as_object_mut().unwrap().retain(|k, _| OLD_BATCH_KEYS.contains(&k.as_str()));
    put(&path, &value);
    let path = home.instance_dir.join(instance::FILE);
    let mut value = json(&path);
    value["options"].as_object_mut().unwrap().remove("hide_login");
    put(&path, &value);
    let path = root.join(SETTINGS_FILE);
    let mut value = json(&path);
    value["notifications"].as_object_mut().unwrap().remove("nearby");
    put(&path, &value);
    let path = root.join(WINDOW_FILE);
    let mut value = json(&path);
    value.as_object_mut().unwrap().retain(|k, _| OLD_WINDOW_KEYS.contains(&k.as_str()));
    value["page"] = Value::String("grid".into());
    put(&path, &value);
}

struct Home {
    _dir: tempfile::TempDir,
    root: PathBuf,
    headless: Batch,
    game: Batch,
    legacy: String,
    instance: Instance,
    instance_dir: PathBuf,
    game_dir: PathBuf,
}

fn entry(at: u64, kind: Kind) -> Entry {
    Entry::at(at, kind, Some("127.0.0.1:25565".into()), &format!("r{at}"))
}

fn home() -> Home {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let batches = root.join(BATCHES);
    let instances = root.join("instances");
    let mut instance = Instance::new("Farm", "26.3", Loader::Fabric(None));
    instance.options.hide_login = true;
    instance::save_in(&instances, &instance).unwrap();
    let instance_dir = instance::dir_in(&instances, &instance.id);
    let mut headless = Batch::headless("Wache");
    headless.accounts = vec![Uuid::from_u128(1), Uuid::from_u128(2)];
    headless.server = Some("127.0.0.1:25565".into());
    batch::save_in(&batches, &headless).unwrap();
    fs::create_dir_all(batches.join(&headless.id).join("shots")).unwrap();
    fs::write(batches.join(&headless.id).join("shots").join("a.png"), "png").unwrap();
    let mut game = Batch::new("Spieler", &instance.id);
    game.accounts = vec![Uuid::from_u128(3)];
    game.set_unattended(Unattended { mode: RunMode::Hidden, screenshots: Some(15), packs: Packs::Decline, pack_art: true, after_death: AfterDeath::Wait });
    game.conduct = vec![Conduct { server: "127.0.0.1:25565".into(), hash: "abc".into() }];
    batch::save_in(&batches, &game).unwrap();
    let legacy = "b0".to_owned();
    put(&batches.join(&legacy).join(BATCH_FILE), &serde_json::json!({"id": legacy, "name": "Alt", "game_version": "1.21.1"}));
    let game_dir = instance_dir.join("games").join(Uuid::from_u128(3).simple().to_string());
    fs::create_dir_all(game_dir.join("saves").join("World")).unwrap();
    fs::write(game_dir.join("saves").join("World").join("level.dat"), "world").unwrap();
    let log = vec![entry(10, Kind::Connected), entry(20, Kind::Died), entry(30, Kind::Respawned), entry(40, Kind::Disconnected)];
    fs::write(game_dir.join(history::FILE), serde_json::to_vec(&log).unwrap()).unwrap();
    fs::write(instance_dir.join("mods.managed"), format!("sodium.jar {} 1200 1700000000\nown mod.jar {} 5 6\n", "a".repeat(40), "b".repeat(40))).unwrap();
    put(&root.join(SETTINGS_FILE), &serde_json::json!({"notifications": {"attention": true, "whispers": true, "nearby": true}, "theme": "graphite"}));
    put(&root.join(WINDOW_FILE), &serde_json::json!({"maximized": true, "page": "library", "sidebar": true, "sidebar_width": 280.0, "rail": true, "chat_open": true, "chat_width": 300.0}));
    Home { _dir: dir, root, headless, game, legacy, instance, instance_dir, game_dir }
}

fn loaded(root: &Path) -> Vec<Batch> {
    batch::load_all_in(&root.join(BATCHES)).unwrap()
}

#[test]
fn going_back_to_0_9_leaves_nothing_it_would_move_and_coming_back_restores_every_byte() {
    let h = home();
    let before = files(&h.root);
    let batches = loaded(&h.root);
    park(&h.root, OLD).unwrap();
    assert_eq!(old_would_migrate(&h.root), [h.legacy.clone()], "only the batch from before 0.9 is left for 0.9.4 to move");
    assert_eq!(old_lists(&h.root), [h.game.id.clone()]);
    assert!(h.root.join(BATCHES).join(PARKED).join(&h.headless.id).join("shots").join("a.png").is_file());
    assert!(restore(&h.root).is_empty());
    assert_eq!(loaded(&h.root), batches);
    let mut after = files(&h.root);
    let mut expected = before;
    for map in [&mut after, &mut expected] {
        map.remove(&rel(&h.root, &h.instance_dir.join("mods.managed")));
        map.remove(&rel(&h.root, &h.game_dir.join(history::FILE)));
    }
    assert_eq!(after, expected);
}

#[test]
fn what_0_9_drops_when_saving_comes_back() {
    let h = home();
    let batches = loaded(&h.root);
    let settings = json(&h.root.join(SETTINGS_FILE));
    let window = json(&h.root.join(WINDOW_FILE));
    park(&h.root, OLD).unwrap();
    saved_by_old(&h.root, &h);
    assert!(restore(&h.root).is_empty());
    assert_eq!(loaded(&h.root), batches);
    assert!(instance::load_all_in(&h.root.join("instances")).unwrap()[0].options.hide_login);
    assert_eq!(json(&h.root.join(SETTINGS_FILE)), settings);
    let mut window_now = json(&h.root.join(WINDOW_FILE));
    window_now["page"] = window["page"].clone();
    assert_eq!(window_now, window);
    assert!(!h.root.join(STASH).exists());
}

#[test]
fn a_history_0_9_cannot_read_becomes_readable_and_comes_back_whole_with_what_0_9_added() {
    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum OldKind {
        Connected,
        Disconnected,
        Kicked,
        Banned,
        Crashed,
    }
    #[derive(Deserialize)]
    struct OldEntry {
        #[allow(dead_code)]
        kind: OldKind,
    }
    let h = home();
    let path = h.game_dir.join(history::FILE);
    park(&h.root, OLD).unwrap();
    let readable: Vec<OldEntry> = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(readable.len(), 2);
    let mut by_old: Vec<Entry> = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    by_old.push(entry(50, Kind::Kicked));
    fs::write(&path, serde_json::to_vec(&by_old).unwrap()).unwrap();
    assert!(restore(&h.root).is_empty());
    let kinds: Vec<(u64, Kind)> = history::load(&path).into_iter().map(|e| (e.at, e.kind)).collect();
    assert_eq!(kinds, [(10, Kind::Connected), (20, Kind::Died), (30, Kind::Respawned), (40, Kind::Disconnected), (50, Kind::Kicked)]);
}

#[test]
fn the_mod_ledger_loses_only_the_columns_0_9_cannot_read() {
    let h = home();
    park(&h.root, OLD).unwrap();
    let text = fs::read_to_string(h.instance_dir.join("mods.managed")).unwrap();
    assert_eq!(text, format!("own mod.jar {}\nsodium.jar {}\n", "b".repeat(40), "a".repeat(40)));
    let managed = modrinth::managed_files(&h.instance_dir);
    assert_eq!(managed.len(), 2);
}

#[test]
fn every_step_repeats_harmlessly_so_a_crash_between_two_loses_nothing() {
    let h = home();
    let batches = loaded(&h.root);
    let history = fs::read(h.game_dir.join(history::FILE)).unwrap();
    stash(&h.root, OLD).unwrap();
    park(&h.root, OLD).unwrap();
    assert!(restore(&h.root).is_empty());
    assert_eq!(loaded(&h.root), batches);
    assert_eq!(history::load(&h.game_dir.join(history::FILE)).into_iter().collect::<Vec<Entry>>(), serde_json::from_slice::<Vec<Entry>>(&history).unwrap());

    let mut second = Batch::headless("Zweite");
    second.accounts = vec![Uuid::from_u128(9)];
    batch::save_in(&h.root.join(BATCHES), &second).unwrap();
    let parked = h.root.join(BATCHES).join(PARKED);
    fs::create_dir_all(&parked).unwrap();
    fs::rename(h.root.join(BATCHES).join(&second.id), parked.join(&second.id)).unwrap();
    park(&h.root, OLD).unwrap();
    park(&h.root, OLD).unwrap();
    assert!(old_would_migrate(&h.root) == [h.legacy.clone()]);
    let half = h.root.join(STASH);
    let kept = fs::read(&half).unwrap();
    assert!(restore(&h.root).is_empty());
    fs::write(&half, kept).unwrap();
    let once = files(&h.root);
    assert!(restore(&h.root).is_empty());
    let mut twice = files(&h.root);
    let mut once = once;
    once.remove(STASH);
    twice.remove(STASH);
    assert_eq!(twice, once, "restoring a stash that was already put back changes nothing");
    let mut all = batches;
    all.push(second);
    all.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    assert_eq!(loaded(&h.root), all);
}

#[test]
fn repeated_going_back_and_updating_stays_stable() {
    let h = home();
    let batches = loaded(&h.root);
    let mut made_by_old = Vec::new();
    for round in 0..3u64 {
        park(&h.root, OLD).unwrap();
        saved_by_old(&h.root, &h);
        let b = Batch::new(&format!("Alt {round}"), &h.instance.id);
        batch::save_in(&h.root.join(BATCHES), &b).unwrap();
        made_by_old.push(b);
        assert!(restore(&h.root).is_empty());
        let settled = files(&h.root);
        assert!(restore(&h.root).is_empty());
        assert_eq!(files(&h.root), settled);
        assert!(!h.root.join(STASH).exists() && !h.root.join(BATCHES).join(PARKED).exists());
    }
    let mut all = batches;
    all.extend(made_by_old);
    all.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.id.cmp(&b.id)));
    assert_eq!(loaded(&h.root), all);
    let kinds: Vec<Kind> = history::load(&h.game_dir.join(history::FILE)).into_iter().map(|e| e.kind).collect();
    assert_eq!(kinds, [Kind::Connected, Kind::Died, Kind::Respawned, Kind::Disconnected]);
}

#[test]
fn a_clash_keeps_the_parked_batch_aside_and_says_so() {
    let h = home();
    park(&h.root, OLD).unwrap();
    put(&h.root.join(BATCHES).join(&h.headless.id).join(BATCH_FILE), &serde_json::json!({"id": h.headless.id, "name": "Neu", "instance_id": h.instance.id}));
    let problems = restore(&h.root);
    assert_eq!(problems.len(), 1);
    assert!(h.root.join(BATCHES).join(PARKED).join(&h.headless.id).join("shots").join("a.png").is_file());
    assert!(park(&h.root, OLD).is_err(), "nothing goes back while an earlier batch stays aside");
}

#[test]
fn each_version_gets_set_aside_only_what_it_cannot_keep() {
    assert!(release::is_newer(HEADLESS_SINCE, OLD) && release::is_newer(POOLED_SINCE, OLD) && release::is_newer(HISTORY_SINCE, OLD));
    assert!(!release::is_newer(HEADLESS_SINCE, "0.10.0-beta.10") && release::is_newer(POOLED_SINCE, "0.10.0-beta.10"));
    assert!(release::is_newer(NEXT, "0.10.0-beta.12") && !release::is_newer(NEXT, NEXT) && !release::is_newer(NEXT, "1.0.0"));
    let h = home();
    let before = files(&h.root);
    let ledger = rel(&h.root, &h.instance_dir.join("mods.managed"));
    let history = rel(&h.root, &h.game_dir.join(history::FILE));
    let kept = || serde_json::from_slice::<Stash>(&fs::read(h.root.join(STASH)).unwrap()).unwrap();
    park(&h.root, NEXT).unwrap();
    assert_eq!(files(&h.root), before);
    park(&h.root, "0.10.0-beta.12").unwrap();
    let stash = kept();
    assert_eq!(stash.settings, Some(serde_json::json!({"notifications": {"nearby": true}})));
    assert!(stash.batches.is_empty() && stash.instances.is_empty() && stash.window.is_none() && stash.histories.is_empty());
    let mut now = files(&h.root);
    now.remove(STASH);
    assert_eq!(now, before);
    park(&h.root, "0.10.0-beta.11").unwrap();
    let stash = kept();
    assert_eq!(stash.batches[&h.game.id], serde_json::json!({"after_death": "wait"}));
    assert!(stash.instances.is_empty() && stash.window.is_none() && stash.histories.len() == 1);
    let now = files(&h.root);
    assert!(now[&ledger] != before[&ledger] && now[&history] != before[&history]);
    assert!(!h.root.join(BATCHES).join(PARKED).exists());
    park(&h.root, "0.10.0-beta.9").unwrap();
    assert_eq!(kept().instances[&h.instance.id], serde_json::json!({"options": {"hide_login": true}}));
    park(&h.root, "0.10.0-beta.7").unwrap();
    assert_eq!(kept().window, Some(serde_json::json!({"chat_width": 300.0})));
    assert!(h.root.join(BATCHES).join(PARKED).join(&h.headless.id).is_dir());
    assert!(restore(&h.root).is_empty());
    let mut after = files(&h.root);
    let mut expected = before;
    after.remove(&ledger);
    expected.remove(&ledger);
    assert_eq!(after, expected);
}

#[test]
fn a_damaged_stash_moves_aside_once_and_going_back_works_again() {
    let h = home();
    fs::write(h.root.join(STASH), "{").unwrap();
    assert_eq!(restore(&h.root).len(), 1);
    assert_eq!(fs::read(h.root.join(DAMAGED)).unwrap(), b"{");
    assert!(restore(&h.root).is_empty());
    park(&h.root, OLD).unwrap();
}

#[test]
fn stray_files_among_the_parked_batches_stay_where_they_are() {
    let h = home();
    park(&h.root, OLD).unwrap();
    let parked = h.root.join(BATCHES).join(PARKED);
    fs::write(parked.join(".DS_Store"), "x").unwrap();
    fs::write(h.root.join(BATCHES).join(".DS_Store"), "y").unwrap();
    assert!(restore(&h.root).is_empty());
    assert!(h.root.join(BATCHES).join(&h.headless.id).is_dir());
    park(&h.root, OLD).unwrap();
    assert!(restore(&h.root).is_empty());
}

#[test]
fn an_empty_or_missing_home_is_nothing_to_do() {
    let dir = tempfile::tempdir().unwrap();
    park(dir.path(), OLD).unwrap();
    assert!(restore(dir.path()).is_empty());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    assert!(restore(&dir.path().join("missing")).is_empty());
}

#[test]
fn pick_and_fill_touch_only_the_named_fields() {
    let value = serde_json::json!({"a": 1, "options": {"hide_login": true, "java": "x"}});
    let part = pick(&value, &[(&["options", "hide_login"], "0.10.0-beta.10"), (&["gone"], "0.10.0-beta.10"), (&["a"], "0.9.0")], OLD).unwrap();
    assert_eq!(part, serde_json::json!({"options": {"hide_login": true}}));
    let mut saved = serde_json::json!({"a": 2});
    assert!(fill(&mut saved, &part));
    assert_eq!(saved, serde_json::json!({"a": 2, "options": {"hide_login": true}}));
    assert!(!fill(&mut saved, &part));
    assert_eq!(pick(&value, &[(&["b"], "0.10.0-beta.10")], OLD), None);
    assert_eq!(pick(&value, &[(&["options", "hide_login"], "0.10.0-beta.10")], "0.10.0-beta.10"), None);
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap().filter_map(Result::ok) {
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &to.join(entry.file_name()));
        } else {
            fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
        }
    }
}

#[test]
fn a_home_written_by_0_9_4_loads_and_starts_without_a_byte_changed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("home");
    copy_tree(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src/core/testdata/home094"), &root);
    let before = files(&root);
    assert!(restore(&root).is_empty());
    let report = crate::core::migrate::run_in(&root);
    assert!(report.problems.is_empty() && report.moved == 0, "{:?}", report.problems);
    let moved = crate::core::folders::migrate_in(&root.join("instances"), &|_| false);
    assert!(moved.problems.is_empty() && moved.moved == 0 && moved.waiting == 0);
    assert_eq!(files(&root), before);
    let accounts: Vec<crate::core::account::Account> = serde_json::from_slice(&fs::read(root.join("accounts.json")).unwrap()).unwrap();
    assert_eq!(accounts.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Dev", "Test", "Alt", "MsAlt"]);
    assert_eq!(accounts[3].proxy.as_deref(), Some("socks5://127.0.0.1:1080"));
    let instances = instance::load_all_in(&root.join("instances")).unwrap();
    assert_eq!(instances.len(), 1);
    assert_eq!((instances[0].name.as_str(), instances[0].game_version.as_str(), &instances[0].loader), ("Farm", "1.21.4", &Loader::Fabric(None)));
    let batches = loaded(&root);
    assert_eq!(batches.len(), 1);
    assert_eq!((batches[0].name.as_str(), batches[0].instance_id.as_str(), batches[0].accounts.len()), ("Spieler", instances[0].id.as_str(), 2));
    let game = instance::dir_in(&root.join("instances"), &instances[0].id).join("games").join("380df991f603344ca090369bad2a924a");
    assert_eq!(history::load(&game.join(history::FILE)).len(), 2);
    park(&root, OLD).unwrap();
    assert_eq!(files(&root), before, "going back to 0.9.4 leaves its own home as it was");
}
