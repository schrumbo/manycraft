use uuid::Uuid;

use super::super::effect::{Effect, Redraw, Unshown};
use super::super::model::{Game, Model, Phase};
use super::super::session::Reveal;
use super::fleet;
use crate::core::account::AccountKind;
use crate::core::fleet::{self as fleets, Quick};
use crate::core::i18n::trf;
use crate::core::instance::Instance;
use crate::core::ipc::{HotkeyAction, ToMod};


/// Puts the game window of `key` in the manager's place and hides the manager; a game played alone stays where it is.
pub(super) fn play(m: &mut Model, key: &str, out: &mut Vec<Effect>) {
    if m.games.get(key).is_some_and(|i| i.alone() || i.headless) {
        return;
    }
    if let Some(i) = m.games.get(key).filter(|i| matches!(i.phase, Phase::Plain)) {
        m.error = Some(trf("%@ läuft in einem eigenen Fenster, ohne Manycrafts Mod. Hier lässt es sich nicht zeigen.", &[&i.name]));
        out.push(Effect::Redraw(Redraw::All));
        return;
    }
    if !m.games.get(key).is_some_and(|i| i.phase.playable() && !i.hint.link_lost && !i.stopping) {
        return;
    }
    let s = &mut m.session;
    let unshown = Unshown { playing: m.playing.clone(), reveal: s.reveal.clone() };
    let before = m.playing.replace(key.to_owned());
    let mut skipped = None;
    let mut reveal = match s.reveal.take() {
        Some(r) if r.key != key => {
            skipped = Some(r.key);
            Reveal { key: key.to_owned(), hide: r.hide, manager: r.manager }
        }
        Some(r) => r,
        None => Reveal { key: key.to_owned(), manager: before.is_none(), hide: before.clone().into_iter().collect() },
    };
    reveal.hide.retain(|k| k != key);
    s.reveal = Some(reveal);
    out.push(Effect::Redraw(Redraw::All));
    out.push(Effect::Show { key: key.to_owned(), before, skipped, unshown: Box::new(unshown) });
}

/// The game could not be shown because the manager has no place yet: what changed for it goes back.
pub(super) fn not_shown(m: &mut Model, unshown: Unshown, out: &mut Vec<Effect>) {
    m.playing = unshown.playing;
    m.session.reveal = unshown.reveal;
    out.push(Effect::Redraw(Redraw::All));
}

/// Hides what the game that is now shown covers: the manager and the games shown before it.
pub(super) fn reveal(m: &Model, reveal: Reveal, out: &mut Vec<Effect>) {
    for key in reveal.hide.iter().filter(|k| m.playing.as_ref() != Some(*k)) {
        out.push(Effect::Send { key: key.clone(), message: ToMod::Hide });
    }
    if reveal.manager && m.playing.is_some() {
        out.push(Effect::HideManager);
    }
}

/// Hides the game that is played and brings the manager back in its place.
pub(super) fn show_grid(m: &mut Model, out: &mut Vec<Effect>) {
    out.push(Effect::Follow(m.playing.clone()));
    let previous = m.playing.take();
    let pending = m.session.reveal.take().map(|r| r.hide).unwrap_or_default();
    out.push(Effect::Redraw(Redraw::All));
    for key in pending.iter().filter(|k| previous.as_ref() != Some(*k)) {
        out.push(Effect::Send { key: key.clone(), message: ToMod::Hide });
    }
    if let Some(previous) = previous {
        out.push(Effect::Trace(format!("grid {previous}")));
        out.push(Effect::Send { key: previous, message: ToMod::Hide });
    }
    out.push(Effect::ShowManager);
}

