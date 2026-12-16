//! Settings › Theme (`ui/src/theme/editor/`): the cards, the editing strip, the lanes, the colours beside a live preview, and the
//! floating editor; `edit.ts`, `themeJson.ts`, `share.ts`.

use crate::app::GitVolt;
use crate::theme::Col;
use gpui::*;
use serde_json::Value;

mod actions;
mod share;
mod view;

pub(crate) use share::{new_custom_id, parse_share, parse_share_up_to, to_share, unique_name};
pub(crate) use view::{dark_theme_select, floating_editor, light_theme_select, theme_body, theme_select};

/// `CORE_COLOURS`.
const CORE_GROUPS: [&str; 4] = ["Surfaces", "Text", "Diff", "Status"];
const CORE_COLOURS: [(&str, &str, &str, &str); 12] = [
    ("Surfaces", "app-bg0", "Window background", ""),
    ("Surfaces", "panel-bg0", "Panels", "sidebar, details"),
    ("Surfaces", "panel-bg1", "Menus and popovers", ""),
    ("Text", "text-normal", "Text", ""),
    ("Text", "text-secondary", "Secondary text", ""),
    ("Text", "blue", "Accent", "selection, links, focus"),
    ("Diff", "diff-inserted-line", "Added lines", ""),
    ("Diff", "diff-removed-line", "Removed lines", ""),
    ("Status", "green", "Added, success", ""),
    ("Status", "red", "Deleted, danger", ""),
    ("Status", "orange", "Modified, warning", ""),
    ("Status", "yellow", "Attention", ""),
];

/// `TOKEN_LABELS`.
fn token_label(t: &str) -> &'static str {
    match t {
        "app-bg0" => "Window background",
        "panel-bg0" => "Panels",
        "panel-bg1" => "Menus and popovers",
        "toolbar-bg0" => "Status bar",
        "action-bar-bg" => "Action bar",
        "tab-bar-bg" => "Tab bar",
        "file-bar-bg" => "File bar",
        "text-selected" => "Brightest text",
        "text-normal" => "Text",
        "text-secondary" => "Secondary text",
        "text-disabled" => "Disabled text",
        "text-on-accent" => "Text on accent",
        "stats-added" => "Added count",
        "stats-deleted" => "Deleted count",
        "red" => "Red",
        "orange" => "Orange",
        "yellow" => "Yellow",
        "green" => "Green",
        "blue" => "Accent",
        "link" => "Links",
        "count-blue" => "Sidebar counts",
        "checked-out-row" => "Checked-out row",
        "checked-out" => "Checked-out mark",
        "selection-bg" => "Text selection",
        "conflict-ours" => "Conflict: ours",
        "conflict-theirs" => "Conflict: theirs",
        "conflict-base" => "Conflict: base",
        "wip-input-bg" => "Commit message box",
        "wip-input-border" => "Commit message box border",
        "wip-input-placeholder" => "Commit message placeholder",
        "hover-row" => "Row under the pointer",
        "selected-row" => "Selected row",
        "section-border" => "Borders",
        "focus-outline" => "Focus outline",
        "text-row-dimmed" => "Dimmed row",
        "text-row-dimmed-branch" => "Dimmed branch",
        "sidebar-icon" => "Sidebar icons",
        "avatar-backdrop" => "Behind avatars",
        "stats-added-bright" => "Added total",
        "stats-deleted-bright" => "Deleted total",
        "status-added" => "Added file",
        "status-modified" => "Modified file",
        "status-deleted" => "Deleted file",
        "status-renamed" => "Renamed file",
        "status-conflicted" => "Conflicted file",
        "scroll-thumb-bg" => "Scrollbar",
        "scroll-thumb-hover-bg" => "Scrollbar under the pointer",
        "control-bg" => "Quiet buttons",
        "control-hover-bg" => "Quiet buttons under the pointer",
        "image-frame-border" => "Image frame",
        "shadow-modal" => "Dialog shadow",
        "shadow-popup" => "Popup shadow",
        "shadow-tooltip" => "Tooltip shadow",
        "backdrop" => "Dialog backdrop",
        "node-fill" => "Commit dot fill",
        "node-text" => "Commit dot text",
        "collapse-strip" => "Collapsed commits shade",
        "conflict-ours-tick" => "Conflict tick: ours",
        "conflict-theirs-tick" => "Conflict tick: theirs",
        "diff-inserted-text" => "Added text",
        "diff-removed-text" => "Removed text",
        "diff-inserted-line" => "Added lines",
        "diff-removed-line" => "Removed lines",
        "diff-diagonal-fill" => "Past the end of a side",
        "md-diff-ins-text" => "Markdown: added words",
        "md-diff-del-text" => "Markdown: removed words",
        "md-diff-ins-block" => "Markdown: added blocks",
        "md-diff-del-block" => "Markdown: removed blocks",
        "forge-gitlab" => "GitLab mark",
        "forge-github" => "GitHub mark",
        "forge-forgejo" => "Forgejo mark",
        "purple" => "Merged",
        "switch-on" => "Switch on",
        "switch-off" => "Switch off",
        "tg-ink" => "Tab group text",
        "tg-blue" => "Tab group: blue",
        "tg-purple" => "Tab group: purple",
        "tg-cyan" => "Tab group: cyan",
        "tg-orange" => "Tab group: orange",
        "tg-yellow" => "Tab group: yellow",
        "tg-pink" => "Tab group: pink",
        "tg-green" => "Tab group: green",
        "tg-gray" => "Tab group: grey",
        "tg-red" => "Tab group: red",
        "button-primary" => "Main button",
        "button-warn" => "Warning button",
        "button-warn-ink" => "Warning button text",
        "review-pending" => "Pending review",
        "review-pending-bg" => "Pending review background",
        _ => "",
    }
}

