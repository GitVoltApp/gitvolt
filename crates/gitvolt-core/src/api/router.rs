//! Every request to its handler, with the type it replies: `Api::call`'s one match.

use super::reads::{GraphRead, RangeCommits, merge_base, range_commits};
use super::reply::{Bytes, reply};
use super::{Api, Reply, Request, blocking};
use crate::avatar::AvatarPayload;
use crate::details::RepoPeek;
use crate::error::GbError;
use crate::find::{HistoryHit, LocateResult};
use crate::fonts::FontFamily;
use crate::forge::accounts::ForgeAccountView;
use crate::forge::create::CreateContext;
use crate::forge::hub::RepoProjects;
use crate::forge::image::ForgeImage;
use crate::forge::mrs::{BranchMrs, CachedMrs, MrList};
use crate::forge::stack::{StackSync, StackView};
use crate::forge::types::{
    CreateOutcome, ForgeDiscussion, ForgeLabel, ForgeMr, ForgeMrDetail, ForgeNote, ForgeProject, ForgeProjectSettings,
    ForgeReaction, ForgeUser, ForkPage, Fresh, PartFailure, PeopleLimits, ReviewDiff, ReviewDraft, ReviewDrafts,
    ReviewOutcome, SubmitOutcome, ThreadState,
};
use crate::history::{BlamePayload, FileHistoryPage};
use crate::hunks::HunksPayload;
use crate::identity::GitIdentityInfo;
use crate::journal::JournalState;
use crate::journal::history::HistoryRow;
use crate::journal::undo::UndoOutcome;
use crate::lfs::LfsStatusPayload;
use crate::log::{CommandLogEntry, RequestLogEntry};
use crate::netops::FetchOutcome;
use crate::openers::OpenerPayload;
use crate::payload::{
    CommitDetailsPayload, CommitMessage, DiffContentsPayload, FileListPayload, HexDumpPayload, RemotePayload,
    RepoSummary, SignaturePayload,
};
use crate::remotes::HostKind;
use crate::scan::ScannedRepo;
use crate::settings::{ProfileMeta, StatePayload};
use crate::shelldata::{AppInfoPayload, LastPushPayload, RepoInfoPayload, SidebarPayload};
use crate::submodules::SubmoduleInfo;
use crate::tree::PathKind;
use crate::updates::{InstallOutcome, UpdateState};
use crate::write::branch_delete::DeleteOutcome;
use crate::write::checkout::CheckoutOutcome;
use crate::write::commit::{CommitIdentity, CommitOutcome};
use crate::write::conflict::{ConflictFilePayload, SubmoduleBehind};
use crate::write::files::SaveOutcome;
use crate::write::gitflow::GitflowFinishOutcome;
use crate::write::integrate::{IntegrateOutcome, IntegratePreviewPayload};
use crate::write::irebase::plan::RebasePlanPayload;
use crate::write::irebase::predict::Prediction;
use crate::write::lfs::LfsTransferOutcome;
use crate::write::pick::PickOutcome;
use crate::write::sequence::SequenceOutcome;
use crate::write::stage_patch::SelectionLines;
use crate::write::stash::{StashApplyOutcome, StashPushOutcome};
use crate::write::submodules::SubmoduleOutcome;
use crate::write::sync::{PullOutcome, PushOutcome};
use crate::write::tags::TagPushOutcome;
use crate::write::types::{QueueStatePayload, StagingUndoState, WriteResult};
use crate::write::worktree::{WorktreeAdded, WorktreeRemoveOutcome};
use gitvolt_graph::{PresetPreview, RevealPayload};
use std::path::Path;
use std::sync::Arc;
use ts_rs::TS;

