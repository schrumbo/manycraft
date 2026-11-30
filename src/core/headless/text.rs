//! Chat components as the game sends them (JSON at login, NBT later), turned into plain text, styled runs and the
//! translation keys the disconnect classifier reads.

use serde_json::{Map, Value};

use super::v777::TEXTS;
use crate::core::chat_text::{self, Action, Run};

/// The game's NBT nests at most 512 containers; a component walks one level per container.
const MAX_DEPTH: usize = 520;
const MAX_CHARS: usize = 8192;
const MAX_VISITS: usize = 4096;
const MAX_KEYS: usize = 16;
const MAX_EVENTS: usize = 64;
const MAX_PIECES: usize = 128;
const MAX_TIP_RUNS: usize = 32;
const MAX_TIP_CHARS: usize = 512;

/// A component read for the manager: its text, its styled runs and every translation key in it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    pub runs: Vec<Run>,
    pub keys: Vec<String>,
}

/// A line being read: what is read so far, the events its styles point to, the style of its last run, and whether it is a
/// tooltip, which has no events of its own.
#[derive(Default)]
struct Out {
    line: Line,
    events: Vec<Event>,
    last: Option<Style>,
    nested: bool,
    builtin_only: bool,
}

impl std::ops::Deref for Out {
    type Target = Line;

    fn deref(&self) -> &Line {
        &self.line
    }
}

impl std::ops::DerefMut for Out {
    fn deref_mut(&mut self) -> &mut Line {
        &mut self.line
    }
}

/// What a click and a hover on a stretch of a component do.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Event {
    act: Option<Action>,
    tip: Vec<Run>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Style {
    color: Option<u32>,
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    event: Option<usize>,
}

/// Reads `component`.
pub fn line(component: &Value) -> Line {
    let mut left = MAX_VISITS;
    read(component, false, &mut left)
}

/// The text of `component` with every translation in the built-in English, whatever the app's language; what the
/// disconnect classifier reads.
pub fn plain_english(component: &Value) -> String {
    let mut left = MAX_VISITS;
    read_with(component, false, &mut left, true).text
}

fn read(component: &Value, nested: bool, left: &mut usize) -> Line {
    read_with(component, nested, left, false)
}

fn read_with(component: &Value, nested: bool, left: &mut usize, builtin_only: bool) -> Line {
    let mut out = Out { nested, builtin_only, ..Out::default() };
    let mut work = vec![Work::Value(component, Style::default(), 0)];
    while let Some(item) = work.pop() {
        if out.text.len() >= MAX_CHARS {
            break;
        }
        match item {
            Work::Text(text, style) => push(&mut out, text, style),
            Work::Value(value, style, depth) => visit(value, style, depth, &mut out, left, &mut work),
        }
    }
    out.line
}

/// What a component still has to show, in the order it shows it; a stack of these replaces recursion, so the deepest
/// component the game accepts takes no more stack than a shallow one.
enum Work<'a> {
    Value(&'a Value, Style, usize),
    Text(&'a str, Style),
}

/// The style `component` (or a style compound) sets at its top level, as a run without text.
pub fn style(component: &Value) -> Run {
    let style = match component {
        Value::Object(map) => styled(map, Style::default(), None, &mut 0),
        _ => Style::default(),
    };
    Run { text: String::new(), color: style.color, bold: style.bold, italic: style.italic, underline: style.underline, strike: style.strike, ..Run::default() }
}

/// The English text of translation `key` with `args` filled in, as the game would show it.
pub fn translate(key: &str, args: &[Value]) -> Line {
    let mut map = Map::new();
    map.insert("translate".into(), Value::String(key.into()));
    map.insert("with".into(), Value::Array(args.to_vec()));
    line(&Value::Object(map))
}

/// The text of `key` in the game's language for the app's when the game's texts are on disk, else the built-in English one.
pub fn english(key: &str) -> Option<&'static str> {
    super::lang::lookup(key).or_else(|| builtin(key))
}

fn builtin(key: &str) -> Option<&'static str> {
    TEXTS.binary_search_by(|(k, _)| (*k).cmp(key)).ok().map(|i| TEXTS[i].1)
}

