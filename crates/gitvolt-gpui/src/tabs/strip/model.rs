//! The tabs and their groups as the profile holds them (`tabGroups.ts`): moving, joining and leaving a group.

use serde_json::{Value, json};

/// The tabs and their groups, as the profile holds them.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Strip {
    pub(super) tabs: Vec<String>,
    pub(super) groups: Vec<Value>,
}

#[derive(Clone, Debug)]
pub(super) enum Place {
    Before(String),
    After(String),
}

impl Strip {
    pub(super) fn group_of(&self, tab: &str) -> Option<&Value> {
        self.groups.iter().find(|g| g["tabs"].as_array().is_some_and(|t| t.iter().any(|x| x == tab)))
    }

    pub(super) fn group(&self, id: &str) -> Option<&Value> {
        self.groups.iter().find(|g| g["id"] == id)
    }

    pub(super) fn members(&self, id: &str) -> Vec<String> {
        self.group(id)
            .and_then(|g| g["tabs"].as_array())
            .map_or(Vec::new(), |t| t.iter().filter_map(|x| x.as_str().map(String::from)).collect())
    }

    fn normalized(mut self) -> Self {
        crate::tabs::normalize_groups(&mut self.groups, &self.tabs);
        self.tabs = crate::tabs::contiguous(&self.tabs, &self.groups);
        crate::tabs::normalize_groups(&mut self.groups, &self.tabs);
        self
    }

    fn leave(&mut self, tab: &str) {
        for g in &mut self.groups {
            if let Some(t) = g["tabs"].as_array_mut() {
                t.retain(|x| x != tab);
            }
        }
    }

    fn move_to(&mut self, tab: &str, at: &Place) {
        let Some(from) = self.tabs.iter().position(|x| x == tab) else { return };
        let moved = self.tabs.remove(from);
        let reference = match at {
            Place::Before(r) | Place::After(r) => self.tabs.iter().position(|x| x == r),
        };
        let Some(r) = reference else {
            self.tabs.insert(from, moved);
            return;
        };
        self.tabs.insert(if matches!(at, Place::Before(_)) { r } else { r + 1 }, moved);
    }

    fn join(&mut self, tab: &str, id: &str) {
        self.leave(tab);
        if let Some(t) = self.groups.iter_mut().find(|g| g["id"] == id).and_then(|g| g["tabs"].as_array_mut()) {
            t.push(json!(tab));
        }
    }

    /// Dragged to `at`, in `group` (web: `placeTab`).
    pub(super) fn place_tab(&self, tab: &str, at: Option<&Place>, group: Option<&str>) -> Self {
        let mut q = self.clone();
        if let Some(at) = at {
            q.move_to(tab, at);
        }
        if !q.tabs.iter().any(|x| x == tab) {
            return self.clone();
        }
        match group.filter(|g| q.group(g).is_some()) {
            Some(g) => q.join(tab, g),
            None => q.leave(tab),
        }
        q.normalized()
    }

    /// Beside the target on the side it came from, in its group, or a new one of the two (web: `groupOnto`).
    pub(super) fn group_onto(&self, tab: &str, target: &str, id: &str, color: &str) -> Self {
        let (Some(from), Some(to)) =
            (self.tabs.iter().position(|x| x == tab), self.tabs.iter().position(|x| x == target))
        else {
            return self.clone();
        };
        if from == to {
            return self.clone();
        }
        let mut q = self.clone();
        q.move_to(tab, &if from < to { Place::Before(target.to_string()) } else { Place::After(target.to_string()) });
        q.leave(tab);
        q.groups.retain(|g| g["tabs"].as_array().is_some_and(|t| !t.is_empty()));
        if let Some(g) = q.group_of(target).map(|g| g["id"].as_str().unwrap_or_default().to_string()) {
            q.join(tab, &g);
            return q.normalized();
        }
        q.groups.push(json!({ "id": id, "name": "", "color": color, "collapsed": false, "tabs": [tab, target] }));
        q.normalized()
    }

    /// A whole group, past another whole (web: `moveGroup`).
    pub(super) fn move_group(&self, id: &str, at: &Place) -> Self {
        let mine = self.members(id);
        let (Place::Before(reference) | Place::After(reference)) = at;
        if mine.is_empty() || mine.contains(reference) {
            return self.clone();
        }
        let other = self
            .group_of(reference)
            .map(|g| g["id"].as_str().unwrap_or_default().to_string())
            .map(|g| self.members(&g));
        let before = matches!(at, Place::Before(_));
        let target = match &other {
            Some(o) if before => o.first().cloned(),
            Some(o) => o.last().cloned(),
            None => Some(reference.clone()),
        };
        let rest: Vec<String> = self.tabs.iter().filter(|t| !mine.contains(t)).cloned().collect();
        let Some(r) = target.and_then(|t| rest.iter().position(|x| *x == t)) else { return self.clone() };
        let i = if before { r } else { r + 1 };
        let moving: Vec<String> = self.tabs.iter().filter(|t| mine.contains(t)).cloned().collect();
        let tabs = rest[..i].iter().chain(&moving).chain(&rest[i..]).cloned().collect();
        Self { tabs, groups: self.groups.clone() }.normalized()
    }

    /// Each group's chip before its first tab, what a collapsed group hides left out (web: `stripItems`).
    pub(super) fn items(&self, active: Option<&str>) -> Vec<String> {
        self.laid_out(active).into_iter().filter(|(_, hidden)| !hidden).map(|(k, _)| k).collect()
    }

    /// `items`, with a collapsed group's tabs too, each saying it's hidden: as the web UI's, they stay laid out at no width, so
    /// collapsing and expanding slide.
    pub(super) fn laid_out(&self, active: Option<&str>) -> Vec<(String, bool)> {
        let mut out = Vec::new();
        for t in &self.tabs {
            let g = self.group_of(t);
            if let Some(g) = g
                && g["tabs"][0] == t.as_str()
            {
                out.push((format!("chip:{}", g["id"].as_str().unwrap_or_default()), false));
            }
            let hidden = g.is_some_and(|g| g["collapsed"] == true) && active != Some(t.as_str());
            out.push((format!("tab:{t}"), hidden));
        }
        out
    }
}
