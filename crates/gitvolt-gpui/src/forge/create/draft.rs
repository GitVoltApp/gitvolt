//! An MR/PR draft: its route, its prefill and template, what blocks it, the request it sends, and the forge's own new-MR link.

use super::{MAX_MR_DRAFTS, MAX_URL_LENGTH, MR_DRAFT_MAX_AGE_SECS};
use gitvolt_core::forge::ForgeKind;
use gitvolt_core::forge::create::CreateContext;
use gitvolt_core::forge::types::{
    CreateMr, CreatePart, ForgeProject, ForgeProjectSettings, ForgeUser, MrTemplate, PartFailure, SourceRef,
    SquashOption,
};
use serde::{Deserialize, Serialize};

/// One per repository and source branch, once the user changed something; an untouched prefill is made again on each open.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MrDraft {
    pub(crate) source_remote: String,
    pub(crate) target_remote: String,
    pub(crate) target_branch: String,
    pub(crate) title: String,
    pub(crate) description: String,
    /// The description as the prefill or a template last wrote it.
    prefilled: String,
    pub(crate) template: Option<String>,
    pub(crate) reviewers: Vec<ForgeUser>,
    pub(crate) assignees: Vec<ForgeUser>,
    pub(crate) labels: Vec<String>,
    pub(crate) draft: bool,
    /// GitLab only.
    pub(crate) squash: Option<bool>,
    pub(crate) delete_source_branch: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Route {
    pub(crate) source_remote: String,
    pub(crate) target_remote: String,
    pub(crate) target_branch: String,
}

impl MrDraft {
    pub(super) fn route(&self) -> Route {
        Route {
            source_remote: self.source_remote.clone(),
            target_remote: self.target_remote.clone(),
            target_branch: self.target_branch.clone(),
        }
    }

    pub(super) fn on(mut self, r: &Route) -> Self {
        self.source_remote = r.source_remote.clone();
        self.target_remote = r.target_remote.clone();
        self.target_branch = r.target_branch.clone();
        self
    }
}

pub(super) fn draft_key(repo_path: &str, branch: &str) -> String {
    format!("{repo_path}\0{branch}")
}

/// Only what the flyout needs: no email address is kept.
pub(super) fn slim(mut d: MrDraft) -> MrDraft {
    for u in d.reviewers.iter_mut().chain(d.assignees.iter_mut()) {
        u.email = None;
    }
    d
}

/// Drops drafts past their age, then the oldest beyond the cap.
pub(super) fn prune_drafts(all: &mut serde_json::Map<String, serde_json::Value>, now: f64) {
    let at = |v: &serde_json::Value| v["savedAt"].as_f64().unwrap_or(now);
    all.retain(|_, v| now - at(v) <= MR_DRAFT_MAX_AGE_SECS);
    while all.len() > MAX_MR_DRAFTS {
        let Some(oldest) = all.iter().min_by(|a, b| at(a.1).total_cmp(&at(b.1))).map(|p| p.0.clone()) else { break };
        all.remove(&oldest);
    }
}

fn default_template(templates: &[MrTemplate]) -> Option<&MrTemplate> {
    if templates.len() == 1 {
        return templates.first();
    }
    templates.iter().find(|t| t.name.eq_ignore_ascii_case("default"))
}