fn push(out: &mut Out, text: &str, style: Style) {
    if text.is_empty() || out.text.len() >= MAX_CHARS {
        return;
    }
    let room = MAX_CHARS - out.text.len();
    let text = if text.len() > room { &text[..text.floor_char_boundary(room)] } else { text };
    out.text.push_str(text);
    if out.last == Some(style)
        && let Some(last) = out.runs.last_mut()
    {
        last.text.push_str(text);
        return;
    }
    let (act, tip) = style.event.and_then(|i| out.events.get(i)).map_or((None, Vec::new()), |e| (e.act.clone(), e.tip.clone()));
    out.last = Some(style);
    out.runs.push(Run { text: text.to_owned(), color: style.color, bold: style.bold, italic: style.italic, underline: style.underline, strike: style.strike, act, tip });
}

fn style_in(map: &Map<String, Value>, style: Style, out: &mut Out, left: &mut usize) -> Style {
    let nested = out.nested;
    styled(map, style, (!nested).then_some(&mut out.events), left)
}

fn visit<'a>(value: &'a Value, style: Style, depth: usize, out: &mut Out, left: &mut usize, work: &mut Vec<Work<'a>>) {
    if depth > MAX_DEPTH || *left == 0 {
        return;
    }
    *left -= 1;
    let mut next: Vec<Work<'a>> = Vec::new();
    match value {
        Value::String(s) => push(out, s, style),
        Value::Number(n) => push(out, &n.to_string(), style),
        Value::Bool(b) => push(out, &b.to_string(), style),
        Value::Array(items) => {
            let Some((first, rest)) = items.split_first() else { return };
            let inherited = match first {
                Value::Object(map) => style_in(map, style, out, left),
                _ => style,
            };
            next.push(Work::Value(first, style, depth + 1));
            next.extend(rest.iter().map(|item| Work::Value(item, inherited, depth + 1)));
        }
        Value::Object(map) => {
            if map.len() == 1
                && let Some(inner) = map.get("")
            {
                work.push(Work::Value(inner, style, depth + 1));
                return;
            }
            let style = style_in(map, style, out, left);
            if let Some(text) = map.get("text") {
                next.push(Work::Value(text, style, depth + 1));
            } else if let Some(Value::String(key)) = map.get("translate") {
                if out.keys.len() < MAX_KEYS && !out.keys.contains(key) {
                    out.keys.push(key.clone());
                }
                let args = map.get("with").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
                let known = if out.builtin_only { builtin(key) } else { english(key) };
                let format = known.or_else(|| map.get("fallback").and_then(Value::as_str)).unwrap_or(key);
                format_into(format, args, style, depth, &mut next);
            } else if let Some(Value::String(selector)) = map.get("selector") {
                push(out, selector, style);
            } else if let Some(Value::String(key)) = map.get("keybind") {
                push(out, key, style);
            }
            if let Some(Value::Array(extra)) = map.get("extra") {
                next.extend(extra.iter().map(|item| Work::Value(item, style, depth + 1)));
            }
        }
        Value::Null => {}
    }
    work.extend(next.into_iter().rev());
}

fn format_into<'a>(format: &'a str, args: &'a [Value], style: Style, depth: usize, next: &mut Vec<Work<'a>>) {
    let mut at_arg = 0;
    let mut rest = &format[..format.floor_char_boundary(MAX_CHARS)];
    let start = next.len();
    while let Some(at) = rest.find('%') {
        if next.len() - start >= 2 * MAX_PIECES {
            return;
        }
        next.push(Work::Text(&rest[..at], style));
        let after = &rest[at + 1..];
        if let Some(tail) = after.strip_prefix('%') {
            next.push(Work::Text("%", style));
            rest = tail;
        } else if let Some(tail) = after.strip_prefix('s') {
            if let Some(arg) = args.get(at_arg) {
                next.push(Work::Value(arg, style, depth + 1));
            }
            at_arg += 1;
            rest = tail;
        } else if let Some((digits, tail)) = after.split_at_checked(after.bytes().take_while(u8::is_ascii_digit).count()).and_then(|(d, t)| Some((d, t.strip_prefix("$s")?))).filter(|(d, _)| !d.is_empty() && d.len() <= 2) {
            if let Some(arg) = digits.parse::<usize>().ok().and_then(|n| args.get(n.wrapping_sub(1))) {
                next.push(Work::Value(arg, style, depth + 1));
            }
            rest = tail;
        } else {
            next.push(Work::Text("%", style));
            rest = after;
        }
    }
    next.push(Work::Text(rest, style));
}

