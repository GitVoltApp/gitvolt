//! The thread handlers on `GitVolt`: reactions, resolve, edit, delete, quote, reply, and opening a note's file.

use super::{GITHUB_REACTIONS, PickerAt, STATE_SEARCH, append_note, note_line, quoted, toggled, without_note};
use crate::app::{GitVolt, core_repo};
use crate::forge::mrview::FieldKey;
use crate::forge::text::mr_ref;
use crate::md::links::LinkTarget;
use crate::ui::arm::{self, ArmRequest, Origin};
use gitvolt_core::api::Request;
use gitvolt_core::forge::ForgeKind;
use gitvolt_core::forge::types::{
    DiffPosition, ForgeDiscussion, ForgeMr, ForgeNote, ForgeReaction, NoteRef, ThreadState,
};
use gpui::prelude::*;
use gpui::*;

/// A reaction write waiting its turn on its note.
#[derive(Debug, Clone)]
pub(crate) struct ReactWrite {
    discussion: String,
    name: String,
    on: bool,
}

impl GitVolt {
    /// A system note's reference, clicked (`openLinkTarget`): an MR/PR's view (`#n` on GitHub and Forgejo when it's a PR),
    /// a loaded commit in the graph, else the forge's page in the browser.
    pub(crate) fn mr_open_ref(&mut self, target: LinkTarget, cx: &mut Context<Self>) {
        match target {
            LinkTarget::Mr { number, web_url } => self.forge_open_or_browse(number, web_url, cx),
            LinkTarget::Commit { sha, web_url: None } => self.go_to_sha_place(&sha, cx),
            LinkTarget::Commit { web_url: Some(url), .. } | LinkTarget::External { url } => self.forge_open_url(url),
            LinkTarget::File { .. } | LinkTarget::Anchor { .. } | LinkTarget::Inert => {}
        }
    }

