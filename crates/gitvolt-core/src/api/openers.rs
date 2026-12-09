//! "Open in…": the detected openers, the file an opener gets, and the open requests.

use super::{Api, RepoHandle, blocking};
use crate::blob::{Side, is_dotgit, safe_join};
use crate::commit::parse_oid;
use crate::error::{GbError, GbErrorKind};
use crate::links::validate_web_url;
use crate::openers::{
    CHOOSER_ID, CUSTOM_ID, DEFAULT_APP_ID, DetectEnv, Opener, OpenerKind, OpenerPayload, template_opener,
};
use crate::payload::BlobSource;
use crate::redact::Secret;
use crate::settings::EditorChoice;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// The file "Open in…" hands an editor or the chooser: the working-tree file for a worktree
/// source (or none), which must exist and resolve inside the worktree, outside `.git` (a
/// committed symlink to `.git/config`, or out of the worktree entirely, is refused); for a stored
/// version, a read-only copy of its bytes (`open_copy`). `safe_join` / `check_relative`
/// reject escaping, absolute and `.git` paths first, but only up to the leaf: `path`'s own last
/// component may be a symlink (that's what `safe_join` hands its other callers), so it's resolved
/// here and checked again — a symlinked leaf can point through `.git` even when no path segment
/// before it does.
pub(super) fn worktree_file(root: &Path, path: &str) -> Result<PathBuf, GbError> {
    let escaped = || GbError::new(GbErrorKind::InvalidInput, format!("{path} points outside the worktree"));
    let joined = safe_join(root, path)?;
    let real = crate::platform::fs::canonicalize(&joined)
        .map_err(|_| GbError::new(GbErrorKind::NotFound, format!("{path} isn't in the working tree")))?;
    let inside = real.strip_prefix(root).map_err(|_| escaped())?;
    if !inside.components().all(|c| matches!(c, Component::Normal(n) if !is_dotgit(&n.to_string_lossy()))) {
        return Err(escaped());
    }
    Ok(joined)
}

/// The file manager's folder: the file's working-tree folder, or its nearest existing parent
/// inside the worktree when it's gone (a deleted file's folder, a file at an old commit).
pub(super) fn folder_target(root: &Path, path: &str) -> Result<PathBuf, GbError> {
    crate::blob::check_relative(path)?;
    let mut dir = root.join(path);
    dir.pop();
    Ok(nearest_folder(root, dir))
}

/// `dir` when it's a folder inside the worktree `root`, else its nearest such parent (`root` at worst).
fn nearest_folder(root: &Path, mut dir: PathBuf) -> PathBuf {
    while dir.starts_with(root) {
        if let Ok(real) = crate::platform::fs::canonicalize(&dir)
            && real.is_dir()
            && real.starts_with(root)
        {
            return real;
        }
        if !dir.pop() {
            break;
        }
    }
    root.to_path_buf()
}

impl Api {
    /// The custom editor (the settings' Custom command, the repo's own over the profile's),
    /// built for the worktree `root` (its `{repo}`). Its program is looked up on the login
    /// shell's `PATH` when that's been captured, else the app's.
    pub(super) async fn custom_opener(&self, h: &RepoHandle, root: &Path) -> Result<Opener, GbError> {
        let profile = self.store.active_profile();
        let own = profile.repos.get(&h.workdir.display().to_string()).and_then(|r| r.editor.clone());
        let Some(EditorChoice::Custom { template }) = own.or(profile.editor) else {
            return Err(GbError::new(GbErrorKind::InvalidInput, "no custom editor command is set"));
        };
        let captured = self.cli.child_env().await;
        let root = root.to_path_buf();
        blocking(move || {
            let mut env = DetectEnv::from_system();
            if let Some(path) =
                captured.as_ref().and_then(|vars| vars.iter().find(|(k, _)| k == "PATH")).map(|(_, v)| v.clone())
            {
                env.path = std::env::split_paths(&path).filter(|d| d.is_absolute()).collect();
            }
            template_opener(CUSTOM_ID, "Custom", &template, root, &env)
        })
        .await
    }

