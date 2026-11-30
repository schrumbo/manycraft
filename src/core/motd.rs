//! Server list text: a MOTD from a status reply or with legacy section-sign codes, as coloured spans.

use serde_json::Value;

/// A run of text with one style.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Span {
    pub text: String,
    pub color: Option<(u8, u8, u8)>,
    pub bold: bool,
    pub italic: bool,
}

const MAX_CHARS: usize = 256;
const MAX_SPANS: usize = 64;

const NAMED: [(&str, char, (u8, u8, u8)); 16] = [
    ("black", '0', (0x00, 0x00, 0x00)),
    ("dark_blue", '1', (0x00, 0x00, 0xaa)),
    ("dark_green", '2', (0x00, 0xaa, 0x00)),
    ("dark_aqua", '3', (0x00, 0xaa, 0xaa)),
    ("dark_red", '4', (0xaa, 0x00, 0x00)),
    ("dark_purple", '5', (0xaa, 0x00, 0xaa)),
    ("gold", '6', (0xff, 0xaa, 0x00)),
    ("gray", '7', (0xaa, 0xaa, 0xaa)),
    ("dark_gray", '8', (0x55, 0x55, 0x55)),
    ("blue", '9', (0x55, 0x55, 0xff)),
    ("green", 'a', (0x55, 0xff, 0x55)),
    ("aqua", 'b', (0x55, 0xff, 0xff)),
    ("red", 'c', (0xff, 0x55, 0x55)),
    ("light_purple", 'd', (0xff, 0x55, 0xff)),
    ("yellow", 'e', (0xff, 0xff, 0x55)),
    ("white", 'f', (0xff, 0xff, 0xff)),
];

#[derive(Clone, Copy, Default)]
struct Style {
    color: Option<(u8, u8, u8)>,
    bold: bool,
    italic: bool,
}

fn room(out: &[Span]) -> usize {
    if out.len() >= MAX_SPANS {
        return 0;
    }
    MAX_CHARS.saturating_sub(out.iter().map(|s| s.text.chars().count()).sum())
}

fn push(out: &mut Vec<Span>, text: &str, style: Style) {
    let text: String = text.chars().take(room(out)).collect();
    if text.is_empty() {
        return;
    }
    match out.last_mut() {
        Some(last) if (last.color, last.bold, last.italic) == (style.color, style.bold, style.italic) => last.text.push_str(&text),
        _ => out.push(Span { text, color: style.color, bold: style.bold, italic: style.italic }),
    }
}

fn legacy_into(text: &str, base: Style, out: &mut Vec<Span>) {
    let mut style = base;
    let mut run = String::new();
    let mut chars = text.chars();
    let mut left = room(out);
    while let Some(c) = chars.next() {
        if left == 0 {
            break;
        }
        if c != '§' {
            run.push(c);
            left -= 1;
            continue;
        }
        let Some(code) = chars.next() else { break };
        let code = code.to_ascii_lowercase();
        let next = match code {
            'l' => Style { bold: true, ..style },
            'o' => Style { italic: true, ..style },
            'r' => Style::default(),
            'k' | 'm' | 'n' => style,
            _ => match NAMED.iter().find(|(_, c, _)| *c == code) {
                Some((_, _, rgb)) => Style { color: Some(*rgb), ..Style::default() },
                None => style,
            },
        };
        push(out, &run, style);
        run.clear();
        left = room(out);
        style = next;
    }
    push(out, &run, style);
}

/// The spans of `text` with section-sign codes: colours 0 to f, l bold, o italic, r reset; k, m and n only end up unstyled. Capped at 256 characters and 64 spans.
pub fn legacy(text: &str) -> Vec<Span> {
    let mut out = Vec::new();
    legacy_into(text, Style::default(), &mut out);
    out
}

fn color_of(name: &str) -> Option<(u8, u8, u8)> {
    if let Some(hex) = name.strip_prefix('#') {
        let n = u32::from_str_radix(hex, 16).ok().filter(|_| hex.len() == 6)?;
        return Some(((n >> 16) as u8, (n >> 8) as u8, n as u8));
    }
    NAMED.iter().find(|(n, _, _)| *n == name).map(|(_, _, rgb)| *rgb)
}