    /// A file of the shown compare, at a note's line; or as soon as its files are read.
    pub(crate) fn open_compare_file_at(
        &mut self,
        tab: u32,
        path: &str,
        line: Option<(bool, u32, Option<u32>)>,
        cx: &mut Context<Self>,
    ) {
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) else { return };
        let Some(files) = t.files.as_ref() else {
            t.forge.note_after_compare = Some((path.to_string(), line));
            return;
        };
        let at = files.changes.iter().position(|f| f.path.as_ref() == path || f.old_path.as_deref() == Some(path));
        match at {
            Some(i) => {
                self.open_file(i, cx);
                if let Some((_, l, _)) = line {
                    self.with_diff(cx, |d| d.pending_line = Some(l.saturating_sub(1)));
                }
            }
            None => {
                let noun = crate::forge::text::mr_name(t.forge.kind.unwrap_or(ForgeKind::GitLab)).to_lowercase();
                crate::ui::toast::show(format!("{path} isn't changed in this {noun} any more"), cx)
            }
        }
    }

    fn mr_patch_threads(&mut self, tab: u32, number: u64, change: impl FnOnce(&mut Vec<ForgeDiscussion>)) {
        if let Some(l) = self
            .tabs
            .iter_mut()
            .find(|t| t.id == tab)
            .and_then(|t| std::rc::Rc::make_mut(&mut t.forge.discussions).get_mut(&number))
        {
            change(l);
        }
    }

    fn mr_note_mut<R>(
        &mut self,
        tab: u32,
        number: u64,
        discussion: &str,
        id: &str,
        f: impl FnOnce(&mut ForgeNote) -> R,
    ) -> Option<R> {
        let t = self.tabs.iter_mut().find(|t| t.id == tab)?;
        let d = std::rc::Rc::make_mut(&mut t.forge.discussions)
            .get_mut(&number)?
            .iter_mut()
            .find(|d| d.id == discussion)?;
        d.notes.iter_mut().find(|n| n.id == id).map(f)
    }

    /// The smiley: the note's picker opens, or closes if it's the one open. Its first control takes the keys, as the
    /// web's: GitLab's search, else the first emoji when the smiley was pressed from the keyboard (where the ring was).
    pub(super) fn mr_toggle_reaction_picker(
        &mut self,
        tab: u32,
        number: u64,
        kind: ForgeKind,
        at: PickerAt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let smiley = super::smiley_key(&at.note);
        let Some(ui) = self.mr_ui(tab, number) else { return };
        if ui.reaction_picker.as_ref().is_some_and(|p| p.note == at.note) {
            ui.reaction_picker = None;
        } else {
            ui.reaction_picker = Some(at);
            // A picker starts with an empty search, as each of the web's is its own.
            STATE_SEARCH.with_borrow_mut(|s| *s = None);
            if kind == ForgeKind::GitLab {
                let input = super::view::picker_search(cx);
                window.focus(&input.read(cx).focus.clone(), cx);
            } else if self.flyout_kb.as_deref() == Some(smiley.as_str()) {
                self.flyout_kb = Some(format!("mr-pick:{}", GITHUB_REACTIONS[0].0));
            }
        }
        cx.notify();
    }

    /// Shown at once, then sent; the forge's answer replaces it, a refusal puts it back and a toast says why. A note's
    /// writes go one after the other, so two quick clicks can't cross (web: `toggleReaction`).
    pub(super) fn mr_toggle_reaction(
        &mut self,
        tab: u32,
        number: u64,
        discussion: String,
        id: String,
        name: String,
        cx: &mut Context<Self>,
    ) {
        let me = self.tabs.iter().find(|t| t.id == tab).and_then(|t| t.forge.me.clone());
        let Some(before) = self.mr_note_mut(tab, number, &discussion, &id, |n| n.reactions.clone()) else { return };
        let on = !before.iter().any(|r| r.name == name && r.mine);
        let next = toggled(&before, &name, on, me.as_deref());
        self.mr_note_mut(tab, number, &discussion, &id, |n| n.reactions = next);
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) else { return };
        let queue = t.forge.react_queues.entry((number, id.clone())).or_default();
        queue.push_back(ReactWrite { discussion, name, on });
        if queue.len() == 1 {
            self.mr_react_next(tab, number, id, cx);
        }
    }

    /// The note's first queued reaction write, sent; the next one once it's answered.
    fn mr_react_next(&mut self, tab: u32, number: u64, id: String, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.iter().find(|t| t.id == tab) else { return };
        let Some(w) = t.forge.react_queues.get(&(number, id.clone())).and_then(|q| q.front()).cloned() else { return };
        let note = NoteRef { discussion: w.discussion.clone(), note: id.clone() };
        let req = Request::ForgeReact { repo: core_repo(tab), number, note, name: w.name.clone(), on: w.on };
        self.forge_ask::<Vec<ForgeReaction>>(req, cx, move |v, answer, cx| {
            v.mr_reacted(tab, number, &id, &w, answer, cx);
            v.mr_react_next(tab, number, id, cx);
        });
    }

    /// A reaction write's answer: the forge's list goes in, or, refused, this one change is undone, whatever else changed
    /// meanwhile; then it leaves the note's queue.
    pub(super) fn mr_reacted(
        &mut self,
        tab: u32,
        number: u64,
        id: &str,
        w: &ReactWrite,
        answer: Result<Vec<ForgeReaction>, String>,
        cx: &mut Context<Self>,
    ) {
        let me = self.tabs.iter().find(|t| t.id == tab).and_then(|t| t.forge.me.clone());
        match answer {
            Ok(r) => {
                self.forge_written(tab, cx);
                self.mr_note_mut(tab, number, &w.discussion, id, |n| n.reactions = r);
            }
            Err(e) => {
                let now = self.mr_note_mut(tab, number, &w.discussion, id, |n| n.reactions.clone()).unwrap_or_default();
                let back = toggled(&now, &w.name, !w.on, me.as_deref());
                self.mr_note_mut(tab, number, &w.discussion, id, |n| n.reactions = back);
                let failure = if w.on { "Couldn't add the reaction" } else { "Couldn't remove the reaction" };
                crate::ui::toast::show_error(format!("{failure}: {e}"), cx);
            }
        }
        if let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab)
            && let Some(q) = t.forge.react_queues.get_mut(&(number, id.to_string()))
        {
            q.pop_front();
            if q.is_empty() {
                t.forge.react_queues.remove(&(number, id.to_string()));
            }
        }
    }

    /// Shown at once, put back (with the forge's reason) if refused (web: `resolveThread`).
    pub(super) fn mr_resolve(
        &mut self,
        tab: u32,
        number: u64,
        discussion: String,
        resolved: bool,
        failure: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(t) = self.tabs.iter().find(|t| t.id == tab) else { return };
        let Some(before) = t
            .forge
            .discussions
            .get(&number)
            .and_then(|l| l.iter().find(|d| d.id == discussion))
            .map(|d| (d.resolved, d.resolved_by.clone(), d.resolved_at))
        else {
            return;
        };
        let me = t.forge.me.clone();
        let now = (t.forge.kind == Some(ForgeKind::GitLab)).then_some(crate::forge::poll::now_ms() / 1000);
        let d2 = discussion.clone();
        self.mr_patch_threads(tab, number, move |l| {
            if let Some(d) = l.iter_mut().find(|d| d.id == d2) {
                d.resolved = resolved;
                d.resolved_by = if resolved { me } else { None };
                d.resolved_at = if resolved { now } else { None };
            }
        });
        cx.notify();
        let failure = failure.unwrap_or_else(|| {
            if resolved {
                "Couldn't resolve the thread".to_string()
            } else {
                "Couldn't unresolve the thread".to_string()
            }
        });
        let d3 = discussion.clone();
        self.forge_ask::<ThreadState>(
            Request::ForgeResolve { repo: core_repo(tab), number, discussion, resolved },
            cx,
            move |v, answer, cx| match answer {
                Ok(s) => {
                    v.forge_written(tab, cx);
                    v.mr_patch_threads(tab, number, |l| {
                        if let Some(d) = l.iter_mut().find(|d| d.id == d3) {
                            d.resolved = s.resolved;
                            d.resolved_by = s.resolved_by;
                            d.resolved_at = if s.resolved { now } else { None };
                        }
                    });
                }
                Err(e) => {
                    // Its resolve alone back: a reply that came in meanwhile stays.
                    v.mr_patch_threads(tab, number, |l| {
                        if let Some(d) = l.iter_mut().find(|d| d.id == d3) {
                            (d.resolved, d.resolved_by, d.resolved_at) = before;
                        }
                    });
                    crate::ui::toast::show_error(format!("{failure}: {e}"), cx);
                }
            },
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn mr_delete_note(
        &mut self,
        tab: u32,
        number: u64,
        discussion: String,
        id: String,
        origin: Origin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let weak = cx.weak_entity();
        let mut req = ArmRequest::danger("Click again to delete the comment", "Delete this comment?", "Delete");
        req.body = "It's deleted on the forge, for everyone.".into();
        arm::request(
            req,
            origin,
            move |answer, _, cx| {
                if !answer.ok {
                    return;
                }
                weak.update(cx, |v, cx| {
                    let note = NoteRef { discussion: discussion.clone(), note: id.clone() };
                    let (d, n) = (discussion.clone(), id.clone());
                    v.forge_ask::<serde_json::Value>(
                        Request::ForgeDeleteNote { repo: core_repo(tab), number, note },
                        cx,
                        move |v, answer, cx| match answer {
                            Ok(_) => {
                                v.forge_written(tab, cx);
                                v.mr_patch_threads(tab, number, |l| without_note(l, &d, &n));
                            }
                            Err(e) => crate::ui::toast::show_error(format!("Couldn't delete the comment: {e}"), cx),
                        },
                    );
                })
                .ok();
            },
            window,
            cx,
        );
    }

    pub(super) fn mr_save_note(
        &mut self,
        tab: u32,
        number: u64,
        discussion: String,
        id: String,
        cx: &mut Context<Self>,
    ) {
        let Some(ui) = self.mr_ui(tab, number) else { return };
        let Some(field) = ui.note_edit.get(&id).cloned() else { return };
        let busy = ui.note_busy.as_ref() == Some(&id);
        let body = field.read(cx).text(cx);
        // Save's own guards, for Ctrl+Enter too: something to save, changed, and not already going.
        let was = self.mr_note_mut(tab, number, &discussion, &id, |n| n.body.clone());
        if busy || body.trim().is_empty() || was.as_ref() == Some(&body) {
            return;
        }
        if let Some(ui) = self.mr_ui(tab, number) {
            ui.note_busy = Some(id.clone());
        }
        let note = NoteRef { discussion: discussion.clone(), note: id.clone() };
        self.forge_ask::<ForgeNote>(
            Request::ForgeEditNote { repo: core_repo(tab), number, note, body },
            cx,
            move |v, answer, cx| {
                if let Some(ui) = v.mr_ui(tab, number) {
                    ui.note_busy = None;
                }
                match answer {
                    Ok(n) => {
                        v.forge_written(tab, cx);
                        v.mr_note_mut(tab, number, &discussion, &id, |x| {
                            x.body = n.body;
                            x.body_html = n.body_html;
                        });
                        if let Some(ui) = v.mr_ui(tab, number) {
                            ui.note_edit.remove(&id);
                        }
                    }
                    Err(e) => crate::ui::toast::show_error(format!("Couldn't save the comment: {e}"), cx),
                }
            },
        );
    }

    /// Quote reply: into the reply box its answer goes to (the thread's; GitHub's and Forgejo's conversation: the new comment's).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn mr_quote(
        &mut self,
        tab: u32,
        kind: ForgeKind,
        number: u64,
        d: &ForgeDiscussion,
        body: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = if kind != ForgeKind::GitLab && !d.id.starts_with("thread-") { None } else { Some(d.id.clone()) };
        let key = target.clone().map_or(FieldKey::Comment, FieldKey::Reply);
        let Some(field) = self.mr_field(tab, number, key, cx) else { return };
        if let (Some(id), Some(ui)) = (&target, self.mr_ui(tab, number)) {
            ui.reply_open.insert(id.clone());
        }
        let text = quoted(&field.read(cx).text(cx), body);
        field.update(cx, |f, cx| {
            f.set_text(&text, cx);
            f.focus(window, cx);
        });
        cx.notify();
    }

    /// Ctrl+Enter from a comment's box; with Shift, a reply also resolves (or unresolves) a resolvable thread.
    pub(crate) fn mr_field_submit(
        &mut self,
        tab: u32,
        number: u64,
        key: &FieldKey,
        shift: bool,
        cx: &mut Context<Self>,
    ) {
        match key {
            FieldKey::Comment => self.mr_send_reply(tab, number, None, false, cx),
            FieldKey::Reply(d) => {
                let resolvable = self
                    .tabs
                    .iter()
                    .find(|t| t.id == tab)
                    .and_then(|t| t.forge.discussions.get(&number))
                    .and_then(|l| l.iter().find(|x| &x.id == d))
                    .is_some_and(|x| x.resolvable);
                self.mr_send_reply(tab, number, Some(d.clone()), shift && resolvable, cx)
            }
            FieldKey::NoteEdit(n) => {
                let d = self
                    .tabs
                    .iter()
                    .find(|t| t.id == tab)
                    .and_then(|t| t.forge.discussions.get(&number))
                    .and_then(|l| l.iter().find(|d| d.notes.iter().any(|x| &x.id == n)).map(|d| d.id.clone()));
                if let Some(d) = d {
                    self.mr_save_note(tab, number, d, n.clone(), cx);
                }
            }
        }
    }

    /// A comment or a reply in a discussion. `toggle`: the reply, then the thread's resolve (no forge does both in one request).
    pub(super) fn mr_send_reply(
        &mut self,
        tab: u32,
        number: u64,
        discussion: Option<String>,
        toggle: bool,
        cx: &mut Context<Self>,
    ) {
        let key = discussion.clone().map_or(FieldKey::Comment, FieldKey::Reply);
        let Some(field) = self.mr_field(tab, number, key, cx) else { return };
        let text = field.read(cx).text(cx);
        let kind = self.tabs.iter().find(|t| t.id == tab).and_then(|t| t.forge.kind).unwrap_or(ForgeKind::GitLab);
        let was_resolved = discussion.as_ref().and_then(|id| {
            self.tabs
                .iter()
                .find(|t| t.id == tab)?
                .forge
                .discussions
                .get(&number)?
                .iter()
                .find(|d| &d.id == id)
                .map(|d| d.resolved)
        });
        let Some(ui) = self.mr_ui(tab, number) else { return };
        let busy_key = discussion.clone().unwrap_or_default();
        if text.trim().is_empty() || ui.reply_busy.contains_key(&busy_key) {
            return;
        }
        ui.reply_busy.insert(busy_key.clone(), toggle);
        cx.notify();
        let r = mr_ref(kind, number);
        let failure =
            if discussion.is_some() { format!("Couldn't reply on {r}") } else { format!("Couldn't comment on {r}") };
        let d2 = discussion.clone();
        self.forge_ask::<ForgeNote>(
            Request::ForgeReply { repo: core_repo(tab), number, discussion, body: text.clone() },
            cx,
            move |v, answer, cx| {
                if let Some(ui) = v.mr_ui(tab, number) {
                    ui.reply_busy.remove(&busy_key);
                }
                match answer {
                    Err(e) => crate::ui::toast::show_error(format!("{failure}: {e}"), cx),
                    Ok(n) => {
                        v.forge_written(tab, cx);
                        if field.read(cx).text(cx) == text {
                            field.update(cx, |f, cx| f.set_text("", cx));
                        }
                        if let Some(t) = v.tabs.iter_mut().find(|t| t.id == tab) {
                            append_note(
                                std::rc::Rc::make_mut(&mut t.forge.discussions).entry(number).or_default(),
                                d2.as_deref(),
                                n,
                            );
                        }
                        if let (Some(id), Some(ui)) = (&d2, v.mr_ui(tab, number)) {
                            ui.reply_open.remove(id);
                        }
                        if let (true, Some(id), Some(was)) = (toggle, d2, was_resolved) {
                            let flip = if was { "unresolve" } else { "resolve" };
                            v.mr_resolve(
                                tab,
                                number,
                                id,
                                !was,
                                Some(format!("Replied, but couldn't {flip} the thread")),
                                cx,
                            );
                        }
                    }
                }
            },
        );
    }

    /// A diff-line note's `file:line`: that file in the local compare of merge-base(the target's remote tip, the head) → the head, as the MR's diff is, at its line or lines.
    pub(crate) fn mr_open_note_file(
        &mut self,
        tab: u32,
        kind: ForgeKind,
        mr: &ForgeMr,
        pos: &DiffPosition,
        cx: &mut Context<Self>,
    ) {
        let noun = crate::forge::text::mr_name(kind).to_lowercase();
        let not_loaded = format!("The {noun}'s commits aren't in the loaded history: fetch, or check it out first");
        let Some(t) = self.tabs.iter().find(|t| t.id == tab) else { return };
        let (Some(remote), Some(head)) = (t.forge.remote.clone(), mr.head_sha.clone()) else {
            return crate::ui::toast::show(not_loaded, cx);
        };
        let Some(tip_sha) = crate::forge::mrview::header::remote_tip(t, &remote, &mr.target_branch) else {
            return crate::ui::toast::show(not_loaded, cx);
        };
        let (path, line) = (pos.path.clone(), note_line(pos));
        let repo = core_repo(tab);
        self.forge_ask::<Option<String>>(
            Request::MergeBase { repo, a: tip_sha, b: head.clone() },
            cx,
            move |v, base, cx| {
                let Some(base) = base.ok().flatten().filter(|b| {
                    v.tabs
                        .iter()
                        .find(|t| t.id == tab)
                        .and_then(|t| t.graph.as_ref())
                        .is_some_and(|g| g.by_sha.contains_key(b) && g.by_sha.contains_key(&head))
                }) else {
                    return crate::ui::toast::show(not_loaded, cx);
                };
                v.compare_commits(base, head, cx);
                v.open_compare_file_at(tab, &path, line, cx);
            },
        );
    }
}