    /// The "Open in…" list. The `custom` entry is in it only when the Custom editor is the
    /// effective setting: the repository's own at `workdir`, else the profile's.
    pub(super) async fn list_openers(&self, workdir: Option<String>) -> Result<Vec<OpenerPayload>, GbError> {
        let mut list: Vec<OpenerPayload> = self.openers(false).await?.iter().map(Opener::payload).collect();
        let profile = self.store.active_profile();
        let own = workdir.and_then(|w| profile.repos.get(&w).and_then(|r| r.editor.clone()));
        if matches!(own.or(profile.editor), Some(EditorChoice::Custom { .. })) {
            let at = list.iter().position(|o| o.kind != OpenerKind::Editor).unwrap_or(list.len());
            list.insert(
                at,
                OpenerPayload { id: CUSTOM_ID.into(), name: "Custom".into(), kind: OpenerKind::Editor, folders: true },
            );
        }
        if self.default_app.is_some() {
            // After the editors, before the file manager: it opens the file, not its folder.
            let at = list.iter().position(|o| o.kind != OpenerKind::Editor).unwrap_or(list.len());
            list.insert(
                at,
                OpenerPayload {
                    id: DEFAULT_APP_ID.into(),
                    name: "Default app".into(),
                    kind: OpenerKind::DefaultApp,
                    folders: false,
                },
            );
        }
        if self.chooser.is_some() {
            list.push(OpenerPayload {
                id: CHOOSER_ID.into(),
                name: "Other…".into(),
                kind: OpenerKind::Chooser,
                folders: false,
            });
        }
        Ok(list)
    }

    /// The detected openers. With a cached detection (and not `force`d), that one, at once; if
    /// it's `opener_refresh` old, a re-detection runs in the background (one at a time) for the
    /// next caller (nothing waits on it). Without one, or `force`d, a detection now.
    /// Detection runs on the blocking pool (it reads the disk and asks `xdg-mime`); one that
    /// panics is an error and isn't cached. Empty when none are configured.
    pub(super) async fn openers(&self, force: bool) -> Result<Arc<Vec<Opener>>, GbError> {
        let Some(src) = self.openers.clone() else { return Ok(Arc::default()) };
        let cached = src.found.lock().expect("openers poisoned").clone();
        if let Some((at, list)) = cached.filter(|_| !force) {
            if at.elapsed() >= self.opener_refresh && !src.refreshing.swap(true, Ordering::SeqCst) {
                tokio::spawn(async move {
                    let _ = src.detect_now().await;
                    src.refreshing.store(false, Ordering::SeqCst);
                });
            }
            return Ok(list);
        }
        // One detection at a time: a caller that waited finds the list the one before it made.
        let _one = src.detecting.lock().await;
        let made = src.found.lock().expect("openers poisoned").clone();
        if let Some((_, list)) = made.filter(|_| !force) {
            return Ok(list);
        }
        src.detect_now().await
    }

    /// The file an editor or the chooser opens for `path` in the worktree `root`: the working-tree
    /// file (`source` absent or a worktree), or a read-only copy of the stored version. A
    /// working-tree file that's gone (a WIP file staged, then deleted there) opens `fallback`,
    /// the version its list has, when there is one.
    pub(super) async fn open_in_file(
        &self,
        h: &Arc<RepoHandle>,
        root: &Path,
        path: &str,
        source: Option<BlobSource>,
        fallback: Option<BlobSource>,
    ) -> Result<PathBuf, GbError> {
        match source {
            None | Some(BlobSource::Worktree { .. }) => match (worktree_file(root, path), fallback) {
                (Err(e), Some(stored @ (BlobSource::Object { .. } | BlobSource::AtCommit { .. })))
                    if e.kind == GbErrorKind::NotFound =>
                {
                    self.stored_copy(h, path, stored).await
                }
                (found, _) => found,
            },
            // The working-tree file itself when it's the same bytes as that version (it usually
            // is): beside its own folder, so a page's stylesheets and images still load.
            Some(stored) => match worktree_file(root, path) {
                Ok(file) => self.stored_or_same(h, path, stored, Some(file)).await,
                Err(_) => self.stored_copy(h, path, stored).await,
            },
        }
    }

    /// A read-only copy of `path`'s stored version `source`.
    pub(super) async fn stored_copy(
        &self,
        h: &Arc<RepoHandle>,
        path: &str,
        source: BlobSource,
    ) -> Result<PathBuf, GbError> {
        self.stored_or_same(h, path, source, None).await
    }