const TOKEN_GROUPS: [(&str, &[&str]); 7] = [
    (
        "Surfaces",
        &[
            "app-bg0",
            "panel-bg0",
            "panel-bg1",
            "toolbar-bg0",
            "action-bar-bg",
            "tab-bar-bg",
            "file-bar-bg",
            "hover-row",
            "selected-row",
            "section-border",
            "control-bg",
            "control-hover-bg",
            "scroll-thumb-bg",
            "scroll-thumb-hover-bg",
            "shadow-modal",
            "shadow-popup",
            "shadow-tooltip",
            "backdrop",
        ],
    ),
    (
        "Text",
        &[
            "text-selected",
            "text-normal",
            "text-secondary",
            "text-disabled",
            "text-on-accent",
            "blue",
            "link",
            "focus-outline",
            "selection-bg",
            "sidebar-icon",
            "count-blue",
            "wip-input-bg",
            "wip-input-border",
            "wip-input-placeholder",
        ],
    ),
    (
        "Diff",
        &[
            "diff-inserted-text",
            "diff-removed-text",
            "diff-inserted-line",
            "diff-removed-line",
            "diff-diagonal-fill",
            "md-diff-ins-text",
            "md-diff-del-text",
            "md-diff-ins-block",
            "md-diff-del-block",
            "conflict-ours",
            "conflict-theirs",
            "conflict-base",
            "conflict-ours-tick",
            "conflict-theirs-tick",
        ],
    ),
    (
        "Status",
        &[
            "green",
            "red",
            "orange",
            "yellow",
            "stats-added",
            "stats-deleted",
            "stats-added-bright",
            "stats-deleted-bright",
            "status-added",
            "status-modified",
            "status-deleted",
            "status-renamed",
            "status-conflicted",
        ],
    ),
    (
        "Graph and canvas",
        &[
            "node-fill",
            "node-text",
            "collapse-strip",
            "avatar-backdrop",
            "text-row-dimmed",
            "text-row-dimmed-branch",
            "checked-out-row",
            "checked-out",
        ],
    ),
    (
        "Forge and tabs",
        &[
            "forge-gitlab",
            "forge-github",
            "forge-forgejo",
            "purple",
            "review-pending",
            "review-pending-bg",
            "tg-ink",
            "tg-blue",
            "tg-purple",
            "tg-cyan",
            "tg-orange",
            "tg-yellow",
            "tg-pink",
            "tg-green",
            "tg-gray",
            "tg-red",
        ],
    ),
    ("Other", &["image-frame-border", "switch-on", "switch-off", "button-primary", "button-warn", "button-warn-ink"]),
];

