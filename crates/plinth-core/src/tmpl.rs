//! The sentence templates of the UI catalogs, rendered on the Rust side (tray menu, system notifications, the CLI) and
//! parsed by the catalog test. `ui/js/i18n.js` implements the same syntax for the webview; `tools/check-i18n.mjs` runs
//! the shared cases of both.
//!
//! Syntax (a small subset of ICU MessageFormat):
//!
//! * `{name}`: the parameter as is (a string, a number, a bool).
//! * `{name, num}` or `{name, num, 1}`: a number with the locale's separators and 0 (or 1) fraction digits at most.
//! * `{name, size}`: bytes as decimal GB or MB (what the Hub shows for files). `{name, mem}`: bytes as GiB or MiB (what
//!   Windows shows for memory, video memory and free disk space). Both print `7.8 GB`.
//! * `{name, list}`: a list of strings, joined with ", " (English) or "、" (Chinese).
//! * `{name, plural, one {...} other {...}}`: `#` inside a branch is the number. `=0 {...}` matches exactly. Chinese
//!   catalogs only need `other`.
//! * `{name, select, key {...} other {...}}`: the key is the parameter as text; `true` / `false` for a bool, `none` for
//!   a missing, null or empty value.
//!
//! A literal brace is not supported. Nothing in the catalogs needs one.

use std::collections::BTreeSet;

use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq)]
enum Node {
    Text(String),
    Arg { name: String, kind: Kind },
}

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    Plain,
    Num(usize),
    Size,
    Mem,
    List,
    Plural(Vec<(String, Vec<Node>)>),
    Select(Vec<(String, Vec<Node>)>),
}

/// A parsed template.
#[derive(Debug, Clone, PartialEq)]
pub struct Template(Vec<Node>);

impl Template {
    pub fn parse(s: &str) -> Result<Template, String> {
        let chars: Vec<char> = s.chars().collect();
        let mut i = 0;
        let nodes = parse_nodes(&chars, &mut i, false)?;
        if i != chars.len() {
            return Err(format!("unbalanced braces in {s:?}"));
        }
        Ok(Template(nodes))
    }

    /// Every parameter name the template reads (inside plural and select branches too).
    pub fn params(&self) -> BTreeSet<String> {
        fn walk(nodes: &[Node], out: &mut BTreeSet<String>) {
            for n in nodes {
                if let Node::Arg { name, kind } = n {
                    out.insert(name.clone());
                    if let Kind::Plural(b) | Kind::Select(b) = kind {
                        for (_, nodes) in b {
                            walk(nodes, out);
                        }
                    }
                }
            }
        }
        let mut out = BTreeSet::new();
        walk(&self.0, &mut out);
        out
    }

    /// `english` selects the `one` plural category for 1.
    pub fn render(&self, params: &Map<String, Value>, english: bool) -> String {
        let mut out = String::new();
        render_nodes(&self.0, params, english, None, &mut out);
        out
    }
}

fn parse_nodes(c: &[char], i: &mut usize, in_branch: bool) -> Result<Vec<Node>, String> {
    let mut nodes = Vec::new();
    let mut text = String::new();
    while *i < c.len() {
        match c[*i] {
            '{' => {
                if !text.is_empty() {
                    nodes.push(Node::Text(std::mem::take(&mut text)));
                }
                *i += 1;
                nodes.push(parse_arg(c, i)?);
            }
            '}' => {
                if in_branch {
                    break;
                }
                return Err("unexpected }".into());
            }
            ch => {
                text.push(ch);
                *i += 1;
            }
        }
    }
    if !text.is_empty() {
        nodes.push(Node::Text(text));
    }
    Ok(nodes)
}

fn parse_arg(c: &[char], i: &mut usize) -> Result<Node, String> {
    let head = |i: &mut usize, stops: &[char]| {
        let start = *i;
        while *i < c.len() && !stops.contains(&c[*i]) {
            *i += 1;
        }
        c[start..*i].iter().collect::<String>().trim().to_string()
    };
    let name = head(i, &[',', '}']);
    if name.is_empty() || !name.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_') {
        return Err(format!("bad parameter name {name:?}"));
    }
    if *i >= c.len() {
        return Err("unclosed {".into());
    }
    if c[*i] == '}' {
        *i += 1;
        return Ok(Node::Arg { name, kind: Kind::Plain });
    }
    *i += 1; // ','
    let kind = head(i, &[',', '}']);
    let kind = match kind.as_str() {
        "num" | "size" | "mem" => {
            let mut digits = 0;
            if *i < c.len() && c[*i] == ',' {
                *i += 1;
                digits = head(i, &['}']).parse::<usize>().map_err(|_| "bad number of digits".to_string())?;
            }
            match kind.as_str() {
                "num" => Kind::Num(digits),
                "size" => Kind::Size,
                _ => Kind::Mem,
            }
        }
        "list" => Kind::List,
        "plural" | "select" => {
            if *i >= c.len() || c[*i] != ',' {
                return Err(format!("{kind} needs branches"));
            }
            *i += 1;
            let mut branches = Vec::new();
            loop {
                let key = head(i, &['{', '}']);
                if *i >= c.len() {
                    return Err("unclosed branch".into());
                }
                if c[*i] == '}' {
                    if !key.is_empty() {
                        return Err(format!("branch {key:?} has no body"));
                    }
                    break;
                }
                *i += 1; // '{'
                let body = parse_nodes(c, i, true)?;
                if *i >= c.len() {
                    return Err("unclosed branch body".into());
                }
                *i += 1; // '}'
                branches.push((key, body));
            }
            if !branches.iter().any(|(k, _)| k == "other") {
                return Err(format!("{name}: {kind} needs an `other` branch"));
            }
            if kind == "plural" { Kind::Plural(branches) } else { Kind::Select(branches) }
        }
        other => return Err(format!("unknown format {other:?}")),
    };
    if *i >= c.len() || c[*i] != '}' {
        return Err("unclosed {".into());
    }
    *i += 1;
    Ok(Node::Arg { name, kind })
}