pub(super) fn step(m: &mut Model, action: HotkeyAction, out: &mut Vec<Effect>) {
    if action == HotkeyAction::Grid {
        if m.playing.is_some() {
            show_grid(m, out);
        }
        return;
    }
    let target = {
        let order: Vec<&Game> = m.sorted(None).into_iter().filter(|i| i.showable()).collect();
        let at = m.playing.as_ref().and_then(|p| order.iter().position(|i| i.key == *p));
        let n = order.len();
        let pick = |from: usize, forward: bool, want: &dyn Fn(&Game) -> bool| -> Option<String> {
            (1..=n).map(|d| if forward { (from + d) % n } else { (from + n - d % n) % n }).map(|ix| order[ix]).find(|i| want(i)).map(|i| i.key.clone())
        };
        match (action, at) {
            (_, _) if n == 0 => None,
            (HotkeyAction::Next, Some(at)) => pick(at, true, &|_| true),
            (HotkeyAction::Prev, Some(at)) => pick(at, false, &|_| true),
            (HotkeyAction::NextAttention, Some(at)) => pick(at, true, &|i| i.needs_attention()),
            (HotkeyAction::NextAttention, None) => order.iter().find(|i| i.needs_attention()).map(|i| i.key.clone()),
            (_, None) => Some(order[0].key.clone()),
            _ => None,
        }
    };
    if let Some(target) = target {
        play(m, &target, out);
    }
}

/// The account that plays instances alone that name none: the one the user chose, else the only Microsoft account,
/// else the one added last.
pub fn active_account(m: &Model) -> Option<Uuid> {
    m.active_account.filter(|id| m.account(*id).is_some()).or_else(|| {
        let mut microsoft = m.accounts.iter().filter(|a| a.kind == AccountKind::Microsoft);
        match (microsoft.next(), microsoft.next()) {
            (Some(only), None) => Some(only.id),
            _ => m.accounts.last().map(|a| a.id),
        }
    })
}

/// The account `made` is played with alone when none is named: its own default, else the [`active_account`].
pub fn solo_account(m: &Model, made: &Instance) -> Option<Uuid> {
    made.default_account.filter(|id| m.account(*id).is_some()).or_else(|| active_account(m))
}

/// The account a plain Play starts `made` with: the one already playing it alone, else [`solo_account`], or the first
/// account online nowhere that can play while that one plays `made` in a batch or has to sign in again.
pub fn solo_pick(m: &Model, made: &Instance) -> Option<Uuid> {
    let solo = solo_account(m, made)?;
    if let Some(g) = m.solo_games(&made.id).filter(|g| g.phase.is_active()).min_by_key(|g| g.account_id != solo) {
        return Some(g.account_id);
    }
    let busy = |a: Uuid| m.playing_elsewhere(&made.id, a, &fleets::solo_key(made, a)).is_some();
    let free = |a: &Uuid| !m.games.values().any(|g| g.account_id == *a && g.phase.is_active());
    let working = m.accounts.iter().map(|a| a.id).find(|a| free(a) && !m.sign_in_expired(*a));
    if busy(solo) {
        working.or_else(|| m.accounts.iter().map(|a| a.id).find(free))
    } else if m.sign_in_expired(solo) {
        working.or(Some(solo))
    } else {
        Some(solo)
    }
}

/// Makes `id` the active account and keeps it.
pub(super) fn choose_account(m: &mut Model, id: Uuid, out: &mut Vec<Effect>) {
    if m.account(id).is_none() || m.active_account == Some(id) {
        return;
    }
    m.active_account = Some(id);
    out.push(Effect::Redraw(Redraw::All));
    out.push(Effect::SaveActiveAccount(id));
}

/// Makes `account` the default of instance `id`, or leaves it to the active account, and saves that.
pub(super) fn set_default_account(m: &mut Model, id: &str, account: Option<Uuid>, out: &mut Vec<Effect>) {
    if account.is_some_and(|a| m.account(a).is_none()) {
        return;
    }
    let Some(made) = m.instances.iter_mut().find(|made| made.id == id) else { return };
    if made.default_account == account {
        return;
    }
    made.default_account = account;
    out.push(Effect::Redraw(Redraw::All));
    out.push(Effect::SaveDefaultAccount { instance: id.to_owned(), account });
}