fn styled(map: &Map<String, Value>, mut style: Style, events: Option<&mut Vec<Event>>, left: &mut usize) -> Style {
    if let Some(events) = events {
        let has = |a: &str, b: &str| map.contains_key(a) || map.contains_key(b);
        let (click, hover) = (has("click_event", "clickEvent"), has("hover_event", "hoverEvent"));
        if click || hover {
            let mut event = style.event.and_then(|i| events.get(i).cloned()).unwrap_or_default();
            if click {
                event.act = click_of(map);
            }
            if hover && events.len() < MAX_EVENTS {
                event.tip = hover_of(map, left);
            }
            style.event = intern(events, event);
        }
    }
    if let Some(color) = map.get("color").and_then(Value::as_str).and_then(color) {
        style.color = Some(color);
    }
    for (key, flag) in [("bold", &mut style.bold), ("italic", &mut style.italic), ("underlined", &mut style.underline), ("strikethrough", &mut style.strike)] {
        match map.get(key) {
            Some(Value::Bool(b)) => *flag = *b,
            Some(Value::Number(n)) => *flag = n.as_i64() != Some(0),
            _ => {}
        }
    }
    style
}

fn intern(events: &mut Vec<Event>, event: Event) -> Option<usize> {
    if event.act.is_none() && event.tip.is_empty() {
        return None;
    }
    if let Some(at) = events.iter().position(|e| *e == event) {
        return Some(at);
    }
    (events.len() < MAX_EVENTS).then(|| {
        events.push(event);
        events.len() - 1
    })
}

fn click_of(map: &Map<String, Value>) -> Option<Action> {
    if let Some(Value::Object(c)) = map.get("click_event") {
        let text = |key: &str| c.get(key).and_then(Value::as_str);
        return match c.get("action")?.as_str()? {
            "run_command" => chat_text::sendable(&format!("/{}", text("command")?.trim_start_matches('/'))).map(Action::RunCommand),
            "suggest_command" => chat_text::sendable(text("command")?).map(Action::SuggestCommand),
            "open_url" => chat_text::safe_url(text("url")?).map(Action::OpenUrl),
            "copy_to_clipboard" => chat_text::copyable(text("value")?).map(Action::Copy),
            _ => None,
        };
    }
    let Value::Object(c) = map.get("clickEvent")? else { return None };
    let value = c.get("value")?.as_str()?;
    match c.get("action")?.as_str()? {
        "run_command" => chat_text::sendable(value).filter(|v| v.starts_with('/')).map(Action::RunCommand),
        "suggest_command" => chat_text::sendable(value).map(Action::SuggestCommand),
        "open_url" => chat_text::safe_url(value).map(Action::OpenUrl),
        "copy_to_clipboard" => chat_text::copyable(value).map(Action::Copy),
        _ => None,
    }
}

fn hover_of(map: &Map<String, Value>, left: &mut usize) -> Vec<Run> {
    let Some(Value::Object(h)) = map.get("hover_event").or_else(|| map.get("hoverEvent")) else { return Vec::new() };
    let mut runs = match h.get("action").and_then(Value::as_str) {
        Some("show_text") => h.get("value").or_else(|| h.get("contents")).map(|inner| read(inner, true, left).runs).unwrap_or_default(),
        Some("show_item") => item_tip(h, left),
        _ => return Vec::new(),
    };
    runs.truncate(MAX_TIP_RUNS);
    let mut room = MAX_TIP_CHARS;
    runs.retain_mut(|r| {
        if room == 0 {
            return false;
        }
        let keep = r.text.floor_char_boundary(room.min(r.text.len()));
        r.text.truncate(keep);
        room -= keep;
        !r.text.is_empty()
    });
    runs
}

fn item_tip(hover: &Map<String, Value>, left: &mut usize) -> Vec<Run> {
    let item = match hover.get("contents") {
        Some(Value::Object(c)) => c,
        _ => hover,
    };
    let Some(id) = item.get("id").and_then(Value::as_str) else { return Vec::new() };
    let named = item.get("components").and_then(Value::as_object).and_then(|c| ["minecraft:custom_name", "custom_name", "minecraft:item_name", "item_name"].iter().find_map(|k| c.get(*k)));
    let mut runs = match named {
        Some(name) => read(name, true, left).runs,
        None => {
            let path = id.strip_prefix("minecraft:").unwrap_or(id);
            let known = id.starts_with("minecraft:") || !id.contains(':');
            let text = known.then(|| english(&format!("item.minecraft.{path}")).or_else(|| english(&format!("block.minecraft.{path}")))).flatten().unwrap_or(path);
            vec![Run { text: text.to_owned(), ..Run::default() }]
        }
    };
    if let Some(count) = item.get("count").or_else(|| item.get("Count")).and_then(Value::as_i64).filter(|n| *n > 1) {
        runs.push(Run { text: format!(" ×{count}"), color: Some(0xAAAAAA), ..Run::default() });
    }
    runs
}