/// The first commit's body, a blank line, then the template.
fn join_description(body: &str, template: Option<&MrTemplate>) -> String {
    [body.trim(), template.map_or("", |t| t.body.trim())]
        .iter()
        .filter(|s| !s.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub(super) struct Toggle {
    pub(crate) value: bool,
    pub(crate) locked: bool,
    pub(crate) caption: Option<&'static str>,
}

/// GitLab's squash, from the project.
pub(super) fn squash_toggle(s: &ForgeProjectSettings) -> Toggle {
    match s.squash {
        SquashOption::Always => Toggle { value: true, locked: true, caption: Some("This project always squashes") },
        SquashOption::Never => {
            Toggle { value: false, locked: true, caption: Some("This project doesn't allow squashing") }
        }
        SquashOption::DefaultOn => Toggle { value: true, locked: false, caption: None },
        _ => Toggle { value: false, locked: false, caption: None },
    }
}

/// The remote whose name is the longest matching prefix of the push target, and the branch's name there (web: `pushedAs`).
pub(super) fn pushed_as(push_target: Option<&str>, remotes: &[String]) -> Option<(String, String)> {
    let t = push_target?;
    let mut names: Vec<&String> = remotes.iter().collect();
    names.sort_by_key(|n| std::cmp::Reverse(n.len()));
    let r = names.into_iter().find(|n| t.starts_with(&format!("{n}/")))?;
    Some((r.clone(), t[r.len() + 1..].to_string()))
}

/// The branch's name on the source remote: its push target's there, unless that's the target branch itself in the same project.
pub(super) fn source_branch_of(
    branch: &str,
    pushed: Option<&(String, String)>,
    source_remote: &str,
    target_branch: &str,
    same_project: bool,
) -> String {
    match pushed {
        Some((r, b)) if r == source_remote && !(same_project && b == target_branch) => b.clone(),
        _ => branch.to_string(),
    }
}

/// The local commits the remote's branch doesn't have: `None` when they differ by a count not known.
pub(super) fn unpushed_count(local: Option<(&str, Option<&str>, u32)>, remote: Option<(&str, &str)>) -> Option<u32> {
    let (Some((target, upstream, ahead)), Some((r_target, r_full))) = (local, remote) else { return Some(0) };
    if target == r_target {
        return Some(0);
    }
    (upstream == Some(r_full)).then_some(ahead)
}

pub(super) fn default_target(
    branch: &str,
    stack: Option<&[String]>,
    pushed_of: impl Fn(&str) -> Option<String>,
    project_default: Option<&str>,
) -> String {
    if let Some(s) = stack
        && let Some(i) = s.iter().position(|b| b == branch)
        && i > 0
    {
        return pushed_of(&s[i - 1]).unwrap_or_else(|| s[i - 1].clone());
    }
    project_default.unwrap_or("main").to_string()
}

pub(super) fn fresh_draft(ctx: &CreateContext, route: &Route) -> MrDraft {
    let tpl = default_template(&ctx.templates);
    let body = ctx.first_commit.as_ref().map_or("", |c| c.body.as_str());
    let description = join_description(body, tpl);
    let gitlab = ctx.project.kind == ForgeKind::GitLab;
    MrDraft {
        source_remote: route.source_remote.clone(),
        target_remote: route.target_remote.clone(),
        target_branch: route.target_branch.clone(),
        title: ctx.first_commit.as_ref().map_or(String::new(), |c| c.summary.clone()),
        prefilled: description.clone(),
        description,
        template: tpl.map(|t| t.path.clone()),
        reviewers: Vec::new(),
        assignees: Vec::new(),
        labels: Vec::new(),
        draft: false,
        squash: gitlab.then(|| squash_toggle(&ctx.settings).value),
        delete_source_branch: gitlab.then_some(ctx.settings.delete_source_branch),
    }
}

/// `tpl` in place of the current template; `edited`: the description isn't what the prefill or a template wrote.
pub(super) fn with_template(d: &MrDraft, ctx: &CreateContext, tpl: Option<&MrTemplate>) -> (MrDraft, bool) {
    let description = join_description(ctx.first_commit.as_ref().map_or("", |c| c.body.as_str()), tpl);
    let edited = d.description != d.prefilled;
    (
        MrDraft { prefilled: description.clone(), description, template: tpl.map(|t| t.path.clone()), ..d.clone() },
        edited,
    )
}

pub(super) fn create_request(d: &MrDraft, ctx: &CreateContext, source_branch: &str) -> CreateMr {
    let gitlab = ctx.project.kind == ForgeKind::GitLab;
    CreateMr {
        source: SourceRef { project: ctx.source_project.clone(), branch: source_branch.to_string() },
        target_branch: d.target_branch.clone(),
        title: d.title.trim().to_string(),
        description: d.description.clone(),
        draft: d.draft,
        reviewers: d.reviewers.iter().map(|u| u.id).collect(),
        assignees: d.assignees.iter().map(|u| u.id).collect(),
        labels: d.labels.clone(),
        squash: if gitlab && !squash_toggle(&ctx.settings).locked { d.squash } else { None },
        delete_source_branch: if gitlab { d.delete_source_branch } else { None },
    }
}

/// Why Create is disabled.
pub(super) fn create_blocked(
    d: &MrDraft,
    source_branch: &str,
    on_remote: bool,
    source_project: &str,
    target_project: &str,
) -> Option<String> {
    if !on_remote {
        return Some(format!("Push {source_branch} to {} first", d.source_remote));
    }
    if source_project == target_project && source_branch == d.target_branch {
        return Some(format!("{source_branch} can't target itself"));
    }
    d.title.trim().is_empty().then(|| "Enter a title".to_string())
}

fn part_word(p: &CreatePart) -> &'static str {
    match p {
        CreatePart::Reviewers => "reviewers",
        CreatePart::Assignees => "assignees",
        CreatePart::Labels => "labels",
    }
}

pub(super) fn parts_text(parts: &[CreatePart]) -> String {
    let words: Vec<&str> = parts.iter().map(part_word).collect();
    match words.split_last() {
        None => String::new(),
        Some((last, [])) => last.to_string(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    }
}

pub(super) fn failure_text(failed: &[PartFailure]) -> String {
    failed
        .iter()
        .map(|f| format!("couldn't add {}: {}", part_word(&f.part), f.message.trim_end_matches('.')))
        .collect::<Vec<_>>()
        .join("; ")
}

fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn segments(s: &str) -> String {
    s.split('/').map(encode).collect::<Vec<_>>().join("/")
}

fn query(pairs: &[(&str, String)]) -> String {
    pairs
        .iter()
        .filter(|p| !p.1.is_empty())
        .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
        .collect::<Vec<_>>()
        .join("&")
}

fn marked(title: &str, marks: &[&str]) -> bool {
    let t = title.trim_start().to_lowercase();
    marks.iter().any(|m| t.starts_with(m))
}

/// The forge's own new-MR/PR page, prefilled where its URL takes it: the URL, and whether the description, and more, were left out.
pub(super) fn new_mr_url(
    target: &ForgeProject,
    source_project: &str,
    source_branch: &str,
    d: &MrDraft,
) -> (String, bool, bool) {
    let fork = source_project != target.path;
    let build = |description: &str, labels: &[String], title_text: &str| -> String {
        let trimmed = title_text.trim();
        match target.kind {
            ForgeKind::GitLab => {
                let base = if fork && target.web_url.ends_with(&target.path) {
                    format!(
                        "{}{}",
                        &target.web_url[..target.web_url.len() - target.path.len()],
                        segments(source_project)
                    )
                } else {
                    target.web_url.clone()
                };
                let title =
                    if d.draft && !title_text.is_empty() && !marked(title_text, &["draft:", "[draft]", "(draft)"]) {
                        format!("Draft: {trimmed}")
                    } else {
                        trimmed.to_string()
                    };
                let mut q = vec![("merge_request[source_branch]", source_branch.to_string())];
                if fork {
                    q.push(("merge_request[target_project_id]", target.id.to_string()));
                }
                q.extend([
                    ("merge_request[target_branch]", d.target_branch.clone()),
                    ("merge_request[title]", title),
                    ("merge_request[description]", description.to_string()),
                ]);
                format!("{base}/-/merge_requests/new?{}", query(&q))
            }
            _ => {
                let owner = source_project.split('/').next().unwrap_or_default();
                let head = if fork {
                    format!("{}:{}", encode(owner), segments(source_branch))
                } else {
                    segments(source_branch)
                };
                let root = format!("{}/compare/{}...{head}", target.web_url, segments(&d.target_branch));
                if target.kind == ForgeKind::Forgejo {
                    let title = if d.draft && !title_text.is_empty() && !marked(title_text, &["wip:", "[wip]"]) {
                        format!("WIP: {trimmed}")
                    } else {
                        trimmed.to_string()
                    };
                    return format!(
                        "{root}?{}",
                        query(&[("expand", "1".into()), ("title", title), ("body", description.to_string())])
                    );
                }
                let people = d.assignees.iter().map(|u| u.username.as_str()).collect::<Vec<_>>().join(",");
                format!(
                    "{root}?{}",
                    query(&[
                        ("expand", "1".into()),
                        ("title", trimmed.to_string()),
                        ("body", description.to_string()),
                        ("labels", labels.join(",")),
                        ("assignees", people)
                    ])
                )
            }
        }
    };
    let full = build(&d.description, &d.labels, &d.title);
    if full.len() <= MAX_URL_LENGTH || d.description.is_empty() {
        return (full, false, false);
    }
    let no_desc = build("", &d.labels, &d.title);
    if no_desc.len() <= MAX_URL_LENGTH {
        return (no_desc, true, false);
    }
    let no_labels = build("", &[], &d.title);
    if no_labels.len() <= MAX_URL_LENGTH {
        return (no_labels, true, true);
    }
    (build("", &[], ""), true, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn project(kind: &str, path: &str) -> ForgeProject {
        serde_json::from_value(serde_json::json!({"kind": kind, "id": 7, "host": "forge.example.com", "path": path, "name": "p", "owner": "o", "webUrl": format!("https://forge.example.com/{path}"), "defaultBranch": "main", "cloneHttps": "", "cloneSsh": "", "forkOf": null, "updatedAt": null, "archived": false})).unwrap()
    }

    fn ctx(kind: &str, templates: Vec<MrTemplate>) -> CreateContext {
        serde_json::from_value(serde_json::json!({"project": project(kind, "g/p"), "sourceProject": "g/p", "settings": {"mergeMethods": ["merge"], "squash": "defaultOn", "deleteSourceBranch": true}, "templates": templates, "templatesLocal": false, "firstCommit": {"summary": "Add the widget", "body": "It spins.", "count": 2}})).unwrap()
    }

    fn route() -> Route {
        Route { source_remote: "origin".into(), target_remote: "origin".into(), target_branch: "main".into() }
    }

    fn template(name: &str, body: &str) -> MrTemplate {
        MrTemplate { name: name.into(), path: format!("{name}.md"), body: body.into() }
    }

    #[test]
    fn a_draft_is_prefilled_from_the_first_commit_and_the_default_template() {
        let d = fresh_draft(&ctx("gitlab", vec![template("Default", "## Why\n"), template("Bug", "b")]), &route());
        assert_eq!(d.title, "Add the widget");
        assert_eq!(d.description, "It spins.\n\n## Why");
        assert_eq!(d.template.as_deref(), Some("Default.md"));
        assert_eq!((d.squash, d.delete_source_branch), (Some(true), Some(true)));
        let gh = fresh_draft(&ctx("github", vec![template("Bug", "b"), template("Other", "o")]), &route());
        assert_eq!(gh.template, None);
        assert_eq!((gh.squash, gh.delete_source_branch), (None, None));
    }

    #[test]
    fn a_template_says_when_it_replaces_edits() {
        let c = ctx("github", vec![template("Bug", "b")]);
        let mut d = fresh_draft(&c, &route());
        assert!(!with_template(&d, &c, None).1);
        d.description = "edited".into();
        let (next, edited) = with_template(&d, &c, None);
        assert!(edited);
        assert_eq!(next.description, "It spins.");
    }

    #[test]
    fn what_blocks_create() {
        let mut d = fresh_draft(&ctx("github", Vec::new()), &route());
        assert_eq!(create_blocked(&d, "dev", false, "g/p", "g/p").as_deref(), Some("Push dev to origin first"));
        assert_eq!(create_blocked(&d, "main", true, "g/p", "g/p").as_deref(), Some("main can't target itself"));
        assert_eq!(create_blocked(&d, "main", true, "fork/p", "g/p"), None);
        d.title = "  ".into();
        assert_eq!(create_blocked(&d, "dev", true, "g/p", "g/p").as_deref(), Some("Enter a title"));
    }

    #[test]
    fn where_it_is_pushed() {
        let remotes = vec!["origin".to_string(), "up/stream".to_string()];
        assert_eq!(pushed_as(Some("up/stream/x/y"), &remotes), Some(("up/stream".into(), "x/y".into())));
        assert_eq!(pushed_as(Some("gone/x"), &remotes), None);
        let p = ("origin".to_string(), "main".to_string());
        assert_eq!(source_branch_of("feature", Some(&p), "origin", "main", true), "feature");
        assert_eq!(source_branch_of("feature", Some(&p), "origin", "dev", true), "main");
        assert_eq!(source_branch_of("feature", Some(&p), "fork", "dev", true), "feature");
    }

    #[test]
    fn what_isnt_pushed_yet() {
        assert_eq!(unpushed_count(Some(("a", None, 0)), Some(("a", "r"))), Some(0));
        assert_eq!(unpushed_count(Some(("a", Some("r"), 3)), Some(("b", "r"))), Some(3));
        assert_eq!(unpushed_count(Some(("a", Some("x"), 3)), Some(("b", "r"))), None);
        assert_eq!(unpushed_count(None, None), Some(0));
    }

    #[test]
    fn the_stack_decides_the_target() {
        let s = vec!["a".to_string(), "b".to_string()];
        assert_eq!(default_target("b", Some(&s), |_| Some("a-pushed".into()), Some("main")), "a-pushed");
        assert_eq!(default_target("a", Some(&s), |_| None, Some("main")), "main");
        assert_eq!(default_target("x", None, |_| None, None), "main");
    }

    #[test]
    fn the_request_sends_squash_only_while_the_project_leaves_it_open() {
        let mut c = ctx("gitlab", Vec::new());
        let d = fresh_draft(&c, &route());
        assert_eq!(create_request(&d, &c, "dev").squash, Some(true));
        c.settings.squash = SquashOption::Always;
        assert_eq!(create_request(&d, &c, "dev").squash, None);
    }

    #[test]
    fn the_forges_new_page_is_prefilled_where_it_can_be() {
        let mut d = fresh_draft(&ctx("gitlab", Vec::new()), &route());
        d.draft = true;
        let (u, ..) = new_mr_url(&project("gitlab", "g/p"), "g/p", "feat/a", &d);
        assert!(
            u.starts_with(
                "https://forge.example.com/g/p/-/merge_requests/new?merge_request%5Bsource_branch%5D=feat%2Fa"
            ),
            "{u}"
        );
        assert!(u.contains("Draft%3A%20Add%20the%20widget"));
        let (u, ..) = new_mr_url(&project("github", "g/p"), "fork/p", "feat/a", &d);
        assert!(u.starts_with("https://forge.example.com/g/p/compare/main...fork:feat/a?expand=1"), "{u}");
        let (u, ..) = new_mr_url(&project("forgejo", "g/p"), "g/p", "x", &d);
        assert!(u.contains("title=WIP%3A%20Add"), "{u}");
        d.description = "x".repeat(MAX_URL_LENGTH * 2);
        let (u, without, more) = new_mr_url(&project("github", "g/p"), "g/p", "x", &d);
        assert!(without && !more && u.len() <= MAX_URL_LENGTH);
    }

    #[test]
    fn parts_read_as_a_list() {
        assert_eq!(
            parts_text(&[CreatePart::Reviewers, CreatePart::Assignees, CreatePart::Labels]),
            "reviewers, assignees and labels"
        );
        assert_eq!(parts_text(&[CreatePart::Labels]), "labels");
        assert_eq!(
            failure_text(&[PartFailure { part: CreatePart::Reviewers, message: "Nope.".into() }]),
            "couldn't add reviewers: Nope"
        );
    }

    #[test]
    fn drafts_are_capped_and_age_out() {
        let now = 1_000_000_000.;
        let mut all = serde_json::Map::new();
        for i in 0..(MAX_MR_DRAFTS + 3) {
            all.insert(format!("k{i}"), serde_json::json!({ "savedAt": now - i as f64 }));
        }
        all.insert("old".into(), serde_json::json!({ "savedAt": now - MR_DRAFT_MAX_AGE_SECS - 1. }));
        prune_drafts(&mut all, now);
        assert_eq!(all.len(), MAX_MR_DRAFTS);
        assert!(
            all.contains_key("k0") && !all.contains_key("old") && !all.contains_key(&format!("k{}", MAX_MR_DRAFTS + 2))
        );
    }
}