/// Lists instance `id` under `group` in the library, trimmed; ungrouped when empty or `None`, and saves that.
pub(super) fn set_group(m: &mut Model, id: &str, group: Option<String>, out: &mut Vec<Effect>) {
    let group = group.map(|g| g.trim().to_owned()).filter(|g| !g.is_empty());
    let Some(made) = m.instances.iter_mut().find(|made| made.id == id) else { return };
    if made.group == group {
        return;
    }
    made.group.clone_from(&group);
    out.push(Effect::Redraw(Redraw::All));
    out.push(Effect::SaveGroup { instance: id.to_owned(), group });
}

/// Plays instance `id` alone with `account`, else its [`solo_account`], as a normal game window; the game's key when there is one.
pub(super) fn play_instance(m: &mut Model, id: &str, account: Option<Uuid>, out: &mut Vec<Effect>) -> Option<String> {
    let picked = m.instance(id).and_then(|made| {
        let account = account.or_else(|| solo_pick(m, made)).filter(|a| m.account(*a).is_some())?;
        let key = fleets::solo_key(made, account);
        let shown = m.games.get(&key).is_some_and(|g| g.phase.is_active());
        Some((key, account, shown))
    });
    let Some((key, account, running)) = picked else {
        out.push(if m.accounts.is_empty() { Effect::AddAccount } else { Effect::ShowInstance(id.to_owned()) });
        return None;
    };
    if running {
        out.push(Effect::ShowInstance(id.to_owned()));
        return Some(key);
    }
    let owner = fleets::solo_owner(id);
    let name = m.account(account).map(|a| a.name.clone()).unwrap_or_default();
    m.games.entry(key.clone()).or_insert_with(|| Game::new(key.clone(), owner.clone(), id.to_owned(), account, name));
    if let Some(made) = m.instances.iter_mut().find(|made| made.id == id) {
        made.last_account = Some(account);
    }
    m.order_seq += 1;
    out.push(Effect::Redraw(Redraw::All));
    fleet::launch(m, &owner, Some(std::slice::from_ref(&key)), fleet::Kick::Plain, out);
    out.push(Effect::RememberAccount { instance: id.to_owned(), account });
    Some(key)
}

/// Plays `id` alone with `account` and opens `quick` right away; a game of it that already runs is left as it is.
pub(super) fn quick_play(m: &mut Model, id: &str, account: Uuid, quick: Quick, out: &mut Vec<Effect>) {
    let Some(key) = m.instance(id).map(|made| fleets::solo_key(made, account)) else { return };
    if m.games.get(&key).is_some_and(|g| g.phase.is_active()) {
        return;
    }
    m.session.quick.insert(key.clone(), quick);
    play_instance(m, id, Some(account), out);
    m.session.quick.remove(&key);
}

/// Plays `instance` as another start of Manycraft or a shortcut asked, and brings the manager up when it cannot or the
/// game already runs; waits for the first load when the data is not there yet.
pub(super) fn request_play(m: &mut Model, instance: String, account: Option<String>, out: &mut Vec<Effect>) {
    if !m.loaded {
        m.session.waiting_plays.push((instance, account));
        return;
    }
    let account = account.as_deref().and_then(|id| id.parse().ok());
    let from = out.len();
    let started = play_instance(m, &instance, account, out);
    if started.is_none() || out[from..].iter().any(|e| matches!(e, Effect::ShowInstance(_))) {
        show_grid(m, out);
    }
}

/// Offers to import the modpack files `paths` as if they were dropped on the window and brings the manager up; waits
/// for the first load when the data is not there yet.
pub(super) fn request_import(m: &mut Model, paths: Vec<std::path::PathBuf>, out: &mut Vec<Effect>) {
    if !m.loaded {
        m.session.waiting_imports.extend(paths);
        return;
    }
    show_grid(m, out);
    out.push(Effect::ImportFiles(paths));
}

#[cfg(test)]
mod tests {
    use super::super::super::effect::Effect;
    use super::super::super::event::{Event, Report};
    use super::super::super::model::{Model, Phase};
    use super::super::super::session::Reveal;
    use super::super::testing::*;
    use crate::core::account::AccountKind;
    use crate::core::ipc::{FromMod, HotkeyAction, ToMod};