fn color(name: &str) -> Option<u32> {
    if let Some(hex) = name.strip_prefix('#') {
        return u32::from_str_radix(hex, 16).ok().filter(|c| *c <= 0xFF_FFFF);
    }
    Some(match name {
        "black" => 0x000000,
        "dark_blue" => 0x0000AA,
        "dark_green" => 0x00AA00,
        "dark_aqua" => 0x00AAAA,
        "dark_red" => 0xAA0000,
        "dark_purple" => 0xAA00AA,
        "gold" => 0xFFAA00,
        "gray" => 0xAAAAAA,
        "dark_gray" => 0x555555,
        "blue" => 0x5555FF,
        "green" => 0x55FF55,
        "aqua" => 0x55FFFF,
        "red" => 0xFF5555,
        "light_purple" => 0xFF55FF,
        "yellow" => 0xFFFF55,
        "white" => 0xFFFFFF,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn click_events_become_actions_on_their_runs() {
        let l = line(&json!({"text": "", "extra": [
            "plain ",
            {"text": "go", "click_event": {"action": "run_command", "command": "spawn"}},
            {"text": "tell", "click_event": {"action": "suggest_command", "command": "/msg Bob "}},
            {"text": "web", "click_event": {"action": "open_url", "url": "https://example.com"}},
            {"text": "cp", "click_event": {"action": "copy_to_clipboard", "value": "code"}},
        ]}));
        let acts: Vec<_> = l.runs.iter().map(|r| r.act.clone()).collect();
        assert_eq!(acts, [None, Some(Action::RunCommand("/spawn".into())), Some(Action::SuggestCommand("/msg Bob ".into())), Some(Action::OpenUrl("https://example.com".into())), Some(Action::Copy("code".into()))]);
        assert_eq!(l.text, "plain gotellwebcp");
    }

    #[test]
    fn legacy_events_and_inheritance_work_and_unsafe_ones_are_dropped() {
        let l = line(&json!({"text": "a", "clickEvent": {"action": "run_command", "value": "/home"}, "hoverEvent": {"action": "show_text", "contents": {"text": "Tip", "color": "red"}}, "extra": [{"text": "b"}, {"text": "c", "click_event": {"action": "open_url", "url": "javascript:x"}}]}));
        assert_eq!(l.runs.len(), 2, "a and b share one event, c lost its click only");
        assert_eq!(l.runs[0].text, "ab");
        assert_eq!(l.runs[0].act, Some(Action::RunCommand("/home".into())));
        assert_eq!(l.runs[0].tip[0].text, "Tip");
        assert_eq!(l.runs[0].tip[0].color, Some(0xFF5555));
        assert_eq!(l.runs[1].act, None);
        assert_eq!(l.runs[1].tip[0].text, "Tip");
    }

    #[test]
    fn hover_text_is_bounded_and_has_no_events_of_its_own() {
        let nested = json!({"text": "x", "hover_event": {"action": "show_text", "value": {"text": "y".repeat(5000), "click_event": {"action": "run_command", "command": "evil"}, "hover_event": {"action": "show_text", "value": "z"}}}});
        let l = line(&nested);
        let tip = &l.runs[0].tip;
        assert!(tip.iter().map(|r| r.text.len()).sum::<usize>() <= MAX_TIP_CHARS);
        assert!(tip.iter().all(|r| r.act.is_none() && r.tip.is_empty()));
        let many = line(&json!({"text": "", "extra": (0..200).map(|i| json!({"text": "t", "click_event": {"action": "copy_to_clipboard", "value": i.to_string()}})).collect::<Vec<_>>()}));
        assert!(many.runs.iter().filter(|r| r.act.is_some()).count() <= MAX_EVENTS);
    }

    #[test]
    fn a_legacy_run_command_needs_its_slash_or_it_would_be_chat() {
        let click = |value: &str| line(&json!({"text": "x", "clickEvent": {"action": "run_command", "value": value}})).runs[0].act.clone();
        assert_eq!(click("/home"), Some(Action::RunCommand("/home".into())));
        assert_eq!(click("hello everyone"), None);
        let suggest = line(&json!({"text": "x", "clickEvent": {"action": "suggest_command", "value": "hello"}}));
        assert_eq!(suggest.runs[0].act, Some(Action::SuggestCommand("hello".into())), "a suggestion only fills the field");
    }

    #[test]
    fn nested_hover_events_share_the_visit_budget_of_the_line() {
        let tip = json!({"action": "show_text", "value": vec!["t"; 2000]});
        let many = json!({"text": "", "extra": (0..200).map(|i| json!({"text": i.to_string(), "hover_event": tip})).collect::<Vec<_>>()});
        let mut left = MAX_VISITS;
        read(&many, false, &mut left);
        assert_eq!(left, 0, "the tooltips spent the line's budget, not a budget of their own");
    }

    #[test]
    fn a_format_with_many_placeholders_expands_to_a_bounded_number_of_pieces() {
        let fallback = "%1$s".repeat(100_000);
        let l = line(&json!({"translate": "custom.key", "fallback": fallback, "with": ["ab"]}));
        assert!(l.text.len() <= MAX_CHARS);
        assert!(l.text.len() >= "ab".len(), "the first placeholders still fill");
        let mut next = Vec::new();
        let (format, args) = ("%1$s%".repeat(100_000), [json!("x")]);
        format_into(&format, &args, Style::default(), 0, &mut next);
        assert!(next.len() <= 2 * MAX_PIECES + 2);
    }

    #[test]
    fn the_text_table_is_sorted_for_lookup() {
        assert!(TEXTS.windows(2).all(|w| w[0].0 < w[1].0));
        assert_eq!(english("chat.type.text"), Some("<%s> %s"));
        assert_eq!(english("no.such.key"), None);
    }

    #[test]
    fn the_games_texts_fill_in_arguments_by_order_and_by_position_and_beat_the_built_in_ones() {
        let pairs = [("commands.op.success", "Made %s a server operator"), ("commands.give.success.single", "Gave %1$s %2$s to %3$s"), ("swap", "%2$s before %1$s, 5%%"), ("chat.type.text", "«%s» %s")];
        super::super::lang::with_table(&pairs, || {
            assert_eq!(line(&json!({"translate": "commands.op.success", "with": ["Dev"]})).text, "Made Dev a server operator");
            assert_eq!(line(&json!({"translate": "commands.give.success.single", "with": ["3", {"text": "Stone"}, "Dev"]})).text, "Gave 3 Stone to Dev");
            assert_eq!(line(&json!({"translate": "swap", "with": ["a", "b"]})).text, "b before a, 5%");
            assert_eq!(line(&json!({"translate": "chat.type.text", "with": ["Dev", "hi"]})).text, "«Dev» hi");
            assert_eq!(line(&json!({"translate": "no.such.key.here"})).text, "no.such.key.here");
            assert_eq!(line(&json!({"translate": "no.such.key.here", "fallback": "Fallback %s", "with": ["x"]})).text, "Fallback x");
            assert_eq!(line(&json!({"translate": "multiplayer.player.joined", "with": ["Dev"]})).text, "Dev joined the game");
        });
    }

    #[test]
    fn a_hovered_item_shows_its_name_and_count() {
        let tip = |hover: Value| line(&json!({"text": "x", "hover_event": hover})).runs[0].tip.iter().map(|r| r.text.clone()).collect::<String>();
        super::super::lang::with_table(&[("item.minecraft.diamond_sword", "Diamond Sword"), ("block.minecraft.stone", "Stone")], || {
            assert_eq!(tip(json!({"action": "show_item", "id": "minecraft:diamond_sword"})), "Diamond Sword");
            assert_eq!(tip(json!({"action": "show_item", "id": "minecraft:stone", "count": 3})), "Stone ×3");
            assert_eq!(tip(json!({"action": "show_item", "id": "minecraft:stone", "components": {"minecraft:custom_name": {"text": "Mine", "color": "red"}}})), "Mine");
            assert_eq!(tip(json!({"action": "show_item", "id": "minecraft:unknown_thing"})), "unknown_thing");
        });
        let old = line(&json!({"text": "x", "hoverEvent": {"action": "show_item", "contents": {"id": "minecraft:stone", "Count": 2}}}));
        assert_eq!(old.runs[0].tip.iter().map(|r| r.text.as_str()).collect::<String>(), "stone ×2");
        assert!(line(&json!({"text": "x", "hover_event": {"action": "show_item"}})).runs[0].tip.is_empty());
    }

    #[test]
    fn boss_bar_titles_are_translated_not_shown_as_keys() {
        for (key, name) in [("entity.minecraft.ender_dragon", "Ender Dragon"), ("entity.minecraft.wither", "Wither")] {
            assert_eq!(line(&json!({"translate": key})).text, name);
        }
    }

    #[test]
    fn translations_fill_in_their_arguments_with_styles() {
        let joined = line(&json!({"translate": "multiplayer.player.joined", "with": [{"text": "Dev", "color": "yellow"}], "color": "yellow"}));
        assert_eq!(joined.text, "Dev joined the game");
        assert_eq!(joined.keys, ["multiplayer.player.joined"]);
        assert_eq!(joined.runs.len(), 1);
        assert_eq!(joined.runs[0].color, Some(0xFFFF55));
        let say = line(&json!({"translate": "chat.type.announcement", "with": ["Server", "hi"]}));
        assert_eq!(say.text, "[Server] hi");
        let positional = translate("x", &[]);
        assert_eq!(positional.text, "x", "an unknown key shows itself");
        let args = [json!("a"), json!("b")];
        let mut next = Vec::new();
        format_into("%2$s then %1$s, 100%%", &args, Style::default(), 0, &mut next);
        let mut out = Out::default();
        let mut work: Vec<Work> = next.into_iter().rev().collect();
        while let Some(item) = work.pop() {
            match item {
                Work::Text(text, style) => push(&mut out, text, style),
                Work::Value(value, style, depth) => visit(value, style, depth, &mut out, &mut MAX_VISITS.to_owned(), &mut work),
            }
        }
        assert_eq!(out.text, "b then a, 100%");
    }

    #[test]
    fn nbt_shaped_components_read_like_json_ones() {
        let nbt = json!({"text": "", "extra": [{"text": "A", "bold": 1}, {"": "B"}, {"text": "C", "color": "#123456", "bold": 0}]});
        let l = line(&nbt);
        assert_eq!(l.text, "ABC");
        assert!(l.runs[0].bold && !l.runs[1].bold);
        assert_eq!(l.runs.last().unwrap().color, Some(0x123456));
        assert_eq!(line(&json!(["a", {"text": "b"}, 3])).text, "ab3");
        assert_eq!(line(&json!({"translate": "custom.key", "fallback": "Hallo %s", "with": ["Welt"]})).text, "Hallo Welt");
    }

    #[test]
    fn the_deepest_component_the_game_accepts_is_read_on_a_connection_thread() {
        use super::super::wire::In;
        let levels = 512;
        let mut nbt = vec![10u8];
        for _ in 1..levels {
            nbt.push(10);
            nbt.extend(0u16.to_be_bytes());
        }
        nbt.push(8);
        nbt.extend(0u16.to_be_bytes());
        nbt.extend(2u16.to_be_bytes());
        nbt.extend(b"ok");
        nbt.extend(std::iter::repeat_n(0u8, levels));
        let line = std::thread::Builder::new()
            .stack_size(512 * 1024)
            .spawn(move || {
                let value = In::new(&nbt).nbt().unwrap();
                let line = line(&value);
                drop(value);
                line
            })
            .unwrap()
            .join()
            .expect("a 512 KB stack holds the deepest component");
        assert_eq!(line.text, "ok");
    }

    #[test]
    fn deep_or_huge_components_stay_bounded() {
        let mut deep = json!("x");
        for _ in 0..500 {
            deep = json!({"text": "", "extra": [deep]});
        }
        assert_eq!(line(&deep).text, "x", "as deep as the game nests");
        for _ in 0..100 {
            deep = json!({"text": "", "extra": [deep]});
        }
        assert_eq!(line(&deep).text, "", "past the limit nothing is walked");
        let huge = line(&json!({"text": "é".repeat(10_000)}));
        assert!(huge.text.len() <= MAX_CHARS);
    }

    #[test]
    fn repeated_arguments_cannot_blow_up() {
        let mut doubling = json!({"translate": "k0", "fallback": "x"});
        for i in 1..63 {
            doubling = json!({"translate": format!("k{i}"), "fallback": "%1$s%1$s", "with": [doubling]});
        }
        let l = line(&doubling);
        assert!(l.keys.len() <= MAX_KEYS);
        assert!(l.text.len() <= MAX_CHARS);
    }
}