use std::collections::HashSet;
use std::time::Duration;

use super::super::effect::{Effect, Redraw};
use super::super::event::Loaded;
use super::super::model::{Game, Model, Phase};
use super::super::phase::Why;
use super::{Env, fleet as launching, games, go, show};
use crate::core::fleet::{self, Adoption};

const START_WAITS_FOR: Duration = Duration::from_secs(10);

pub(super) fn loaded(m: &mut Model, env: &Env, loaded: Loaded, out: &mut Vec<Effect>) {
    let Loaded { data, logs, problems, recovered, keep, adopted, resume, measured, playtime } = loaded;
    m.playtime.restore(playtime);
    for (batch, mb) in measured {
        m.measured.entry(batch).or_insert(mb);
    }
    if let Some(text) = recovered {
        let s = &mut m.session;
        s.notice = Some(s.notice.take().map_or(text.clone(), |before| format!("{before} {text}")));
    }
    let notice = if data.is_ok() { m.session.notice.take() } else { None };
    let notice = if problems.is_empty() { notice } else { Some(notice.into_iter().fold(problems.join("\n"), |p, n| format!("{p}\n{n}"))) };
    for (key, log) in logs {
        m.history.entry(key).or_insert(log);
    }
    match data {
        Ok((accounts, batches, instances)) => {
            let before = if m.loaded { show::active_account(m) } else { None };
            m.accounts = accounts;
            m.batches = batches;
            m.instances = instances;
            m.active_account = env.settings.active_account;
            keep_active(m, before, out);
            m.loaded = true;
            m.error = if keep { notice.or(m.error.take()) } else { notice };
        }
        Err(e) => m.error = Some(e),
    }
    rebuild(m);
    out.push(Effect::Redraw(Redraw::All));
    out.push(Effect::Retain);
    if m.loaded && !adopted.is_empty() {
        adopt(m, env, adopted, out);
    }
    let known: Vec<(String, String)> = m.games.values().map(|i| (i.key.clone(), i.name.clone())).collect();
    let first = !m.session.refreshed;
    let to_check = m.accounts.iter().filter(|a| first || m.games.values().any(|i| i.account_id == a.id && i.phase == Phase::LoginNeeded)).cloned().collect();
    let bare = m.games.values().filter(|i| !m.frames.contains_key(&i.key)).map(|i| i.key.clone()).collect();
    out.push(Effect::LoadStills(bare));
    out.push(Effect::Known(known));
    out.push(Effect::Refresh(to_check));
    m.session.refreshed = true;
    games::tell_games(m, env, out);
    if m.loaded {
        for (instance, account) in std::mem::take(&mut m.session.waiting_plays) {
            show::request_play(m, instance, account, out);
        }
        let waiting = std::mem::take(&mut m.session.waiting_imports);
        if !waiting.is_empty() {
            show::request_import(m, waiting, out);
        }
    }
    for (batch, since) in std::mem::take(&mut m.session.waiting_starts) {
        if env.now.saturating_duration_since(since) > START_WAITS_FOR {
            continue;
        }
        if super::startable(m, &batch) {
            launching::launch(m, &batch, None, launching::Kick::Plain, out);
        } else {
            m.session.waiting_starts.push((batch, since));
        }
    }
    if m.loaded && !resume.is_empty() {
        launching::start_keys(m, &resume, out);
    }
}

/// Keeps `before` active when a reload would hand the guess to an account just added, so adding an account never
/// switches the one instances play with.
fn keep_active(m: &mut Model, before: Option<uuid::Uuid>, out: &mut Vec<Effect>) {
    let chosen = m.active_account.is_some_and(|id| m.account(id).is_some());
    if let Some(id) = before
        && !chosen
        && m.account(id).is_some()
        && show::active_account(m) != Some(id)
    {
        show::choose_account(m, id, out);
    }
}