    fn hides(fx: &[Effect]) -> Vec<&str> {
        fx.iter().filter_map(|e| if let Effect::Send { key, message: ToMod::Hide } = e { Some(key.as_str()) } else { None }).collect()
    }

    fn message(key: &str, message: FromMod) -> Report {
        Report::Mod { key: key.to_owned(), message }
    }

    #[test]
    fn closing_a_game_that_is_not_played_hides_only_it() {
        let s = settings();
        let (mut m, key) = setup(Phase::Menu, AccountKind::Offline, &[]);
        m.playing = Some("other".into());
        let fx = report(&mut m, &s, message(&key, FromMod::Hotkey { action: HotkeyAction::Grid }));
        assert!(!fx.iter().any(|e| matches!(e, Effect::ShowManager | Effect::Follow(_))));
        assert_eq!(hides(&fx), [key.as_str()]);
        assert_eq!(fx.iter().filter(|e| matches!(e, Effect::Send { .. })).count(), 1);
        assert_eq!(m.playing.as_deref(), Some("other"));
    }

    #[test]
    fn a_stopping_game_is_not_shown() {
        let (mut m, key) = setup(Phase::Menu, AccountKind::Offline, &[]);
        m.games.get_mut(&key).unwrap().stopping = true;
        let mut fx = Vec::new();
        super::play(&mut m, &key, &mut fx);
        assert!(m.playing.is_none() && fx.is_empty());
    }

    #[test]
    fn the_shown_game_reveals_once() {
        let s = settings();
        let (mut m, key) = setup(Phase::Menu, AccountKind::Offline, &[]);
        m.playing = Some(key.clone());
        m.session.reveal = Some(Reveal { key: key.clone(), hide: vec!["before".into()], manager: true });
        let fx = report(&mut m, &s, message("before", FromMod::Window { visible: true, focused: false }));
        assert!(hides(&fx).is_empty() && !fx.iter().any(|e| matches!(e, Effect::HideManager)) && m.session.reveal.is_some());
        let fx = report(&mut m, &s, message(&key, FromMod::Window { visible: true, focused: false }));
        assert_eq!(hides(&fx), ["before"]);
        assert!(fx.iter().any(|e| matches!(e, Effect::HideManager)));
        assert!(m.session.reveal.is_none());
    }

    #[test]
    fn hotkeys_from_the_game_still_covering_count() {
        let s = settings();
        let (mut m, key) = setup(Phase::Menu, AccountKind::Offline, &[]);
        m.playing = Some("next".into());
        m.session.reveal = Some(Reveal { key: "next".into(), hide: vec![key.clone()], manager: false });
        let fx = report(&mut m, &s, message(&key, FromMod::Hotkey { action: HotkeyAction::Grid }));
        assert!(fx.iter().any(|e| matches!(e, Effect::ShowManager)));
        assert!(m.playing.is_none());
    }

    #[test]
    fn a_play_request_from_another_start_is_kept_for_the_manager() {
        let s = settings();
        let (mut m, _) = setup(Phase::Stopped, AccountKind::Offline, &[]);
        let fx = report(&mut m, &s, Report::PlayRequest { instance: "abc".into(), account: Some("acc".into()) });
        assert_eq!(m.session.waiting_plays, vec![("abc".to_owned(), Some("acc".to_owned()))]);
        assert!(!fx.iter().any(|e| matches!(e, Effect::ShowManager)));
    }

    #[test]
    fn an_import_request_waits_for_the_first_load_then_shows_the_manager_and_offers_the_file() {
        let s = settings();
        let (mut m, _) = setup(Phase::Stopped, AccountKind::Offline, &[]);
        m.loaded = false;
        let (one, two) = (std::path::PathBuf::from("Farm.mrpack"), std::path::PathBuf::from("Mine.zip"));
        report(&mut m, &s, Report::ImportRequest { paths: vec![one.clone()] });
        let fx = report(&mut m, &s, Report::ImportRequest { paths: vec![two.clone()] });
        assert_eq!(m.session.waiting_imports, [one.clone(), two.clone()]);
        assert!(!fx.iter().any(|e| matches!(e, Effect::ImportFiles(_) | Effect::ShowManager)));
        let fx = adopt(&mut m, &s, Vec::new());
        assert!(m.session.waiting_imports.is_empty());
        let shown = fx.iter().position(|e| matches!(e, Effect::ShowManager)).expect("the manager comes up");
        let offered = fx.iter().position(|e| matches!(e, Effect::ImportFiles(p) if *p == [one.clone(), two.clone()])).expect("all files are offered together");
        assert!(shown < offered);
        let fx = adopt(&mut m, &s, Vec::new());
        assert!(!fx.iter().any(|e| matches!(e, Effect::ImportFiles(_))), "once");
    }

