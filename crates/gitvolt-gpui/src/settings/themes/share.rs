//! Themes as text: unique names, export file names, the shared-JSON envelope, and a theme to and from JSON.

use crate::theme::{self, Col, ThemeDef};
use serde_json::{Value, json};

/// `share.ts` `uniqueName`: `name`, else `"name (2)"`, `"name (3)"`…; compared without case.
pub(crate) fn unique_name(name: &str, taken: &[String]) -> String {
    let used: Vec<String> = taken.iter().map(|t| t.to_lowercase()).collect();
    if !used.contains(&name.to_lowercase()) {
        return name.to_string();
    }
    let base = match name.rfind(" (") {
        Some(i)
            if name.ends_with(')')
                && name[i + 2..name.len() - 1].chars().all(|c| c.is_ascii_digit())
                && i + 3 < name.len() =>
        {
            &name[..i]
        }
        _ => name,
    };
    (2..).map(|n| format!("{base} ({n})")).find(|c| !used.contains(&c.to_lowercase())).expect("one is free")
}

/// `exportFileName`.
pub(super) fn export_file_name(name: &str, kind: &str) -> String {
    let mut slug = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-');
    format!("{}.gitvolt-{kind}.json", if slug.is_empty() { kind } else { slug })
}

/// The envelope's body, or `None` for anything that isn't one (web: `parseShareJson`).
pub(crate) fn parse_share(text: &str, kind: &str, max_version: u64) -> Option<(serde_json::Map<String, Value>, u64)> {
    parse_share_up_to(text, kind, max_version, 65_536)
}

/// `parse_share` for a kind that may run longer than the 64 KB a pasted setting otherwise may (file colours' 1 MB).
pub(crate) fn parse_share_up_to(
    text: &str,
    kind: &str,
    max_version: u64,
    max_bytes: usize,
) -> Option<(serde_json::Map<String, Value>, u64)> {
    if text.len() > max_bytes {
        return None;
    }
    let mut raw = text.trim();
    if let Some(r) = raw.strip_prefix("```") {
        raw = r.strip_prefix("json").unwrap_or(r).trim_start_matches([' ', '\t']).trim_start_matches(['\r', '\n']);
    }
    let raw = raw.strip_suffix("```").unwrap_or(raw).trim();
    let v: Value = serde_json::from_str(raw).ok()?;
    let mut body = v.as_object()?.clone();
    if body.remove("gitvolt")?.as_str()? != kind {
        return None;
    }
    let version = body.remove("version")?.as_u64().filter(|n| *n >= 1 && *n <= max_version)?;
    Some((body, version))
}

/// Two-space JSON with the envelope first (`preserve_order` isn't on: the keys go by hand) (web: `toShareJson`).
pub(crate) fn to_share(kind: &str, version: u64, body: &[(&str, Value)]) -> String {
    let mut out = format!("{{\n  \"gitvolt\": {},\n  \"version\": {version}", json!(kind));
    for (k, v) in body {
        let text = serde_json::to_string_pretty(v).unwrap_or_default().replace('\n', "\n  ");
        out.push_str(&format!(",\n  {}: {text}", json!(k)));
    }
    out.push_str("\n}");
    out
}

fn is_lane(v: &Value) -> bool {
    v.as_str().is_some_and(|s| s.len() == 7 && s.starts_with('#') && s[1..].bytes().all(|b| b.is_ascii_hexdigit()))
}

fn lanes_of(v: &Value) -> Value {
    match v.as_array() {
        Some(a) if a.len() == 10 && a.iter().all(is_lane) => {
            json!(a.iter().map(|c| c.as_str().unwrap_or_default().to_lowercase()).collect::<Vec<_>>())
        }
        _ => json!([]),
    }
}

fn colours_of(v: &Value) -> Value {
    let mut out = serde_json::Map::new();
    if let Some(m) = v.as_object() {
        for (t, c) in m {
            if theme::TOKEN_NAMES.contains(&t.as_str())
                && c.as_str().is_some_and(|s| s == s.trim() && Col::parse(s).is_some())
            {
                out.insert(t.clone(), c.clone());
            }
        }
    }
    Value::Object(out)
}

/// `themeToJson`.
pub(super) fn theme_to_json(def: &ThemeDef, custom: Option<&Value>) -> String {
    let own = custom.filter(|c| def.base.is_some() && c["id"] == def.id.as_str());
    to_share(
        "theme",
        1,
        &[
            ("name", json!(def.label)),
            ("base", json!(def.base.as_deref().unwrap_or(&def.id))),
            ("colors", own.map_or(json!({}), |o| colours_of(&o["colors"]))),
            ("graph", own.map_or(json!([]), |o| lanes_of(&o["graph"]))),
        ],
    )
}

pub(crate) fn new_custom_id() -> String {
    let mut buf = [0u8; 4];
    gitvolt_core::platform::random::fill(&mut buf);
    format!("custom-{:02x}{:02x}{:02x}{:02x}", buf[0], buf[1], buf[2], buf[3])
}

/// A pasted or imported theme as a new custom theme, or `None` (web: `themeFromJson`).
pub(super) fn theme_from_json(text: &str, existing: &[Value], id: String) -> Option<Value> {
    let (body, _) = parse_share(text, "theme", 1)?;
    let name = body.get("name")?.as_str()?.trim();
    if name.is_empty() {
        return None;
    }
    let cut: String = name.chars().take(80).collect();
    let taken: Vec<String> = existing.iter().filter_map(|t| t["name"].as_str().map(str::to_string)).collect();
    let base =
        body.get("base").and_then(Value::as_str).filter(|b| theme::is_theme_id(b)).unwrap_or(theme::DEFAULT_THEME_ID);
    Some(
        json!({ "id": id, "name": unique_name(cut.trim(), &taken), "base": base, "colors": colours_of(body.get("colors").unwrap_or(&Value::Null)), "graph": lanes_of(body.get("graph").unwrap_or(&Value::Null)) }),
    )
}