/// Makes the games match the batches and accounts, keeping what runs and what was played alone.
fn rebuild(m: &mut Model) {
    let mut keep: HashSet<String> = HashSet::new();
    for batch in &m.batches {
        for id in &batch.accounts {
            let Some(account) = m.accounts.iter().find(|a| a.id == *id) else { continue };
            let key = fleet::instance_key(batch, *id);
            keep.insert(key.clone());
            let game = m.games.entry(key.clone()).or_insert_with(|| Game::new(key, batch.id.clone(), batch.instance_id.clone(), *id, account.name.clone()));
            game.name = account.name.clone();
            if !game.phase.is_running() {
                game.instance_id.clone_from(&batch.instance_id);
            }
        }
    }
    let instances = &m.instances;
    let accounts = &m.accounts;
    m.games.retain(|k, i| {
        let solo = i.batch_id == fleet::solo_owner(&i.instance_id) && instances.iter().any(|made| made.id == i.instance_id) && accounts.iter().any(|a| a.id == i.account_id);
        keep.contains(k) || i.phase.is_running() || (solo && !matches!(i.phase, Phase::Stopped))
    });
    let games = &m.games;
    m.history.retain(|k, _| games.contains_key(k));
    m.frames.retain(|k, _| games.contains_key(k));
    m.moments.retain(|k, _| games.contains_key(k));
    m.order_seq += 1;
}

/// Drops the stopped games whose account left their batch while they ran; they stayed only until they stopped.
pub(super) fn drop_left(m: &mut Model) {
    let before = m.games.len();
    let batches = &m.batches;
    m.games.retain(|_, g| g.phase != Phase::Stopped || g.alone() || batches.iter().any(|b| b.id == g.batch_id && b.accounts.contains(&g.account_id)));
    if m.games.len() != before {
        let games = &m.games;
        m.history.retain(|k, _| games.contains_key(k));
        m.frames.retain(|k, _| games.contains_key(k));
        m.moments.retain(|k, _| games.contains_key(k));
        m.order_seq += 1;
    }
}

/// Takes over the games an earlier manager launched that still run; those without a tile are let go.
fn adopt(m: &mut Model, env: &Env, adopted: Vec<Adoption>, out: &mut Vec<Effect>) {
    let (mut placed, mut dropped) = (Vec::new(), Vec::new());
    for a in adopted {
        if a.batch.is_none() && !m.games.contains_key(&a.key) {
            let Some(name) = m.account(a.account).map(|account| account.name.clone()) else {
                dropped.push(a.key);
                continue;
            };
            m.games.insert(a.key.clone(), Game::new(a.key.clone(), fleet::solo_owner(&a.instance), a.instance.clone(), a.account, name));
        }
        let Some(i) = m.games.get_mut(&a.key) else {
            dropped.push(a.key);
            continue;
        };
        i.hint.link_lost = !a.plain;
        i.headless = a.headless;
        let alone = i.alone() || a.headless;
        let s = &mut m.session;
        s.pids.insert(a.key.clone(), a.pid);
        s.joined.insert(a.key.clone());
        s.started.insert(a.key.clone(), env.now);
        s.adopted.insert(a.key.clone());
        s.foreign.insert(a.key.clone());
        if env.place_windows && !alone {
            s.unplaced.insert(a.key.clone());
        }
        let phase = if a.plain { Phase::Plain } else { Phase::Menu };
        go(m, &a.key, phase, Why::Adopt, out);
        placed.push(a.key);
    }
    out.push(Effect::Settle { placed, dropped });
    m.order_seq += 1;
    out.push(Effect::Redraw(Redraw::All));
}

#[cfg(test)]
mod tests {
    use super::super::super::effect::Effect;
    use super::super::super::model::Phase;
    use super::super::testing::*;
    use crate::core::account::AccountKind;
    use crate::core::fleet::Adoption;