    #[test]
    fn an_import_request_after_the_load_is_offered_at_once() {
        let s = settings();
        let (mut m, _) = setup(Phase::Stopped, AccountKind::Offline, &[]);
        m.loaded = true;
        let fx = run(&mut m, &s, std::time::Instant::now(), Event::RequestImport { paths: vec!["Farm.mrpack".into()] });
        assert!(fx.iter().any(|e| matches!(e, Effect::ShowManager)));
        assert_eq!(fx.iter().filter(|e| matches!(e, Effect::ImportFiles(_))).count(), 1);
    }

    #[test]
    fn a_second_start_brings_the_manager_back() {
        let s = settings();
        let (mut m, _) = setup(Phase::Stopped, AccountKind::Offline, &[]);
        let fx = report(&mut m, &s, Report::Reopen);
        assert!(fx.iter().any(|e| matches!(e, Effect::ShowManager)));
    }

    #[test]
    fn an_instance_never_played_plays_with_the_only_microsoft_account_else_the_newest() {
        use crate::core::account::Account;
        let (mut m, _) = setup(Phase::Stopped, AccountKind::Offline, &[]);
        let made = m.instances[0].clone();
        let add = |m: &mut super::super::super::model::Model, n: u128, kind: AccountKind| m.accounts.push(Account { id: uuid::Uuid::from_u128(n), name: format!("A{n}"), kind, proxy: None, color: None });
        assert_eq!(super::solo_account(&m, &made), Some(m.accounts[0].id), "the only account");
        add(&mut m, 20, AccountKind::Offline);
        assert_eq!(super::solo_account(&m, &made), Some(uuid::Uuid::from_u128(20)), "the account added last");
        add(&mut m, 30, AccountKind::Microsoft);
        add(&mut m, 40, AccountKind::Offline);
        assert_eq!(super::solo_account(&m, &made), Some(uuid::Uuid::from_u128(30)), "the only Microsoft account beats newer offline ones");
        add(&mut m, 50, AccountKind::Microsoft);
        assert_eq!(super::solo_account(&m, &made), Some(uuid::Uuid::from_u128(50)), "with two Microsoft accounts the newest");
        let mut played = made.clone();
        played.last_account = Some(uuid::Uuid::from_u128(20));
        assert_eq!(super::solo_account(&m, &played), Some(uuid::Uuid::from_u128(50)), "the last account no longer decides");
        m.active_account = Some(uuid::Uuid::from_u128(40));
        assert_eq!(super::solo_account(&m, &played), Some(uuid::Uuid::from_u128(40)), "the active account wins over the guess");
        played.default_account = Some(uuid::Uuid::from_u128(20));
        assert_eq!(super::solo_account(&m, &played), Some(uuid::Uuid::from_u128(20)), "the instance's default wins over the active account");
        played.default_account = Some(uuid::Uuid::from_u128(99));
        m.active_account = Some(uuid::Uuid::from_u128(98));
        assert_eq!(super::solo_account(&m, &played), Some(uuid::Uuid::from_u128(50)), "removed accounts fall back to the guess");
    }