    /// `same` (a working-tree file) when its bytes are that version's, else the stored copy.
    pub(super) async fn stored_or_same(
        &self,
        h: &Arc<RepoHandle>,
        path: &str,
        source: BlobSource,
        same: Option<PathBuf>,
    ) -> Result<PathBuf, GbError> {
        let (side, oid) = match source {
            BlobSource::Worktree { .. } => return Err(GbError::new(GbErrorKind::InvalidInput, "not a stored version")),
            BlobSource::Object { oid } => {
                let oid = parse_oid(&oid)?;
                (Side::Object(oid), oid)
            }
            BlobSource::AtCommit { commit } => {
                let commit = parse_oid(&commit)?;
                (Side::AtCommit(commit), commit)
            }
            BlobSource::Absent | BlobSource::Submodule { .. } => {
                return Err(GbError::new(
                    GbErrorKind::InvalidInput,
                    format!("{path} has no file to open on that side"),
                ));
            }
        };
        crate::blob::check_relative(path)?;
        let cache = self
            .open_cache
            .clone()
            .ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "old versions can't be opened here"))?;
        let (h, path) = (h.clone(), path.to_string());
        blocking(move || {
            let bytes =
                crate::blob::side_bytes(&h.repo.to_thread_local(), &path, &side, crate::diff::MAX_FORCED_BYTES)?;
            if let Some(file) = same.filter(|f| {
                std::fs::metadata(f).is_ok_and(|m| m.is_file() && m.len() == bytes.len() as u64)
                    && std::fs::read(f).is_ok_and(|b| b == bytes)
            }) {
                return Ok(file);
            }
            crate::open_copy::write_copy(&cache, &oid.to_hex_with_len(12).to_string(), &path, &bytes)
        })
        .await
    }

    pub(super) async fn open_logs_folder(&self) -> Result<(), GbError> {
        let dir = self
            .log
            .as_ref()
            .map(|h| h.dir().to_path_buf())
            .ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "no log folder in this build"))?;
        let launcher = self
            .openers
            .as_ref()
            .ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "opening folders isn't available here"))?
            .launcher
            .clone();
        let find = |list: &[Opener]| list.iter().find(|o| o.kind == OpenerKind::FileManager).cloned();
        let manager = match find(&self.openers(false).await?) {
            Some(o) => o,
            None => find(&self.openers(true).await?)
                .ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "no file manager on this machine"))?,
        };
        let cmd = manager.command(&dir, None);
        blocking(move || launcher(&cmd, None)).await?;
        Ok(())
    }

    pub(super) async fn validate_editor_template(&self, template: String) -> Result<(), GbError> {
        let captured = self.cli.child_env().await;
        blocking(move || {
            let mut env = DetectEnv::from_system();
            if let Some(path) =
                captured.as_ref().and_then(|vars| vars.iter().find(|(k, _)| k == "PATH")).map(|(_, v)| v.clone())
            {
                env.path = std::env::split_paths(&path).filter(|d| d.is_absolute()).collect();
            }
            template_opener(CUSTOM_ID, "Custom", &template, "/", &env).map(|_| ())
        })
        .await?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn open_in(
        &self,
        repo: u32,
        worktree: String,
        path: String,
        line: Option<u32>,
        opener: String,
        source: Option<BlobSource>,
        fallback: Option<BlobSource>,
        activation: Option<Secret>,
    ) -> Result<(), GbError> {
        let h = self.handle(repo)?;
        if line == Some(0) {
            return Err(GbError::new(GbErrorKind::InvalidInput, "lines start at 1"));
        }
        let unavailable = || GbError::new(GbErrorKind::InvalidInput, "opening files isn't available here");
        if opener == CHOOSER_ID {
            let chooser = self.chooser.clone().ok_or_else(unavailable)?;
            let root = self.worktree_dir(&h, &worktree).await?;
            let target = self.open_in_file(&h, &root, &path, source, fallback).await?;
            blocking(move || chooser(&target, activation.as_ref())).await?;
            return Ok(());
        }
        if opener == DEFAULT_APP_ID {
            let default_app = self.default_app.clone().ok_or_else(unavailable)?;
            let root = self.worktree_dir(&h, &worktree).await?;
            let target = self.open_in_file(&h, &root, &path, source, fallback).await?;
            // A folder's own handler is the file manager, which "Show in" already is.
            if target.is_dir() {
                return Err(GbError::new(GbErrorKind::InvalidInput, format!("{path} is a folder")));
            }
            // Never a file the OS would run (SECURITY.md), by its shown name and by what
            // it resolves to; an old version's copy by the name it's shown under.
            blocking(move || {
                crate::openers::default_app::check_not_a_program(Path::new(&path), &target)?;
                default_app(&target, activation.as_ref())
            })
            .await?;
            return Ok(());
        }
        let launcher = self.openers.as_ref().ok_or_else(unavailable)?.launcher.clone();
        let root = self.worktree_dir(&h, &worktree).await?;
        let o = self.opener_by_id(&h, &root, &opener).await?;
        // A file manager that can show the file selected (File Explorer) gets the file
        // while it's in the working tree; the others, or a file that's gone, its folder.
        let reveal = (o.kind == OpenerKind::FileManager)
            .then(|| worktree_file(&root, &path).ok().filter(|f| f.is_file()).and_then(|f| o.reveal_command(&f)))
            .flatten();
        let target = match o.kind {
            OpenerKind::FileManager => folder_target(&root, &path)?,
            OpenerKind::Editor | OpenerKind::Chooser | OpenerKind::DefaultApp => {
                self.open_in_file(&h, &root, &path, source, fallback).await?
            }
        };
        if o.kind == OpenerKind::Editor {
            // Editors start with the login shell's environment, which the
            // launcher reads once captured; wait for the capture (bounded, and at most once).
            let _ = self.cli.child_env().await;
        }
        let cmd = reveal.unwrap_or_else(|| o.command(&target, line));
        blocking(move || launcher(&cmd, activation.as_ref())).await?;
        Ok(())
    }

    /// The opener `id`: the custom editor built for `root`, else a detected one (an id the cached
    /// list doesn't have, installed since, detects again once).
    async fn opener_by_id(&self, h: &RepoHandle, root: &Path, id: &str) -> Result<Opener, GbError> {
        if id == CUSTOM_ID {
            return self.custom_opener(h, root).await;
        }
        let find = |list: &[Opener]| list.iter().find(|o| o.id == id).cloned();
        match find(&self.openers(false).await?) {
            Some(o) => Ok(o),
            None => find(&self.openers(true).await?)
                .ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, format!("no opener {id:?} on this machine"))),
        }
    }

    /// Opens a folder of the worktree (`path`, or the worktree itself) in the file manager or an
    /// editor that opens folders: the folder is the opener's one argument, never a line. An
    /// editor's must exist in the worktree, outside `.git` (`worktree_file`).
    pub(super) async fn open_folder(
        &self,
        repo: u32,
        worktree: String,
        path: Option<String>,
        opener: String,
        activation: Option<Secret>,
    ) -> Result<(), GbError> {
        let h = self.handle(repo)?;
        if opener == CHOOSER_ID || opener == DEFAULT_APP_ID {
            return Err(GbError::new(GbErrorKind::InvalidInput, "a folder opens in an editor or the file manager"));
        }
        let launcher = self
            .openers
            .as_ref()
            .ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, "opening folders isn't available here"))?
            .launcher
            .clone();
        let root = self.worktree_dir(&h, &worktree).await?;
        let o = self.opener_by_id(&h, &root, &opener).await?;
        if !o.opens_folders() {
            return Err(GbError::new(GbErrorKind::InvalidInput, format!("{} doesn't open folders", o.name)));
        }
        let target = match &path {
            None => root.clone(),
            // A folder that's gone (a commit's) shows as its nearest existing parent, as a file's does.
            Some(p) if o.kind == OpenerKind::FileManager => {
                crate::blob::check_relative(p)?;
                nearest_folder(&root, root.join(p))
            }
            Some(p) => worktree_file(&root, p)?,
        };
        if !target.is_dir() {
            let name = path.as_deref().unwrap_or(&worktree);
            return Err(GbError::new(GbErrorKind::InvalidInput, format!("{name} isn't a folder")));
        }
        if o.kind == OpenerKind::Editor {
            let _ = self.cli.child_env().await;
        }
        let cmd = o.command(&target, None);
        blocking(move || launcher(&cmd, activation.as_ref())).await?;
        Ok(())
    }

    pub(super) async fn open_url(&self, url: String) -> Result<(), GbError> {
        validate_web_url(&url)?;
        let opener = self.url_opener.clone().ok_or_else(|| GbError::other("opening links isn't available here"))?;
        // Off the runtime's workers: Windows's waits for the shell to start the handler.
        blocking(move || opener(&url)).await?;
        Ok(())
    }
}
