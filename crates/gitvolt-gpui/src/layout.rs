//! The sizes a drag sets, remembered (`ui/src/app/state.ts`): the sidebar's width and panels, the details panel's width
//! and a repository's graph columns go into the profile, as the web UI's do; what the web keeps in localStorage (the zoom,
//! the details and WIP splits, the Open screen's order) is a small file in this build's cache folder.

use crate::app::{GitVolt, Tab};
use crate::model::{Col, ColumnPrefs, HIDEABLE};
use crate::sidebar::SectionKind;
use serde_json::{Value, json};
use std::path::PathBuf;

const KINDS: [SectionKind; 7] = [
    SectionKind::Gitflow,
    SectionKind::Local,
    SectionKind::Remote,
    SectionKind::Worktrees,
    SectionKind::Stashes,
    SectionKind::Tags,
    SectionKind::Submodules,
];

pub(crate) fn file() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    Some(gitvolt_core::paths::cache_base()?.join(crate::APP_DIR).join("layout.json"))
}

fn col_key(c: Col) -> &'static str {
    match c {
        Col::Labels => "labels",
        Col::Graph => "graph",
        Col::Pipeline => "pipeline",
        Col::Message => "message",
        Col::Author => "author",
        Col::Date => "date",
        Col::Sha => "sha",
    }
}

/// The zoom the last run left: before the first window, as the web UI's localStorage.
pub(crate) fn saved_zoom() -> Option<u64> {
    let v: Value = serde_json::from_slice(&std::fs::read(file()?).ok()?).ok()?;
    v["prefs"]["zoom"].as_u64()
}

impl GitVolt {
    /// What the last run left, once at the start.
    pub(crate) fn load_layout(&mut self) {
        let Some(v) = file().and_then(|f| std::fs::read(f).ok()).and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        else {
            return;
        };
        self.apply_layout(&v);
    }

    fn apply_layout(&mut self, v: &Value) {
        if let Some(w) = v["sidebarWidth"].as_f64() {
            self.sidebar_w = (w as f32).clamp(crate::sidebar::MIN_W, crate::sidebar::MAX_W);
        }
        self.sidebar_narrow = v["sidebarNarrow"].as_bool().unwrap_or(false);
        if let Some(w) = v["detailsWidth"].as_f64() {
            self.details_w = (w as f32).clamp(crate::details::DETAILS_MIN, crate::details::DETAILS_MAX);
        }
        self.repo_order =
            if v["yourReposOrder"] == "alpha" { crate::open::RepoOrder::Alpha } else { crate::open::RepoOrder::Recent };
        self.repo_grouped = v["yourReposLayout"] == "grouped";
        self.branch_order_recent = v["branchPickerOrder"] == "recent";
        if let Some(r) = v["detailsSplit"].as_f64() {
            self.details_split = (r as f32).clamp(0.1, 0.75);
        }
        if let Some(r) = v["wipRatio"].as_f64() {
            self.wip_ratio = (r as f32).clamp(0.05, 0.95);
        }
        if let Some(c) = v["wipCollapsed"].as_array() {
            for (i, on) in c.iter().take(3).enumerate() {
                self.wip_closed[i] = on.as_bool() == Some(true);
            }
        }
        if let Some(m) = v["syncButton"].as_str() {
            self.sync_mode = crate::sync::SyncMode::of(m);
        }
        if let Some(m) = v["prefs"].as_object() {
            for (k, x) in m {
                self.prefs[k] = x.clone();
            }
        }
        self.last_opener = self.prefs["openIn"].as_str().map(str::to_string);
        crate::metrics::set_density(self.prefs["density"].as_str().unwrap_or("standard"));
        crate::diff::view::load_saved_prefs(&self.prefs);
        crate::delimited::load_pick(&self.prefs);
        self.saved_columns = v["columns"].clone();
        for kind in KINDS {
            if let Some(h) = v["sidebarPanels"][kind.key()].as_f64() {
                self.side_weights.insert(kind, h as f32);
            }
        }
    }

    fn layout_json(&self) -> Value {
        let panels: serde_json::Map<String, Value> =
            self.side_weights.iter().map(|(k, h)| (k.key().to_string(), json!(h))).collect();
        let mut columns = self.saved_columns.as_object().cloned().unwrap_or_default();
        for tab in &self.tabs {
            let p = &tab.column_prefs;
            let hidden: Vec<&str> =
                HIDEABLE.iter().filter(|(c, _)| tab.hidden_columns.contains(c)).map(|(c, _)| col_key(*c)).collect();
            columns.insert(tab.worktree.clone(), json!({ "labels": p.labels, "graph": p.graph, "author": p.author, "date": p.date, "sha": p.sha, "message": p.message, "hidden": hidden }));
        }
        json!({ "prefs": self.prefs, "sidebarWidth": self.sidebar_w, "sidebarNarrow": self.sidebar_narrow, "sidebarPanels": panels, "branchPickerOrder": if self.branch_order_recent { "recent" } else { "alpha" }, "yourReposOrder": if self.repo_order == crate::open::RepoOrder::Alpha { "alpha" } else { "recent" }, "yourReposLayout": if self.repo_grouped { "grouped" } else { "merged" }, "detailsWidth": self.details_w, "detailsSplit": self.details_split, "columns": columns, "wipRatio": self.wip_ratio, "wipCollapsed": self.wip_closed, "syncButton": self.sync_mode.key() })
    }