    #[test]
    fn an_expired_active_account_hands_play_to_a_working_one() {
        let (mut m, key) = setup(Phase::Stopped, AccountKind::Offline, &[]);
        let (expired, other) = (m.accounts[0].id, uuid::Uuid::from_u128(20));
        m.accounts.push(crate::core::account::Account { id: other, name: "Zwei".into(), kind: AccountKind::Offline, proxy: None, color: None });
        m.active_account = Some(expired);
        let made = m.instances[0].clone();
        assert_eq!(super::solo_pick(&m, &made), Some(expired));
        m.games.get_mut(&key).unwrap().phase = Phase::LoginNeeded;
        assert_eq!(super::solo_pick(&m, &made), Some(other), "a working account plays instead");
        assert_eq!(m.active_account, Some(expired), "without switching the active one");
        let fx = run(&mut m, &settings(), std::time::Instant::now(), Event::PlayInstance { instance: made.id.clone(), account: None });
        assert!(fx.iter().any(|e| matches!(e, Effect::Start { accounts, .. } if accounts.iter().any(|a| a.id == other))), "{fx:?}");
        assert_eq!(super::solo_pick(&m, &made), Some(other), "a second Play shows the running one");
        m.games.retain(|_, g| !g.alone());
        let third = uuid::Uuid::from_u128(30);
        m.accounts.push(crate::core::account::Account { id: third, name: "Drei".into(), kind: AccountKind::Offline, proxy: None, color: None });
        let mut online = m.games[&key].clone();
        online.key = "drei".into();
        online.account_id = third;
        online.instance_id = "anders".into();
        online.phase = Phase::Menu;
        m.games.insert(online.key.clone(), online);
        let mut second = m.games[&key].clone();
        second.key = "zwei".into();
        second.account_id = other;
        m.games.insert(second.key.clone(), second);
        assert_eq!(super::solo_pick(&m, &made), Some(expired), "with no working account it stays, to sign in");
    }

    fn play_alone(m: &mut super::super::super::model::Model, s: &crate::core::settings::Settings) -> (String, Vec<Effect>) {
        let alone = uuid::Uuid::from_u128(8);
        m.accounts.push(crate::core::account::Account { id: alone, name: "Solo".into(), kind: AccountKind::Offline, proxy: None, color: None });
        m.active_account = Some(alone);
        let instance = m.instances[0].id.clone();
        let fx = run(m, s, std::time::Instant::now(), Event::PlayInstance { instance, account: None });
        let key = m.games.values().find(|g| g.alone()).expect("a game played alone").key.clone();
        (key, fx)
    }

    #[test]
    fn quick_play_opens_its_world_once_and_raise_only_reaches_games_played_alone() {
        let s = settings();
        let (mut m, batch_key) = setup(Phase::Menu, AccountKind::Offline, &[]);
        let alone = uuid::Uuid::from_u128(8);
        m.accounts.push(crate::core::account::Account { id: alone, name: "Solo".into(), kind: AccountKind::Offline, proxy: None, color: None });
        let instance = m.instances[0].id.clone();
        let world = super::Quick::World("Insel".into());
        let fx = run(&mut m, &s, std::time::Instant::now(), Event::QuickPlay { instance: instance.clone(), account: alone, quick: world.clone() });
        assert!(fx.iter().any(|e| matches!(e, Effect::Start { target, .. } if target.batch.is_none() && target.quick.as_ref() == Some(&world))), "{fx:?}");
        assert!(m.session.quick.is_empty(), "used once");
        let key = m.games.values().find(|g| g.alone()).unwrap().key.clone();
        let fx = run(&mut m, &s, std::time::Instant::now(), Event::QuickPlay { instance: instance.clone(), account: alone, quick: super::Quick::Server("x.example".into()) });
        assert!(fx.is_empty() && m.session.quick.is_empty(), "a running game is left as it is");
        let fx = run(&mut m, &s, std::time::Instant::now(), Event::Raise(key.clone()));
        assert!(matches!(fx.as_slice(), [Effect::Raise(k)] if *k == key));
        assert!(run(&mut m, &s, std::time::Instant::now(), Event::Raise(batch_key)).is_empty(), "games of a batch are swapped in, never raised");
    }