fn walk(value: &Value, parent: Style, out: &mut Vec<Span>) {
    match value {
        Value::String(s) => legacy_into(s, parent, out),
        Value::Array(items) => {
            for v in items {
                if room(out) == 0 {
                    break;
                }
                walk(v, parent, out);
            }
        }
        Value::Object(o) => {
            let style = Style {
                color: o.get("color").and_then(Value::as_str).and_then(color_of).or(parent.color),
                bold: o.get("bold").and_then(Value::as_bool).unwrap_or(parent.bold),
                italic: o.get("italic").and_then(Value::as_bool).unwrap_or(parent.italic),
            };
            if let Some(text) = o.get("text").and_then(Value::as_str) {
                legacy_into(text, style, out);
            }
            if let Some(extra) = o.get("extra").filter(|_| room(out) > 0) {
                walk(extra, style, out);
            }
        }
        _ => {}
    }
}

/// The spans of a chat component, a status reply's `description`: a string, an object with `extra`, or a list. Capped like `legacy`.
pub fn component(value: &Value) -> Vec<Span> {
    let mut out = Vec::new();
    walk(value, Style::default(), &mut out);
    out
}

/// The text of `spans` without styles.
pub fn plain(spans: &[Span]) -> String {
    spans.iter().map(|s| s.text.as_str()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(text: &str, color: Option<(u8, u8, u8)>, bold: bool) -> Span {
        Span { text: text.into(), color, bold, italic: false }
    }

    #[test]
    fn legacy_codes_colour_and_reset() {
        assert_eq!(legacy("plain"), vec![span("plain", None, false)]);
        assert_eq!(
            legacy("§aGreen §c§lbold red§r tail"),
            vec![span("Green ", Some((0x55, 0xff, 0x55)), false), span("bold red", Some((0xff, 0x55, 0x55)), true), span(" tail", None, false)]
        );
        assert_eq!(legacy("§bA§cB"), vec![span("A", Some((0x55, 0xff, 0xff)), false), span("B", Some((0xff, 0x55, 0x55)), false)]);
        assert_eq!(plain(&legacy("§6Gold§r\nline two§")), "Gold\nline two");
        assert!(legacy("").is_empty());
    }

    #[test]
    fn a_colour_code_drops_earlier_formatting() {
        assert_eq!(legacy("§a§lA§cB"), vec![span("A", Some((0x55, 0xff, 0x55)), true), span("B", Some((0xff, 0x55, 0x55)), false)]);
        assert_eq!(legacy("§l§aA"), vec![span("A", Some((0x55, 0xff, 0x55)), false)]);
    }

    #[test]
    fn a_json_description_keeps_colours_and_inherits_them() {
        let v: Value = serde_json::from_str(r##"{"text":"Hello ","color":"gold","bold":true,"extra":[{"text":"World","color":"#00ff7f"},{"text":"!","bold":false},"§cdone"]}"##).unwrap();
        assert_eq!(
            component(&v),
            vec![span("Hello ", Some((0xff, 0xaa, 0x00)), true), span("World", Some((0x00, 0xff, 0x7f)), true), span("!", Some((0xff, 0xaa, 0x00)), false), span("done", Some((0xff, 0x55, 0x55)), false)]
        );
    }

    #[test]
    fn a_json_string_and_a_list_read_like_text() {
        assert_eq!(component(&Value::String("§9Blue".into())), vec![span("Blue", Some((0x55, 0x55, 0xff)), false)]);
        let v: Value = serde_json::from_str(r#"["A",{"text":"B","color":"red"}]"#).unwrap();
        assert_eq!(plain(&component(&v)), "AB");
        assert!(component(&Value::Null).is_empty());
        let bad: Value = serde_json::from_str(r##"{"text":"x","color":"#12"}"##).unwrap();
        assert_eq!(component(&bad), vec![span("x", None, false)]);
    }

    #[test]
    fn a_huge_motd_is_capped_in_characters_and_spans() {
        let text = "x".repeat(4 << 20);
        assert_eq!(plain(&legacy(&text)).chars().count(), MAX_CHARS);
        let codes = "§aA§cB".repeat(700_000);
        let spans = legacy(&codes);
        assert_eq!(spans.len(), MAX_SPANS);
        let wide = "é".repeat(4 << 20);
        assert_eq!(plain(&legacy(&wide)).chars().count(), MAX_CHARS);
        let many = Value::Array((0..100_000).map(|_| Value::String("§bz".into())).collect());
        assert_eq!(plain(&component(&many)).chars().count(), MAX_CHARS);
        let nested = serde_json::json!({"text": "a".repeat(1000), "extra": ["b"]});
        assert_eq!(plain(&component(&nested)).chars().count(), MAX_CHARS);
    }
}