    fn reload(m: &mut crate::app::model::Model, s: &crate::core::settings::Settings, accounts: Vec<crate::core::account::Account>) -> Vec<Effect> {
        let data = Ok((accounts, m.batches.clone(), m.instances.clone()));
        let loaded = super::super::super::event::Loaded { data, logs: Vec::new(), problems: Vec::new(), recovered: None, keep: false, adopted: Vec::new(), resume: Vec::new(), measured: std::collections::HashMap::new(), playtime: std::collections::HashMap::new() };
        run(m, s, std::time::Instant::now(), super::super::super::event::Event::Loaded(Box::new(loaded)))
    }

    #[test]
    fn adding_an_account_keeps_the_active_one() {
        let s = settings();
        let (mut m, _) = setup(Phase::Stopped, AccountKind::Offline, &[]);
        m.loaded = true;
        let first = m.accounts[0].id;
        assert_eq!(super::show::active_account(&m), Some(first));
        let mut accounts = m.accounts.clone();
        accounts.push(crate::core::account::Account { id: uuid::Uuid::from_u128(77), name: "Neu".into(), kind: AccountKind::Offline, proxy: None, color: None });
        let fx = reload(&mut m, &s, accounts.clone());
        assert_eq!(super::show::active_account(&m), Some(first), "the new account does not take over");
        assert!(fx.iter().any(|e| matches!(e, Effect::SaveActiveAccount(a) if *a == first)));
        accounts.retain(|a| a.id != first);
        reload(&mut m, &s, accounts);
        assert_eq!(super::show::active_account(&m), Some(uuid::Uuid::from_u128(77)), "a removed active account falls back");
    }

    #[test]
    fn connections_written_down_before_a_restart_connect_again_with_the_conduct_their_batch_accepted() {
        use super::super::super::event::{Event, Loaded};
        use crate::core::batch::RunMode;

        let s = settings();
        let (mut m, key) = setup(Phase::Stopped, AccountKind::Offline, &[]);
        m.batches[0].mode = RunMode::Connection;
        m.batches[0].server = Some("mc.example".into());
        m.batches[0].accept_conduct("MC.example", "aa11");
        let loaded = |resume: Vec<String>, m: &super::super::super::model::Model| {
            let data = Ok((m.accounts.clone(), m.batches.clone(), m.instances.clone()));
            Event::Loaded(Box::new(Loaded { data, logs: Vec::new(), problems: Vec::new(), recovered: None, keep: false, adopted: Vec::new(), resume, measured: std::collections::HashMap::new(), playtime: std::collections::HashMap::new() }))
        };
        let event = loaded(Vec::new(), &m);
        assert!(!run(&mut m, &s, std::time::Instant::now(), event).iter().any(|e| matches!(e, Effect::Start { .. })), "nothing written down, nothing starts");
        let event = loaded(vec![key.clone(), "removed".into()], &m);
        let fx = run(&mut m, &s, std::time::Instant::now(), event);
        let starts: Vec<_> = fx.iter().filter_map(|e| if let Effect::Start { target, accounts, .. } = e { Some((target, accounts)) } else { None }).collect();
        let [(target, accounts)] = starts.as_slice() else { panic!("expected one start, got {}", starts.len()) };
        assert!(target.connection_only());
        assert_eq!(target.batch.as_ref().map(|b| b.conduct_hashes("mc.example")), Some(vec!["aa11".to_owned()]));
        assert_eq!(accounts.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["AltOne"]);
    }

    #[test]
    fn a_batch_started_before_a_load_knows_it_starts_with_the_load() {
        let s = settings();
        let (mut m, _) = setup(Phase::Stopped, AccountKind::Offline, &[]);
        let batch = m.batches.remove(0);
        m.games.clear();
        let now = std::time::Instant::now();
        let fx = run(&mut m, &s, now, super::super::super::event::Event::StartBatch(batch.id.clone()));
        assert!(!fx.iter().any(|e| matches!(e, Effect::Start { .. })));
        m.batches.push(batch.clone());
        let fx = adopt(&mut m, &s, Vec::new());
        assert!(fx.iter().any(|e| matches!(e, Effect::Start { owner, .. } if *owner == batch.id)), "starts once the load knows the batch");
        assert!(m.session.waiting_starts.is_empty());
        let fx = adopt(&mut m, &s, Vec::new());
        assert!(!fx.iter().any(|e| matches!(e, Effect::Start { .. })), "only once");
    }