    #[test]
    fn a_game_played_alone_starts_as_a_normal_window_and_never_swaps_in() {
        let mut s = settings();
        s.phone.enabled = true;
        let (mut m, batch_key) = setup(Phase::Menu, AccountKind::Offline, &[]);
        let (key, fx) = play_alone(&mut m, &s);
        assert!(fx.iter().any(|e| matches!(e, Effect::Start { target, .. } if target.batch.is_none())));
        assert!(!fx.iter().any(|e| matches!(e, Effect::Show { .. } | Effect::HideManager | Effect::Place(_))));
        report(&mut m, &s, Report::Connected { key: key.clone(), pid: 7 });
        let fx = report(&mut m, &s, state(&key, crate::core::ipc::StateKind::Menu, None, None));
        assert!(!fx.iter().any(|e| matches!(e, Effect::Show { .. } | Effect::HideManager | Effect::Place(_))), "{fx:?}");
        assert!(hides(&fx).is_empty());
        let fx = run(&mut m, &s, std::time::Instant::now(), Event::Play(key.clone()));
        assert!(fx.is_empty() && m.playing.is_none(), "Play never swaps a game played alone in");
        let instance = m.instances[0].id.clone();
        let fx = run(&mut m, &s, std::time::Instant::now(), Event::PlayInstance { instance, account: None });
        assert!(!fx.iter().any(|e| matches!(e, Effect::Start { .. } | Effect::Show { .. })), "playing it again leaves the running game be");
        assert!(fx.iter().any(|e| matches!(e, Effect::ShowInstance(_))), "and shows where it runs");
        let instance = m.instances[0].id.clone();
        m.loaded = true;
        let fx = report(&mut m, &s, Report::PlayRequest { instance, account: None });
        assert!(fx.iter().any(|e| matches!(e, Effect::ShowManager)) && !fx.iter().any(|e| matches!(e, Effect::Start { .. })), "a shortcut to it brings the manager up where it runs");
        let fx = report(&mut m, &s, Report::Mod { key: key.clone(), message: FromMod::Closing });
        assert!(m.games[&key].stopping && !fx.iter().any(|e| matches!(e, Effect::Closed(_) | Effect::ShowManager)), "quitting it is a normal quit, nothing to undo");
        m.games.get_mut(&key).unwrap().stopping = false;
        let fx = report(&mut m, &s, message(&key, FromMod::Hotkey { action: HotkeyAction::Grid }));
        assert!(!fx.iter().any(|e| matches!(e, Effect::Show { .. } | Effect::Send { .. } | Effect::ShowManager)), "its hotkeys switch and hide nothing");
        m.games.get_mut(&key).unwrap().phase = Phase::Menu;
        let _fx = report(&mut m, &s, state(&key, crate::core::ipc::StateKind::Disconnected, Some("mc.example"), Some(crate::core::ipc::DisconnectCause::Banned)));
        assert!(m.session.alerts.is_empty() && m.session.phone.next_due().is_none(), "its trouble shows on its instance page, not as an alert or on the phone");
        m.games.get_mut(&key).unwrap().phase = Phase::Playing { server: "mc.example".into(), since: std::time::Instant::now() };
        report(&mut m, &s, state(&key, crate::core::ipc::StateKind::Disconnected, Some("mc.example"), Some(crate::core::ipc::DisconnectCause::ServerDown)));
        assert!(m.session.phone.next_due().is_none(), "nor does a drop it reconnects from");
        m.playing = Some(batch_key.clone());
        let fx = run(&mut m, &s, std::time::Instant::now(), Event::Step(HotkeyAction::Next));
        assert!(!fx.iter().any(|e| matches!(e, Effect::Show { key: k, .. } if *k == key)), "stepping skips it");
    }

    #[test]
    fn a_game_played_alone_that_was_picked_up_again_stays_visible() {
        let s = settings();
        let (mut m, _) = setup(Phase::Stopped, AccountKind::Offline, &[]);
        let (key, _) = play_alone(&mut m, &s);
        m.session.adopted.insert(key.clone());
        let env = super::super::Env::new(std::time::Instant::now(), 1_700_000_000, 7, &s, true);
        let fx = super::super::reduce(&mut m, &env, Event::Reports(vec![Report::Connected { key: key.clone(), pid: 7 }]));
        assert!(hides(&fx).is_empty());
        assert!(!m.session.unplaced.contains(&key));
        let plan = super::super::previews::plan(&m, crate::core::settings::PreviewRate::Normal);
        assert!(!plan.contains_key(&key), "no preview is captured for it");
        m.games.get_mut(&key).unwrap().phase = Phase::Crashed { code: Some(1) };
        assert_eq!(m.attention_count(None), 0, "its crash shows on its instance page, not in the grid's count");
    }