/// The router: one row per `Request` variant, `Variant { fields } -> ReplyType => handler`, where
/// the handler is an expression of type `Result<ReplyType, GbError>`. The rows make two things, so
/// a reply type is declared once, next to its handler:
/// - `Api::call_inner`, one exhaustive match: a variant without a row doesn't compile, and
///   `reply::<ReplyType>` refuses a handler whose value is another type;
/// - `RequestReplies`, each method's reply type for the UI (`ui/src/api/gen/RequestReplies.ts`:
///   its fields are the methods, camelCased as serde names them).
///
/// `self` comes in as `$api`, so the rows' handlers and the method they expand into share it.
macro_rules! routes {
    ($api:ident, $req:ident; $( $(#[cfg($cfg:meta)])* $variant:ident $({ $($field:ident),* $(,)? })? -> $reply:ty => $handler:expr, )*) => {
        impl Api {
            pub(super) async fn call_inner(&$api, $req: Request) -> Result<Reply, GbError> {
                match $req {
                    $( $(#[cfg($cfg)])* Request::$variant $({ $($field),* })? => reply::<$reply>($handler), )*
                }
            }
        }

        /// What each request replies, by method (`routes!`).
        #[derive(TS)]
        #[ts(export, rename_all = "camelCase")]
        #[allow(non_snake_case, dead_code)]
        pub struct RequestReplies {
            $( $(#[cfg($cfg)])* $variant: $reply, )*
        }
    };
}

routes! { self, req;
    BlobBytes { repo, path, side } -> Bytes => self.blob_bytes(repo, path, side).await,
    LogFrontend { level, message, stack } -> () => {
        crate::logging::log_frontend(level, &message, stack.as_deref());
        Ok(())
    },
    SetDebugLogging { debug } -> () => self.set_debug_logging(debug),
    LogsDir -> Option<String> => Ok(self.log.as_ref().map(|h| h.dir().display().to_string())),
    Diagnostics { ui } -> String => self.diagnostics(ui).await,
    OpenLogsFolder -> () => self.open_logs_folder().await,
    OpenRepo { path } -> RepoSummary => self.open_repo(&path).await,
    Graph { repo, limit, pin, rescan, active, view, since } -> GraphRead => self.graph(repo, limit, pin, rescan, active, view, since, true).await,
    // --- branch presets ---
    GraphReveal { repo, limit, pin, active, view, key, below } -> Option<RevealPayload> => self.graph_reveal(repo, limit, pin, active, view, key, below).await,
    BranchPresetPreview { repo, limit, pin, view } -> PresetPreview => self.branch_preset_preview(repo, limit, pin, view).await,
    GraphHiddenOwner { repo, limit, pin, active, view, sha } -> Option<String> => self.graph_hidden_owner(repo, limit, pin, active, view, sha).await,
    // --- end branch presets ---
    FindText { repo, query } -> Vec<String> => self.find_text(repo, &query),
    FindPaths { repo, query } -> Vec<String> => self.find_paths(repo, &query).await,
    LocateCommit { repo, sha } -> LocateResult => self.locate_commit(repo, &sha).await,
    SearchHistory { repo, query } -> Vec<HistoryHit> => self.search_history(repo, &query).await,
    CommandLog -> Vec<CommandLogEntry> => Ok(self.cli.log().entries()),
    RequestLog -> Vec<RequestLogEntry> => Ok(self.requests.entries()),
    LaunchRepo -> Option<String> => Ok(self.launch_repo.clone()),
    TakeOpenRequests -> Vec<String> => Ok(self.take_open_requests()),
    CommitMessage { repo, id } -> CommitMessage => self.commit_message(repo, id).await,
    CommitDetails { repo, id } -> CommitDetailsPayload => self.commit_details(repo, id).await,
    Remotes { repo } -> Vec<RemotePayload> => self.remotes(repo),
    FileList { repo, spec } -> Arc<FileListPayload> => self.file_list(repo, spec).await,
    DiffContents { repo, path, old, new, force, old_path } -> DiffContentsPayload => self.diff_contents(repo, path, old, new, force, old_path).await,
    HexDump { repo, path, old, new } -> HexDumpPayload => self.hex_dump(repo, path, old, new).await,
    TreeFiles { repo, id } -> Vec<String> => self.tree_files(repo, id).await,
    WorktreeFiles { repo, worktree } -> Vec<String> => self.worktree_files(repo, worktree).await,
    WorktreePathKind { repo, worktree, path } -> Option<PathKind> => self.worktree_path_kind(repo, worktree, path).await,
    PeekRepo { path } -> RepoPeek => blocking(move || crate::details::peek_repo(Path::new(&path))).await,
    Signature { repo, id } -> SignaturePayload => self.signature(repo, id).await,
    Avatar { email, repo, name } -> Option<AvatarPayload> => self.avatar(email, repo, name).await,
    ForgeAvatarImage { url } -> Option<AvatarPayload> => self.forge_avatar_image(url).await,
    ForgeImage { repo, url, user_allowed } -> ForgeImage => self.forge_image(repo, url, user_allowed).await,
    ForgeVideo { repo, url, user_allowed } -> ForgeImage => self.forge_video(repo, url, user_allowed).await,
    ForgeOpenVideo { repo, url, user_allowed } -> () => self.forge_open_video(repo, url, user_allowed).await,
    FontFamilies { refresh } -> Arc<Vec<FontFamily>> => self.font_families(refresh).await,
    ListOpeners -> Vec<OpenerPayload> => self.list_openers(None).await,
    ListOpenersFor { repo } -> Vec<OpenerPayload> => {
        let workdir = self.handle(repo)?.workdir.display().to_string();
        self.list_openers(Some(workdir)).await
    },
    ValidateEditorTemplate { template } -> () => self.validate_editor_template(template).await,
    OpenIn { repo, worktree, path, line, opener, source, fallback, activation } -> () => self.open_in(repo, worktree, path, line, opener, source, fallback, activation).await,
    OpenFolder { repo, worktree, path, opener, activation } -> () => self.open_folder(repo, worktree, path, opener, activation).await,
    OpenUrl { url } -> () => self.open_url(url).await,
    LoadState -> StatePayload => self.load_state().await,
    SaveSettings { settings } -> () => self.save_settings(settings),
    SaveProfile { profile } -> () => self.save_profile(profile).await,
    CreateProfile { name, color } -> ProfileMeta => self.store.create_profile(&name, &color),
    SwitchProfile { id } -> StatePayload => self.switch_profile(id).await,
    DeleteProfile { id } -> Vec<ProfileMeta> => self.delete_profile(id).await,
    AuthAnswer { prompt, answer } -> () => self.auth_answer(prompt, answer),
    AuthUseSsh { prompt } -> () => self.auth_use_ssh(prompt),
    CancelOp { op } -> () => {
        self.ops.cancel(op);
        Ok(())
    },
    Fetch { repo, background, remote, mr_head } -> FetchOutcome => self.fetch_remote(repo, background, remote, mr_head).await,
    DropCompareRefs { repo } -> () => self.drop_compare_refs(repo).await,
    AddRemote { repo, worktree, name, url } -> WriteResult<()> => self.add_remote(repo, worktree, name, url).await,
    RemoveRemote { repo, worktree, name } -> WriteResult<()> => self.remove_remote(repo, worktree, name).await,
    SwitchRemoteToSsh { repo, worktree, remote, url } -> WriteResult<()> => self.switch_remote_to_ssh(repo, worktree, remote, url).await,
    SwitchRemoteBack { repo, worktree, remote } -> WriteResult<()> => self.switch_remote_back(repo, worktree, remote).await,
    Submodules { repo, worktree } -> Vec<SubmoduleInfo> => self.submodules(repo, &worktree).await,
    SubmoduleUpdate { repo, worktree, path, confirm } -> WriteResult<SubmoduleOutcome> => crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::submodules::UpdateSubmodules { path, confirm: confirm.unwrap_or(false) }).await,
    SubmoduleSync { repo, worktree } -> WriteResult<SubmoduleOutcome> => crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::submodules::SyncSubmodules).await,
    SubmoduleAdd { repo, worktree, url, path, branch } -> WriteResult<SubmoduleOutcome> => crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::submodules::AddSubmodule { url, path, branch }).await,
    SubmoduleRemove { repo, worktree, path } -> WriteResult<SubmoduleOutcome> => crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::submodules::RemoveSubmodule { path }).await,
    ForgeAccounts -> Vec<ForgeAccountView> => Ok(self.forge.as_ref().map(|f| f.accounts(&self.store)).unwrap_or_default()),
    AddForgeAccount { host, kind, token, account } -> ForgeAccountView => self.forge_hub()?.add_account(&self.store, &host, kind, token, account).await,
    RemoveForgeAccount { host, account } -> () => {
        self.forge_hub()?.remove_account(&self.store, &host, account).await?;
        Ok(())
    },
    DetectForge { host } -> HostKind => self.detect_forge(host).await,
    ForgeTokenPage { host, kind, classic } -> String => self.forge_token_page(host, kind, classic),
    ForgeRepoProjects { repo, refresh } -> RepoProjects => self.forge_repo_projects(repo, refresh).await,
    ForgeProjectSettings { repo, remote } -> ForgeProjectSettings => self.forge_project_settings(repo, remote).await,
    ForgeForks { repo, remote, page, per_page } -> ForkPage => self.forge_forks(repo, remote, page, per_page).await,
    ForgeMrList { repo, filter } -> MrList => self.forge_mr_list(repo, filter).await,
    ForgeBranchMrs { repo, refs } -> BranchMrs => self.forge_branch_mrs(repo, refs).await,
    ForgeCachedMrs { repo, refs, filter } -> Option<CachedMrs> => self.forge_cached_mrs(repo, refs, filter).await,
    ForgeMrDetail { repo, number } -> Fresh<ForgeMrDetail> => self.forge_mr_detail(repo, number).await,
    ForgeMrCard { repo, number } -> Fresh<ForgeMrDetail> => self.forge_mr_card(repo, number).await,
    ForgeRefresh { repo } -> () => self.forge_refresh(repo).await,
    ForgeMrDiscussions { repo, number } -> Fresh<Vec<ForgeDiscussion>> => self.forge_mr_discussions(repo, number).await,
    ForgeProjectByPath { repo, path } -> ForgeProject => self.forge_project_by_path(repo, path).await,
    ForgeReply { repo, number, discussion, body } -> ForgeNote => self.forge_reply(repo, number, discussion, body).await,
    ForgeApprove { repo, number } -> () => self.forge_approve(repo, number).await,
    ForgeRequestChanges { repo, number, body } -> () => self.forge_request_changes(repo, number, body).await,
    ForgeReview { repo, number, review } -> ReviewOutcome => self.forge_review(repo, number, review).await,
    ForgePeopleLimits { repo, remote } -> PeopleLimits => self.forge_people_limits(repo, remote).await,
    ForgeSetSubscribed { repo, number, on } -> bool => self.forge_set_subscribed(repo, number, on).await,
    // --- comment actions ---
    ForgeReact { repo, number, note, name, on } -> Vec<ForgeReaction> => self.forge_react(repo, number, note, name, on).await,
    ForgeEditNote { repo, number, note, body } -> ForgeNote => self.forge_edit_note(repo, number, note, body).await,
    ForgeDeleteNote { repo, number, note } -> () => self.forge_delete_note(repo, number, note).await,
    ForgeResolve { repo, number, discussion, resolved } -> ThreadState => self.forge_resolve(repo, number, discussion, resolved).await,
    // --- end comment actions ---
    // --- review comments ---
    ForgeReviewDiff { repo, number, refs } -> ReviewDiff => self.forge_review_diff(repo, number, refs).await,
    ForgeReviewDrafts { repo, number } -> ReviewDrafts => self.forge_review_drafts(repo, number).await,
    ForgeAddDraft { repo, number, comment } -> ReviewDraft => self.forge_add_draft(repo, number, comment).await,
    ForgeEditDraft { repo, number, id, body } -> ReviewDraft => self.forge_edit_draft(repo, number, id, body).await,
    ForgeDeleteDraft { repo, number, id } -> () => self.forge_delete_draft(repo, number, id).await,
    ForgeSubmitReview { repo, number, review } -> SubmitOutcome => self.forge_submit_review(repo, number, review).await,
    ForgeDiscardReview { repo, number } -> u32 => self.forge_discard_review(repo, number).await,
    ForgeCommentNow { repo, number, comment } -> ForgeDiscussion => self.forge_comment_now(repo, number, comment).await,
    // --- end review comments ---
    ForgeMerge { repo, number, options } -> ForgeMr => self.forge_merge(repo, number, options).await,
    ForgeEditMr { repo, number, edit } -> ForgeMr => self.forge_edit_mr(repo, number, edit).await,
    ForgeSetDraft { repo, number, draft } -> ForgeMr => self.forge_set_draft(repo, number, draft).await,
    // --- auto-merge ---
    ForgeSetAutoMerge { repo, number, options } -> ForgeMr => self.forge_set_auto_merge(repo, number, options).await,
    ForgeCancelAutoMerge { repo, number } -> ForgeMr => self.forge_cancel_auto_merge(repo, number).await,
    // --- end auto-merge ---
    ForgeUpdateBranch { repo, number, how, expected_sha } -> ForgeMr => self.forge_update_branch(repo, number, how, expected_sha).await,
    MergeBase { repo, a, b } -> Option<String> => merge_base(&self.handle(repo)?.repo.to_thread_local(), &a, &b),
    RangeCommits { repo, base, tip, limit } -> Option<RangeCommits> => range_commits(&self.handle(repo)?.repo.to_thread_local(), &base, &tip, limit),
    ForgeCreateContext { repo, remote, source_remote, branch, target } -> CreateContext => self.forge_create_context(repo, remote, source_remote, branch, target).await,
    ForgeSearchUsers { repo, remote, query } -> Vec<ForgeUser> => self.forge_search_users(repo, remote, query).await,
    ForgeLabels { repo, remote, query } -> Vec<ForgeLabel> => self.forge_labels(repo, remote, query).await,
    ForgeCreateMr { repo, remote, req } -> CreateOutcome => self.forge_create_mr(repo, remote, req).await,
    ForgeCompleteCreate { repo, remote, number, req, parts } -> Vec<PartFailure> => self.forge_complete_create(repo, remote, number, req, parts).await,
    ForgeStack { repo, branches, base, base_ref } -> StackView => self.forge_stack(repo, branches, base, base_ref).await,
    ForgeSyncStack { repo, branches, base } -> StackSync => self.forge_sync_stack(repo, branches, base).await,
    ForgeRetarget { repo, number, target } -> ForgeMr => self.forge_retarget(repo, number, target).await,
    Clone { url, dest } -> RepoSummary => self.clone_repo(url, dest).await,
    RepoInfo { repo } -> RepoInfoPayload => self.repo_info(repo).await,
    Sidebar { repo } -> SidebarPayload => self.sidebar(repo).await,
    LastPush { repo, remote_ref } -> Option<LastPushPayload> => self.last_push(repo, remote_ref).await,
    AppInfo -> AppInfoPayload => Ok(crate::shelldata::app_info_payload(self.git_version().await?, &self.app_version, self.install_kind, self.home.as_deref())),
    UpdateStatus -> UpdateState => Ok(self.updates.as_ref().map_or(crate::updates::UpdateState::Idle, |u| u.state())),
    UpdateCheck -> UpdateState => self.update_check().await,
    UpdateDownload -> UpdateState => self.updates()?.start_download(),
    UpdateCancel -> UpdateState => Ok(self.updates.as_ref().map_or(crate::updates::UpdateState::Idle, |u| u.cancel_download())),
    UpdateInstall -> InstallOutcome => self.updates()?.install().await,
    UpdateRestart -> () => self.updates()?.restart(),
    // The update machinery's runner starts the new process and quits this one.
    RelaunchApp -> () => self.relaunch_app(),
    PickFolder { start } -> Option<String> => self.pick_folder(start).await,
    SaveExport { suggested_name, contents } -> Option<String> => self.save_export(suggested_name, contents).await,
    GitIdentity { repo, worktree } -> GitIdentityInfo => self.git_identity(repo, worktree).await,
    NetworkStatus { repo, worktree } -> crate::network::NetworkStatus => self.network_status(repo, worktree).await,
    SetProxyPassword { password } -> Option<crate::forge::TokenStorage> => self.set_proxy_password(password).await,
    ScanRepos { root, refresh } -> Vec<ScannedRepo> => self.scan_root(root, refresh).await,
    ScanFolders { roots, refresh } -> Vec<ScannedRepo> => self.scan_folders(roots, refresh).await,
    SuggestReposFolder -> Option<String> => Ok(crate::scan::suggest_repos_folder(self.home.as_deref())),
    WatchRepo { repo } -> () => {
        self.watch_repo(repo).await?;
        Ok(())
    },
    UnwatchRepo { repo } -> () => {
        self.unwatch_repo(repo);
        Ok(())
    },
    UnwatchAll -> () => {
        self.unwatch_all();
        Ok(())
    },
    RecheckRepo { repo } -> () => {
        self.recheck_repo(repo).await;
        Ok(())
    },
    HoldRepo { holder, repo } -> () => {
        self.hold_repo(holder, repo);
        Ok(())
    },
    ReleaseRepo { holder } -> () => {
        self.release_repo(&holder);
        Ok(())
    },
    ReleaseAll -> () => {
        self.release_all();
        Ok(())
    },
    QueueState { repo } -> QueueStatePayload => Ok(self.repo_writes(&*self.handle(repo)?).queue.state()),
    QueueRemove { repo, id } -> bool => Ok(self.repo_writes(&*self.handle(repo)?).queue.remove(id)),
    QueueResume { repo } -> () => {
        self.repo_writes(&*self.handle(repo)?).queue.resume();
        Ok(())
    },
    QueueClear { repo } -> () => {
        self.repo_writes(&*self.handle(repo)?).queue.clear();
        Ok(())
    },
    // --- Undo / redo ---
    Undo { repo, worktree, entry, confirm, confirm_autostash, without_index, confirm_discard } -> WriteResult<UndoOutcome> => crate::journal::undo::undo_or_redo(self, repo, &worktree, crate::journal::undo::Direction::Undo, entry, confirm.unwrap_or_default(), confirm_autostash.unwrap_or(false), without_index.unwrap_or(false), confirm_discard.unwrap_or(false)).await,
    Redo { repo, worktree, entry, confirm_autostash, without_index } -> WriteResult<UndoOutcome> => crate::journal::undo::undo_or_redo(self, repo, &worktree, crate::journal::undo::Direction::Redo, entry, Default::default(), confirm_autostash.unwrap_or(false), without_index.unwrap_or(false), false).await,
    UndoEntry { repo, worktree, entry, confirm_autostash } -> WriteResult<UndoOutcome> => crate::journal::undo::undo_out_of_order(self, repo, &worktree, entry, confirm_autostash.unwrap_or(false)).await,
    JournalHistory { repo, worktree } -> Vec<HistoryRow> => {
        let h = self.handle(repo)?;
        let root = self.worktree_dir(&h, &worktree).await?;
        self.journal_history(&root)
    },
    JournalState { repo, worktree } -> JournalState => {
        let h = self.handle(repo)?;
        let root = self.worktree_dir(&h, &worktree).await?;
        self.journal_state(&root)
    },
    // --- Autostash banners ---
    ApplyKeptStash { repo, worktree, entry, without_index, confirm_autostash } -> WriteResult<()> => crate::journal::autostash::apply_kept(self, repo, &worktree, entry, without_index.unwrap_or(false), confirm_autostash.unwrap_or(false)).await,
    DismissBanner { repo, worktree, entry, drop_stash } -> JournalState => crate::journal::autostash::dismiss(self, repo, &worktree, entry, drop_stash.unwrap_or(false)).await,
    // --- The pause ---
    SettlePaused { repo, worktree } -> WriteResult<()> => crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::SettleIntent).await,
    CreateBranch { repo, worktree, name, start, start_ref, checkout, expect, confirm_autostash } -> WriteResult<()> => self.create_branch(repo, worktree, name, start, start_ref, checkout, expect, confirm_autostash).await,
    RenameBranch { repo, worktree, from, to, expect } -> WriteResult<()> => crate::write::run_write(self, repo, &worktree, expect, crate::write::branch::RenameBranch { from, to }).await,
    SetUpstream { repo, worktree, branch, upstream } -> WriteResult<()> => crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::branch::SetUpstream { branch, upstream }).await,
    // --- conflicted files ---
    ConflictFile { repo, worktree, path } -> Option<ConflictFilePayload> => crate::write::conflict::conflict_file(self, repo, &worktree, path).await,
    FileHistory { repo, worktree, path, rev, skip, limit } -> FileHistoryPage => crate::history::file_history(self, repo, &worktree, path, rev, skip, limit).await,
    FileHistoryClose { repo, worktree, path, rev } -> () => {
        self.history_walks.close(repo, worktree, path, rev);
        Ok(())
    },
    Blame { repo, worktree, rev, path } -> BlamePayload => crate::history::blame(self, repo, &worktree, rev, path).await,
    RestoreFile { repo, worktree, sha, path, confirm } -> WriteResult<()> => crate::write::restore::restore_file(self, repo, &worktree, sha, path, confirm.unwrap_or(false)).await,
    LfsStatus { repo, recheck } -> LfsStatusPayload => self.lfs_status(repo, recheck).await,
    LfsTracked { repo, worktree, paths } -> Vec<String> => self.lfs_tracked(repo, worktree, paths).await,
    LfsFetch { repo, worktree } -> WriteResult<LfsTransferOutcome> => crate::write::lfs::lfs_fetch(self, repo, &worktree).await,
    LfsPull { repo, worktree } -> WriteResult<LfsTransferOutcome> => crate::write::lfs::lfs_pull(self, repo, &worktree).await,
    LfsDownload { repo, worktree, path, refs, oids } -> WriteResult<LfsTransferOutcome> => crate::write::lfs::lfs_download(self, repo, &worktree, path, refs, oids).await,
    LfsTrack { repo, worktree, pattern } -> WriteResult<()> => crate::write::lfs::lfs_track(self, repo, &worktree, pattern, false).await,
    LfsUntrack { repo, worktree, pattern } -> WriteResult<()> => crate::write::lfs::lfs_track(self, repo, &worktree, pattern, true).await,
    ResolveFile { repo, worktree, path, resolution, base, confirm_markers, confirm_discard } -> WriteResult<Option<SubmoduleBehind>> => self.resolve_file(repo, worktree, path, resolution, base, confirm_markers, confirm_discard).await,
    MarkResolved { repo, worktree, paths, confirm_markers } -> WriteResult<()> => self.mark_resolved(repo, worktree, paths, confirm_markers).await,
    #[cfg(any(test, feature = "testing"))]
    TestWrite { repo, worktree, expect, intent } -> super::AnyJson => self.test_write(repo, worktree, expect, intent).await,
    WriteWorktreeFile { repo, worktree, path, text, base } -> WriteResult<SaveOutcome> => crate::write::files::write_worktree_file(self, repo, &worktree, path, text, base).await,
    CreateWorktreeFile { repo, worktree, path } -> WriteResult<SaveOutcome> => crate::write::files::create_worktree_file(self, repo, &worktree, path).await,
    ApplySuggestion { repo, worktree, path, text, base, expect } -> WriteResult<SaveOutcome> => crate::write::files::apply_suggestion(self, repo, &worktree, path, text, base, expect).await,
    RemoveIndexLock { repo, path, mtime_ms, ino, dev } -> () => {
        crate::write::index_lock::remove_index_lock(self, repo, &path, mtime_ms, ino, dev).await?;
        Ok(())
    },
    Stage { repo, worktree, paths } -> WriteResult<()> => crate::write::stage::stage_paths(self, repo, &worktree, crate::write::stage::Which::Stage, paths, Vec::new()).await,
    Unstage { repo, worktree, paths, old_paths } -> WriteResult<()> => crate::write::stage::stage_paths(self, repo, &worktree, crate::write::stage::Which::Unstage, paths, old_paths.unwrap_or_default()).await,
    StageAll { repo, worktree } -> WriteResult<()> => crate::write::stage::stage_all(self, repo, &worktree, crate::write::stage::Which::Stage).await,
    UnstageAll { repo, worktree } -> WriteResult<()> => crate::write::stage::stage_all(self, repo, &worktree, crate::write::stage::Which::Unstage).await,
    StagingUndo { repo, worktree } -> WriteResult<()> => crate::journal::staging::staging_undo(self, repo, &worktree, crate::journal::staging::Dir::Undo).await,
    StagingRedo { repo, worktree } -> WriteResult<()> => crate::journal::staging::staging_undo(self, repo, &worktree, crate::journal::staging::Dir::Redo).await,
    StagingState { repo, worktree } -> StagingUndoState => self.staging_state(repo, worktree).await,
    Commit { repo, worktree, summary, description, amend, stage_all, expect } -> WriteResult<CommitOutcome> => crate::write::commit::commit(self, repo, &worktree, summary, description, amend, stage_all, expect).await,
    EditHeadMessage { repo, worktree, message, expect } -> WriteResult<CommitOutcome> => crate::write::commit::edit_head_message(self, repo, &worktree, message, expect).await,
    HeadOnUpstream { repo, worktree } -> Option<String> => self.head_on_upstream(repo, worktree).await,
    // --- worktrees ---
    WorktreeAdd { repo, worktree, path, branch } -> WriteResult<WorktreeAdded> => self.worktree_add(repo, worktree, path, branch).await,
    WorktreeRemove { repo, worktree, path, force } -> WriteResult<WorktreeRemoveOutcome> => self.worktree_remove(repo, worktree, path, force).await,
    SuggestWorktreePath { repo, branch } -> String => self.suggest_worktree_path(repo, branch).await,
    DeleteBranch { repo, worktree, branch, local, remote, force, expect } -> WriteResult<DeleteOutcome> => crate::write::run_write(self, repo, &worktree, expect, crate::write::branch_delete::DeleteBranch::new(branch, local, remote, force)).await,
    // --- integrate ---
    Integrate { repo, worktree, kind, target, update_refs, ff_only, expect, confirm } -> WriteResult<IntegrateOutcome> => crate::write::integrate::integrate(self, repo, &worktree, kind, target, update_refs, ff_only, expect, confirm).await,
    RebaseControl { repo, worktree, action, message } -> WriteResult<IntegrateOutcome> => crate::write::rebase::control(self, repo, &worktree, action, message).await,
    PickControl { repo, worktree, action, message } -> WriteResult<PickOutcome> => crate::write::pick::control(self, repo, &worktree, action, message).await,
    CherryPick { repo, worktree, oids, no_commit, expect, confirm } -> WriteResult<SequenceOutcome> => crate::write::sequence::sequence(self, repo, &worktree, crate::write::sequence::SequenceKind::CherryPick, oids, no_commit, expect, confirm).await,
    Revert { repo, worktree, oids, no_commit, expect, confirm } -> WriteResult<SequenceOutcome> => crate::write::sequence::sequence(self, repo, &worktree, crate::write::sequence::SequenceKind::Revert, oids, no_commit, expect, confirm).await,
    CommitIdentity { repo, worktree } -> Option<CommitIdentity> => self.commit_identity(repo, worktree).await,
    // --- integrate ---
    IntegratePreview { repo, worktree, kind, target } -> IntegratePreviewPayload => crate::write::integrate::preview(self, repo, &worktree, kind, target).await,
    RebasePlan { repo, worktree, branch, base } -> RebasePlanPayload => crate::write::irebase::plan::rebase_plan(self, repo, &worktree, &branch, &base).await,
    PredictRebase { repo, worktree, base, rows } -> Prediction => crate::write::irebase::predict::predict(self, repo, &worktree, &base, rows).await,
    InteractiveRebase { repo, worktree, branch, base, expect, rows, chips, update_refs, confirm } -> WriteResult<IntegrateOutcome> => crate::write::irebase::run::interactive_rebase(self, repo, &worktree, branch, base, expect, rows, chips, update_refs, confirm).await,
    RewordCommit { repo, worktree, oid, message, update_refs, expect, confirm } -> WriteResult<IntegrateOutcome> => crate::write::irebase::reword::reword_commit(self, repo, &worktree, oid, message, update_refs, expect, confirm).await,
    FastForward { repo, worktree, branch, to, expect } -> WriteResult<IntegrateOutcome> => crate::write::run_write(self, repo, &worktree, expect, crate::write::integrate::FastForwardIntent { branch, to }).await,
    MergeAbort { repo, worktree } -> WriteResult<IntegrateOutcome> => crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::integrate::MergeAbortIntent).await,
    WipHunks { repo, worktree, path, staged } -> HunksPayload => self.wip_hunks(repo, worktree, path, staged).await,
    StagePatch { repo, worktree, path, staged, selection, base } -> WriteResult<()> => crate::write::stage_patch::stage_patch(self, repo, &worktree, path, staged, selection, base).await,
    SelectionLines { repo, worktree, path, staged, selection } -> SelectionLines => self.selection_lines(repo, worktree, path, staged, selection).await,
    Discard { repo, worktree, scope } -> WriteResult<()> => crate::write::discard::discard(self, repo, &worktree, scope).await,
    Push { repo, worktree, branch, target, set_upstream, lease, expect } -> WriteResult<PushOutcome> => crate::write::sync::push(self, repo, &worktree, branch, target, set_upstream.unwrap_or(false), lease, expect).await,
    Pull { repo, worktree, branch, mode, expect, confirm } -> WriteResult<PullOutcome> => crate::write::sync::pull(self, repo, &worktree, branch, mode, expect, confirm).await,
    // --- checkout ---
    Checkout { repo, worktree, target, on_diverged, expect, confirm_autostash } -> WriteResult<CheckoutOutcome> => self.checkout(repo, worktree, target, on_diverged, expect, confirm_autostash).await,
    StashPush { repo, worktree, message, paths, part, into } -> WriteResult<StashPushOutcome> => crate::write::stash::stash_push(self, repo, &worktree, message, paths, part, into).await,
    StashApply { repo, worktree, oid, pop, without_index } -> WriteResult<StashApplyOutcome> => crate::write::stash::stash_apply(self, repo, &worktree, oid, pop, without_index.unwrap_or(false)).await,
    StashDrop { repo, worktree, oid } -> WriteResult<()> => crate::write::stash::stash_drop(self, repo, &worktree, oid).await,
    // --- reset ---
    Reset { repo, worktree, to, mode, expect, discard } -> WriteResult<()> => self.reset_to(repo, worktree, to, mode, expect, discard).await,
    CreateTag { repo, worktree, name, target, message } -> WriteResult<()> => crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::tags::CreateTag { name, target, message }).await,
    GitflowInit { repo, worktree, config } -> WriteResult<()> => crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::gitflow::GitflowInit { config }).await,
    GitflowFinish { repo, worktree, branch, tag, tag_message, keep, expect } -> WriteResult<GitflowFinishOutcome> => self.gitflow_finish(repo, worktree, branch, tag, tag_message, keep, expect).await,
    GitflowFinishedTag { repo, branch } -> Option<String> => self.gitflow_finished_tag(repo, branch),
    DeleteTag { repo, worktree, name, local, remote } -> WriteResult<()> => crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::tags::DeleteTag { name, local, remote }).await,
    PushTags { repo, worktree, remote, tag } -> WriteResult<TagPushOutcome> => crate::write::run_write(self, repo, &worktree, Default::default(), crate::write::tags::PushTags { remote, tag }).await,
}