fn as_f64(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// `1234567.5` as `1,234,568`. Both languages group with a comma and use a point for decimals.
fn fmt_num(n: f64, digits: usize, trim: bool) -> String {
    let s = format!("{:.*}", digits, n.abs());
    let (int, frac) = s.split_once('.').map(|(a, b)| (a.to_string(), Some(if trim { b.trim_end_matches('0').to_string() } else { b.to_string() }))).unwrap_or((s, None));
    let mut grouped = String::new();
    for (k, ch) in int.chars().enumerate() {
        if k > 0 && (int.len() - k) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    let mut out = if n < 0.0 { format!("-{grouped}") } else { grouped };
    if let Some(f) = frac.filter(|f| !f.is_empty()) {
        out.push('.');
        out.push_str(&f);
    }
    out
}

/// `size`: decimal. `mem`: binary. Under 1 GB it is whole MB; under 10 GB two digits, else one (100 and up none).
pub fn fmt_bytes(bytes: f64, binary: bool) -> String {
    let (gb, mb) = if binary { (1073741824.0, 1048576.0) } else { (1e9, 1e6) };
    if bytes < gb {
        return format!("{} MB", fmt_num((bytes / mb).round(), 0, true));
    }
    let g = bytes / gb;
    let d = if g >= 100.0 { 0 } else if g >= 10.0 { 1 } else { 2 };
    format!("{} GB", fmt_num(g, d, false))
}

fn select_key(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => "none".into(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::String(s)) if s.is_empty() => "none".into(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(other) => other.to_string(),
    }
}

fn plain(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => match n.as_f64() {
            Some(f) if f.fract() != 0.0 => fmt_num(f, 2, true),
            _ => n.to_string(),
        },
        Some(other) => other.to_string(),
    }
}

fn render_nodes(nodes: &[Node], p: &Map<String, Value>, english: bool, hash: Option<&str>, out: &mut String) {
    for n in nodes {
        match n {
            Node::Text(t) => match hash {
                Some(h) => out.push_str(&t.replace('#', h)),
                None => out.push_str(t),
            },
            Node::Arg { name, kind } => {
                let v = p.get(name);
                match kind {
                    Kind::Plain => out.push_str(&plain(v)),
                    Kind::Num(d) => out.push_str(&as_f64(v).map(|n| fmt_num(n, *d, true)).unwrap_or_default()),
                    Kind::Size => out.push_str(&as_f64(v).map(|n| fmt_bytes(n, false)).unwrap_or_default()),
                    Kind::Mem => out.push_str(&as_f64(v).map(|n| fmt_bytes(n, true)).unwrap_or_default()),
                    Kind::List => match v {
                        Some(Value::Array(a)) => out.push_str(&a.iter().map(|x| plain(Some(x))).collect::<Vec<_>>().join(if english { ", " } else { "、" })),
                        other => out.push_str(&plain(other)),
                    },
                    Kind::Select(b) => {
                        let key = select_key(v);
                        let body = b.iter().find(|(k, _)| *k == key).or_else(|| b.iter().find(|(k, _)| k == "other"));
                        if let Some((_, body)) = body {
                            render_nodes(body, p, english, hash, out);
                        }
                    }
                    Kind::Plural(b) => {
                        let n = as_f64(v).unwrap_or(0.0);
                        let exact = b.iter().find(|(k, _)| k.strip_prefix('=').and_then(|x| x.parse::<f64>().ok()) == Some(n));
                        let cat = if english && n == 1.0 { "one" } else { "other" };
                        let body = exact.or_else(|| b.iter().find(|(k, _)| k == cat)).or_else(|| b.iter().find(|(k, _)| k == "other"));
                        if let Some((_, body)) = body {
                            render_nodes(body, p, english, Some(&fmt_num(n, 0, true)), out);
                        }
                    }
                }
            }
        }
    }
}

/// A language catalog: flat `key -> template`.
#[derive(Debug, Clone)]
pub struct Catalog {
    pub english: bool,
    pub entries: std::collections::BTreeMap<String, String>,
}

impl Catalog {
    /// The JSON is one flat object of strings. The `_locale` entry names the language (`en` or `zh-CN`).
    pub fn from_json(json: &str) -> Result<Catalog, String> {
        let m: std::collections::BTreeMap<String, Value> = serde_json::from_str(json).map_err(|e| e.to_string())?;
        let english = m.get("_locale").and_then(Value::as_str).map(|l| l.starts_with("en")).unwrap_or(false);
        let mut entries = std::collections::BTreeMap::new();
        for (k, v) in m {
            match v {
                Value::String(s) => {
                    entries.insert(k, s);
                }
                other => return Err(format!("{k}: not a string ({other})")),
            }
        }
        Ok(Catalog { english, entries })
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(String::as_str)
    }

    /// Renders `key` with `params`. A key that is not in the catalog (or a template that does not parse) gives the key.
    pub fn t(&self, key: &str, params: &Map<String, Value>) -> String {
        match self.get(key).map(Template::parse) {
            Some(Ok(t)) => t.render(params, self.english),
            _ => key.to_string(),
        }
    }

    /// A message by code: `msg.<code>` (a text) or `msg.<code>.what` plus `msg.<code>.why` joined the way the language
    /// writes two sentences.
    pub fn msg(&self, code: &str, params: &Map<String, Value>) -> String {
        let one = format!("msg.{code}");
        if self.get(&one).is_some() {
            return self.t(&one, params);
        }
        let (what, why) = (self.t(&format!("msg.{code}.what"), params), self.t(&format!("msg.{code}.why"), params));
        if why.is_empty() {
            return what;
        }
        let sep = self.get("sep.sentence").unwrap_or(". ");
        format!("{}{}{}", what.trim_end_matches(['。', '.']), sep, why)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn p(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }
    fn r(t: &str, v: Value, english: bool) -> String {
        Template::parse(t).unwrap().render(&p(v), english)
    }

    // The same cases are in tools/check-i18n.mjs, run against ui/js/i18n.js.
    #[test]
    fn shared_cases() {
        assert_eq!(r("{a} and {b}", json!({"a": "x", "b": 3}), true), "x and 3");
        assert_eq!(r("{n, num}", json!({"n": 1234567.4}), true), "1,234,567");
        assert_eq!(r("{n, num, 1}", json!({"n": 12.34}), true), "12.3");
        assert_eq!(r("{n, size}", json!({"n": 1_230_000_000u64}), true), "1.23 GB");
        assert_eq!(r("{n, size}", json!({"n": 524_000_000u64}), true), "524 MB");
        assert_eq!(r("{n, mem}", json!({"n": 8_589_934_592u64}), true), "8.00 GB");
        assert_eq!(r("{n, mem}", json!({"n": 120u64 * 1073741824}), true), "120 GB");
        assert_eq!(r("{n, plural, one {# file} other {# files}}", json!({"n": 1}), true), "1 file");
        assert_eq!(r("{n, plural, one {# file} other {# files}}", json!({"n": 3}), true), "3 files");
        assert_eq!(r("{n, plural, one {# file} other {# files}}", json!({"n": 1}), false), "1 files");
        assert_eq!(r("{n, plural, =0 {none} other {# 个}}", json!({"n": 0}), false), "none");
        assert_eq!(r("{c, select, gpu {GPU} none {-} other {{c}!}}", json!({"c": "gpu"}), true), "GPU");
        assert_eq!(r("{c, select, gpu {GPU} none {-} other {{c}!}}", json!({"c": null}), true), "-");
        assert_eq!(r("{c, select, gpu {GPU} none {-} other {{c}!}}", json!({"c": "x"}), true), "x!");
        assert_eq!(r("{b, select, true {on} other {off}}", json!({"b": true}), true), "on");
        assert_eq!(r("{l, list}", json!({"l": ["a", "b"]}), true), "a, b");
        assert_eq!(r("{l, list}", json!({"l": ["a", "b"]}), false), "a、b");
    }

    #[test]
    fn params_are_found_inside_branches() {
        let t = Template::parse("{a, select, x {{b} {c, plural, one {#} other {# {d}}}} other {-}}").unwrap();
        assert_eq!(t.params().into_iter().collect::<Vec<_>>(), vec!["a", "b", "c", "d"]);
    }

    #[test]
    fn bad_templates_are_rejected() {
        for bad in ["{a", "a}", "{a, size, }", "{a, plural, one {x}}", "{a, nope}", "{}", "{a b}"] {
            assert!(Template::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_catalog_renders_a_message_by_code() {
        let c = Catalog::from_json(r#"{"_locale":"en","sep.sentence":". ","msg.a":"A {x}","msg.b.what":"What.","msg.b.why":"Why {x}"}"#).unwrap();
        assert_eq!(c.msg("a", &p(json!({"x": 1}))), "A 1");
        assert_eq!(c.msg("b", &p(json!({"x": 2}))), "What. Why 2");
        assert_eq!(c.t("nope", &Map::new()), "nope");
    }
}