    #[test]
    fn a_group_is_trimmed_saved_and_cleared_by_an_empty_name() {
        let s = settings();
        let (mut m, _) = setup(Phase::Stopped, AccountKind::Offline, &[]);
        let instance = m.instances[0].id.clone();
        let set = |m: &mut Model, group: Option<&str>| run(m, &s, std::time::Instant::now(), Event::SetGroup { instance: instance.clone(), group: group.map(str::to_owned) });
        let fx = set(&mut m, Some("  Farmen "));
        assert_eq!(m.instances[0].group.as_deref(), Some("Farmen"));
        assert!(fx.iter().any(|e| matches!(e, Effect::SaveGroup { group: Some(g), .. } if g == "Farmen")));
        assert!(set(&mut m, Some("Farmen")).is_empty(), "the same group changes nothing");
        let fx = set(&mut m, Some("   "));
        assert_eq!(m.instances[0].group, None);
        assert!(fx.iter().any(|e| matches!(e, Effect::SaveGroup { group: None, .. })));
        assert!(run(&mut m, &s, std::time::Instant::now(), Event::SetGroup { instance: "none".into(), group: Some("x".into()) }).is_empty());
    }

    #[test]
    fn the_active_account_and_an_instance_default_are_chosen_and_kept() {
        let s = settings();
        let (mut m, _) = setup(Phase::Stopped, AccountKind::Offline, &[]);
        let id = m.accounts[0].id;
        let fx = run(&mut m, &s, std::time::Instant::now(), Event::ChooseAccount(id));
        assert_eq!(m.active_account, Some(id));
        assert!(fx.iter().any(|e| matches!(e, Effect::SaveActiveAccount(a) if *a == id)));
        assert!(run(&mut m, &s, std::time::Instant::now(), Event::ChooseAccount(id)).is_empty(), "choosing it again changes nothing");
        assert!(run(&mut m, &s, std::time::Instant::now(), Event::ChooseAccount(uuid::Uuid::from_u128(99))).is_empty(), "an unknown account is ignored");
        let instance = m.instances[0].id.clone();
        let fx = run(&mut m, &s, std::time::Instant::now(), Event::SetDefaultAccount { instance: instance.clone(), account: Some(id) });
        assert_eq!(m.instances[0].default_account, Some(id));
        assert!(fx.iter().any(|e| matches!(e, Effect::SaveDefaultAccount { instance: i, account: Some(a) } if *i == instance && *a == id)));
        assert!(run(&mut m, &s, std::time::Instant::now(), Event::SetDefaultAccount { instance: instance.clone(), account: Some(uuid::Uuid::from_u128(99)) }).is_empty());
        let fx = run(&mut m, &s, std::time::Instant::now(), Event::SetDefaultAccount { instance: instance.clone(), account: None });
        assert_eq!(m.instances[0].default_account, None);
        assert!(fx.iter().any(|e| matches!(e, Effect::SaveDefaultAccount { account: None, .. })));
    }

    #[test]
    fn a_show_that_finds_no_place_leaves_everything_as_it_was() {
        let s = settings();
        let (mut m, key) = setup(Phase::Menu, AccountKind::Offline, &[]);
        let fx = run(&mut m, &s, std::time::Instant::now(), super::super::super::event::Event::Play(key.clone()));
        let Some(Effect::Show { unshown, .. }) = fx.into_iter().find(|e| matches!(e, Effect::Show { .. })) else { panic!("no show") };
        run(&mut m, &s, std::time::Instant::now(), super::super::super::event::Event::NotShown(unshown));
        assert!(m.playing.is_none() && m.session.reveal.is_none());
    }
}