    #[test]
    fn a_batch_known_before_its_games_waits_for_them_and_a_solo_start_runs_at_once() {
        let s = settings();
        let (mut m, _) = setup(Phase::Stopped, AccountKind::Offline, &[]);
        let batch = m.batches[0].id.clone();
        let games = std::mem::take(&mut m.games);
        let now = std::time::Instant::now();
        let fx = run(&mut m, &s, now, super::super::super::event::Event::StartBatch(batch.clone()));
        assert!(!fx.iter().any(|e| matches!(e, Effect::Start { .. })));
        assert_eq!(m.session.waiting_starts.len(), 1, "waits for the games the next load builds");
        m.games = games;
        m.session.waiting_starts.clear();
        let solo = crate::core::fleet::solo_owner(&m.batches[0].instance_id);
        let key = m.games.keys().next().cloned().unwrap();
        m.batches.clear();
        let mut game = m.games.remove(&key).unwrap();
        m.games.clear();
        game.batch_id = solo.clone();
        m.games.insert(key, game.clone());
        game.key = m.target(&solo).unwrap().key(game.account_id);
        m.games.clear();
        m.games.insert(game.key.clone(), game);
        let fx = run(&mut m, &s, now, super::super::super::event::Event::StartBatch(solo.clone()));
        assert!(m.session.waiting_starts.is_empty(), "a solo owner is never queued");
        assert!(fx.iter().any(|e| matches!(e, Effect::Start { owner, .. } if *owner == solo)));
    }

    #[test]
    fn a_start_for_a_batch_that_never_shows_up_is_dropped_after_a_while() {
        let s = settings();
        let (mut m, _) = setup(Phase::Stopped, AccountKind::Offline, &[]);
        let long_ago = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(11)).unwrap();
        m.session.waiting_starts.push(("missing".into(), std::time::Instant::now()));
        adopt(&mut m, &s, Vec::new());
        assert_eq!(m.session.waiting_starts.len(), 1, "kept while it may still come");
        m.session.waiting_starts = vec![("missing".into(), long_ago)];
        adopt(&mut m, &s, Vec::new());
        assert!(m.session.waiting_starts.is_empty());
    }

    #[test]
    fn adopted_games_without_a_tile_are_let_go_and_the_rest_may_talk() {
        let s = settings();
        let (mut m, key) = setup(Phase::Stopped, AccountKind::Offline, &[]);
        let game = &m.games[&key];
        let (batch, instance, account) = (game.batch_id.clone(), game.instance_id.clone(), game.account_id);
        let gone = Adoption { key: "removed-member".into(), batch: Some(batch.clone()), instance: instance.clone(), account, pid: 2, plain: false, headless: false };
        let stranger = Adoption { key: "solo-of-deleted-account".into(), batch: None, instance: instance.clone(), account: uuid::Uuid::from_u128(99), pid: 3, plain: false, headless: false };
        let fx = adopt(&mut m, &s, vec![Adoption { key: key.clone(), batch: Some(batch), instance, account, pid: 1, plain: false, headless: false }, gone, stranger]);
        let Some(Effect::Settle { placed, dropped }) = fx.iter().find(|e| matches!(e, Effect::Settle { .. })) else { panic!("no settle") };
        assert_eq!(placed, std::slice::from_ref(&key));
        assert_eq!(dropped, &["removed-member", "solo-of-deleted-account"]);
        assert!(!m.games.contains_key("removed-member") && !m.session.pids.contains_key("removed-member"));
    }
}