    /// What the profile keeps of the sizes (`sidebarWidth`, `sidebarNarrow`, `sidebarPanels`, `rightPanelWidth`).
    pub(crate) fn apply_profile_layout(&mut self) {
        let p = &self.profile;
        if let Some(w) = p["sidebarWidth"].as_f64().filter(|w| *w > 0.) {
            self.sidebar_w = (w as f32).clamp(crate::sidebar::MIN_W, crate::sidebar::MAX_W);
        }
        self.sidebar_narrow = p["sidebarNarrow"] == true;
        if let Some(w) = p["rightPanelWidth"].as_f64() {
            self.details_w = (w as f32).clamp(crate::details::DETAILS_MIN, crate::details::DETAILS_MAX);
        }
        self.side_weights.clear();
        for kind in KINDS {
            if let Some(h) = p["sidebarPanels"][kind.key()].as_f64() {
                self.side_weights.insert(kind, h as f32);
            }
        }
        if let Some(m) = self.settings["syncButton"].as_str() {
            self.sync_mode = crate::sync::SyncMode::of(m);
        }
    }

    /// The sizes into the profile, and a repository's columns into its settings, saved as they change.
    fn save_profile_layout(&mut self) {
        if self.profile.is_null() {
            return;
        }
        let panels: serde_json::Map<String, Value> =
            self.side_weights.iter().map(|(k, h)| (k.key().to_string(), json!(h.round() as u32))).collect();
        let mut p = self.profile.clone();
        p["sidebarWidth"] = json!(self.sidebar_w.round() as u32);
        p["sidebarNarrow"] = json!(self.sidebar_narrow);
        p["sidebarPanels"] = json!(panels);
        p["rightPanelWidth"] = json!(self.details_w.round() as u32);
        for tab in self.tabs.iter().filter(|t| !t.is_open_tab()) {
            let (c, key) = (&tab.column_prefs, tab.settings_key());
            let hidden: Vec<&str> =
                HIDEABLE.iter().filter(|(x, _)| tab.hidden_columns.contains(x)).map(|(x, _)| col_key(*x)).collect();
            if !p["repos"].is_object() {
                p["repos"] = json!({});
            }
            if !p["repos"][&key].is_object() {
                p["repos"][&key] = crate::presets::no_repo();
            }
            p["repos"][&key]["columns"] = json!({ "labels": c.labels as u32, "graph": c.graph.map(|g| g as u32), "author": c.author as u32, "date": c.date as u32, "sha": c.sha as u32, "message": c.message.map(|m| m as u32) });
            p["repos"][&key]["hiddenColumns"] = json!(hidden);
        }
        if p != self.profile {
            self.profile = p;
            let body = crate::write::call("saveProfile", json!({ "profile": self.profile }));
            if !cfg!(test) {
                let api = self.api.clone();
                self.rt.spawn(async move {
                    if let Ok(req) = crate::write::request_of(body) {
                        api.dispatch(req).await.ok();
                    }
                });
            }
        }
    }

    /// A repository's columns, as they were left.
    pub(crate) fn restore_columns(&self, tab: &mut Tab) {
        let saved = &self.profile["repos"][&tab.settings_key()];
        if saved["columns"].is_object() {
            let v = &saved["columns"];
            let d = ColumnPrefs::default();
            let num = |k: &str, or: f32| v[k].as_f64().map_or(or, |n| n as f32);
            tab.column_prefs = ColumnPrefs {
                labels: num("labels", d.labels),
                graph: v["graph"].as_f64().map(|n| n as f32),
                author: num("author", d.author),
                date: num("date", d.date),
                sha: num("sha", d.sha),
                message: v["message"].as_f64().map(|n| n as f32),
            };
            for (c, _) in HIDEABLE {
                if saved["hiddenColumns"].as_array().is_some_and(|h| h.iter().any(|x| x.as_str() == Some(col_key(c)))) {
                    tab.hidden_columns.insert(c);
                }
            }
            return;
        }
        let v = &self.saved_columns[&tab.worktree];
        if v.is_null() {
            return;
        }
        let d = ColumnPrefs::default();
        let num = |k: &str, or: f32| v[k].as_f64().map_or(or, |n| n as f32);
        tab.column_prefs = ColumnPrefs {
            labels: num("labels", d.labels),
            graph: v["graph"].as_f64().map(|n| n as f32),
            author: num("author", d.author),
            date: num("date", d.date),
            sha: num("sha", d.sha),
            message: v["message"].as_f64().map(|n| n as f32),
        };
        for (c, _) in HIDEABLE {
            if v["hidden"].as_array().is_some_and(|h| h.iter().any(|x| x.as_str() == Some(col_key(c)))) {
                tab.hidden_columns.insert(c);
            }
        }
    }

    /// At a drag's end; off the UI thread's way, it's one small write.
    pub(crate) fn save_layout(&mut self) {
        self.save_profile_layout();
        let Some(path) = file() else { return };
        let text = self.layout_json().to_string();
        self.rt.spawn(async move {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).ok();
            }
            std::fs::write(path, text).ok();
        });
    }
}