/// What's typed as a theme colour (`#` optional on hex), in the form themes keep (web: `typedColour`).
fn typed_colour(text: &str) -> Option<String> {
    let t = text.trim();
    let hexy = (3..=8).contains(&t.len()) && t.bytes().all(|b| b.is_ascii_hexdigit());
    let c = if hexy { Col::parse(&format!("#{t}")) } else { Col::parse(t) };
    c.map(Col::css)
}

/// `#rrggbb`, or `#rrggbbaa` when translucent (web: `asHex`).
fn as_hex(c: Col) -> String {
    if c.a >= 1. { c.css() } else { format!("{}{:02x}", c.at(1.).css(), (c.a * 255.).round() as u8) }
}

fn customs(v: &GitVolt) -> Vec<Value> {
    v.settings["customThemes"].as_array().cloned().unwrap_or_default()
}

const FLOAT_W: f32 = 320.;

/// The panel's offset from its place at the lower right, moved back inside the window.
fn in_window(x: f32, y: f32, viewport: Size<Pixels>) -> (f32, f32) {
    let (vw, vh) = (viewport.width.as_f32(), viewport.height.as_f32());
    let h = 560f32.min(vh * 0.8);
    (x.clamp(-(vw - FLOAT_W - 24.).max(0.), 24.), y.clamp(-(vh - h - 24.).max(0.), 24.))
}

#[cfg(test)]
mod tests {
    use super::share::{export_file_name, theme_from_json, theme_to_json};
    use super::*;
    use crate::theme;
    use serde_json::json;
    use std::prelude::v1::test;

    #[test]
    fn a_name_takes_the_next_free_number() {
        let taken = vec!["Nord (Custom)".to_string(), "Nord (Custom) (2)".to_string()];
        assert_eq!(unique_name("Fresh", &taken), "Fresh");
        assert_eq!(unique_name("nord (custom)", &taken), "nord (custom) (3)");
        assert_eq!(unique_name("Nord (Custom) (2)", &taken), "Nord (Custom) (3)");
    }

    #[test]
    fn an_export_file_is_named_from_its_slug() {
        assert_eq!(export_file_name("Nord (Custom)", "theme"), "nord-custom.gitvolt-theme.json");
        assert_eq!(export_file_name("%%", "theme"), "theme.gitvolt-theme.json");
    }

    #[test]
    fn a_shared_theme_goes_out_and_comes_back() {
        let def = theme::builtin("nord").unwrap();
        let text = theme_to_json(def, None);
        assert!(text.starts_with("{\n  \"gitvolt\": \"theme\",\n  \"version\": 1,\n  \"name\": \"Nord\""), "{text}");
        let back = theme_from_json(&text, &[], "custom-00000001".into()).unwrap();
        assert_eq!(back["base"], "nord");
        assert_eq!(back["name"], "Nord");
    }

    #[test]
    fn a_pasted_theme_is_checked_and_a_fence_is_tolerated() {
        let t = "```json\n{\"gitvolt\":\"theme\",\"version\":1,\"name\":\"X\",\"base\":\"bogus\",\"colors\":{\"blue\":\"#123\",\"nope\":\"#123\",\"red\":\"junk\"},\"graph\":[\"#000000\"]}\n```";
        let v = theme_from_json(t, &[json!({ "name": "X" })], "custom-00000002".into()).unwrap();
        assert_eq!(v["name"], "X (2)");
        assert_eq!(v["base"], "default-dark");
        assert_eq!(v["colors"], json!({ "blue": "#123" }));
        assert_eq!(v["graph"], json!([]));
        assert!(theme_from_json("{\"gitvolt\":\"branch-preset\",\"version\":1}", &[], "x".into()).is_none());
        assert!(theme_from_json("not json", &[], "x".into()).is_none());
    }

    #[test]
    fn a_typed_colour_takes_its_hash_optional() {
        assert_eq!(typed_colour("abc").as_deref(), Some("#aabbcc"));
        assert_eq!(typed_colour(" #112233 ").as_deref(), Some("#112233"));
        assert_eq!(typed_colour("rgba(1, 2, 3, 0.5)").as_deref(), Some("rgba(1, 2, 3, 0.5)"));
        assert_eq!(typed_colour("nope"), None);
        assert_eq!(as_hex(Col { r: 1, g: 2, b: 3, a: 0.5 }), "#01020380");
    }
}
