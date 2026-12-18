//! Long-running operations (fetch, clone): ids, cancellation, and whether they may prompt.
//!
//! An op is registered for as long as its `OpGuard` lives. `cancelOp` cancels its token (git is
//! then killed as a process group, `GitCli::run`), and askpass looks the op up by the id in its
//! environment to decide whether a credential prompt may reach the user.

use crate::askpass::SshOffer;
use crate::events::OpKind;
use std::collections::HashMap;
use std::ops::Deref;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio_util::sync::CancellationToken;

pub type OpId = u64;

pub struct OpEntry {
    pub id: OpId,
    pub kind: OpKind,
    pub repo: Option<u32>,
    /// User-started operations may prompt; GitVolt-started ones (background fetch) never do.
    pub interactive: bool,
    /// The request it runs for, as its caller numbered it (`for_request`): a remote agent's op names the app's request
    /// that started it, so the app takes its prompts only for ops of requests it sent.
    pub request: Option<u32>,
    pub cancel: CancellationToken,
    /// Each `cancelOp` press, also once the op is cancelled: a write's autostash step, which a
    /// Cancel of the op itself doesn't stop, takes a press during it as Stop.
    pub stop_requested: tokio::sync::Notify,
    auth_denied: AtomicBool,
    prompt_cancelled: AtomicBool,
    /// An ssh starting a remote agent: a host key's question (a jump host's: the command's own
    /// `StrictHostKeyChecking=yes` covers only the last hop) is refused, never asked.
    host_keys_refused: AtomicBool,
    /// The remotes it talks to, in the order it does (a credential prompt's remote).
    remotes: Mutex<Vec<OpRemote>>,
    /// The remotes whose credential prompt the user turned into "Use SSH instead".
    ssh_switches: Mutex<Vec<SshOffer>>,
}

/// One remote an op talks to (`remotes::op_remotes`): its URL for the op, and whether that's
/// `remote.<name>.url` itself, which `git remote set-url` changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpRemote {
    pub name: String,
    pub url: String,
    pub settable: bool,
}

impl OpEntry {
    /// Askpass refused a prompt for this (non-interactive) op: its failure means "needs
    /// credentials", not an error to show.
    pub fn deny_auth(&self) {
        self.auth_denied.store(true, Ordering::SeqCst);
    }

    pub fn auth_denied(&self) -> bool {
        self.auth_denied.load(Ordering::SeqCst)
    }

    pub fn refuse_host_keys(&self) {
        self.host_keys_refused.store(true, Ordering::SeqCst);
    }

    pub fn refuses_host_keys(&self) -> bool {
        self.host_keys_refused.load(Ordering::SeqCst)
    }

    /// The user cancelled one of this op's credential prompts: git then fails with an auth
    /// error, which the op reports as cancelled, not failed.
    pub fn note_prompt_cancelled(&self) {
        self.prompt_cancelled.store(true, Ordering::SeqCst);
    }

    pub fn prompt_cancelled(&self) -> bool {
        self.prompt_cancelled.load(Ordering::SeqCst)
    }

    pub fn set_remotes(&self, remotes: Vec<OpRemote>) {
        *lock(&self.remotes) = remotes;
    }

    pub fn remotes(&self) -> Vec<OpRemote> {
        lock(&self.remotes).clone()
    }

    /// The user chose "Use SSH for <remote> instead" on one of its prompts (and so cancelled it).
    pub fn note_ssh_switch(&self, offer: SshOffer) {
        let mut all = lock(&self.ssh_switches);
        if !all.iter().any(|o| o.remote == offer.remote) {
            all.push(offer);
        }
    }

    pub fn ssh_switches(&self) -> Vec<SshOffer> {
        lock(&self.ssh_switches).clone()
    }
}

/// Nothing here can leave a list half-updated, so a poisoned lock is still consistent.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

tokio::task_local! {
    static REQUEST: u32;
}

/// Runs `f` as the request `id`: the ops it begins say so (`OpEntry::request`).
pub async fn for_request<F: std::future::Future>(id: u32, f: F) -> F::Output {
    REQUEST.scope(id, f).await
}

pub struct OpRegistry {
    next: AtomicU64,
    ops: Mutex<HashMap<OpId, Arc<OpEntry>>>,
}

impl Default for OpRegistry {
    fn default() -> Self {
        Self { next: AtomicU64::new(1), ops: Mutex::new(HashMap::new()) }
    }
}

impl OpRegistry {
    fn ops(&self) -> MutexGuard<'_, HashMap<OpId, Arc<OpEntry>>> {
        // Nothing here can leave the map half-updated, so a poisoned lock is still consistent.
        self.ops.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Registers a new op; it stays registered until the returned guard is dropped.
    pub fn begin(self: &Arc<Self>, kind: OpKind, repo: Option<u32>, interactive: bool) -> OpGuard {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let entry = Arc::new(OpEntry {
            id,
            kind,
            repo,
            interactive,
            request: REQUEST.try_with(|r| *r).ok(),
            cancel: CancellationToken::new(),
            stop_requested: tokio::sync::Notify::new(),
            auth_denied: AtomicBool::new(false),
            prompt_cancelled: AtomicBool::new(false),
            host_keys_refused: AtomicBool::new(false),
            remotes: Mutex::default(),
            ssh_switches: Mutex::default(),
        });
        self.ops().insert(id, entry.clone());
        OpGuard { entry, registry: self.clone() }
    }

    /// Every registered op (a snapshot).
    pub fn running(&self) -> Vec<Arc<OpEntry>> {
        self.ops().values().cloned().collect()
    }

    pub fn get(&self, id: OpId) -> Option<Arc<OpEntry>> {
        self.ops().get(&id).cloned()
    }

    /// Cancels a running op; `false` when there's none with that id (finished, or never was).
    pub fn cancel(&self, id: OpId) -> bool {
        match self.get(id) {
            Some(e) => {
                e.cancel.cancel();
                e.stop_requested.notify_waiters();
                true
            }
            None => false,
        }
    }
}

/// Keeps an op registered while it runs.
pub struct OpGuard {
    entry: Arc<OpEntry>,
    registry: Arc<OpRegistry>,
}

impl Deref for OpGuard {
    type Target = OpEntry;
    fn deref(&self) -> &OpEntry {
        &self.entry
    }
}

impl Drop for OpGuard {
    /// Also cancels the op: if its future was dropped mid-flight (a caller gave up), anything
    /// still waiting on it, such as an askpass prompt and its modal, is released.
    fn drop(&mut self) {
        self.entry.cancel.cancel();
        self.registry.ops().remove(&self.entry.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ops_register_cancel_and_unregister_on_drop() {
        let reg = Arc::new(OpRegistry::default());
        let a = reg.begin(OpKind::Fetch, Some(1), false);
        let b = reg.begin(OpKind::Clone, None, true);
        assert_ne!(a.id, b.id);
        assert!(a.id >= 1);
        assert!(!a.interactive && b.interactive);
        assert_eq!(a.request, None, "begun outside a request");
        assert!(reg.cancel(b.id));
        assert!(b.cancel.is_cancelled());
        assert!(!a.auth_denied());
        a.deny_auth();
        assert!(reg.get(a.id).unwrap().auth_denied());
        let id = a.id;
        drop(a);
        assert!(reg.get(id).is_none());
        assert!(!reg.cancel(id));
    }

    /// A dropped op (its future dropped mid-flight) cancels its token, so whatever still waits on
    /// it (an askpass prompt and its modal) is released.
    #[test]
    fn dropping_the_guard_cancels_the_op() {
        let reg = Arc::new(OpRegistry::default());
        let op = reg.begin(OpKind::Fetch, None, true);
        let token = op.cancel.clone();
        let entry = reg.get(op.id).unwrap();
        assert!(!token.is_cancelled());
        drop(op);
        assert!(token.is_cancelled());
        assert!(entry.cancel.is_cancelled());
    }

    #[tokio::test]
    async fn an_op_begun_for_a_request_names_it() {
        let reg = Arc::new(OpRegistry::default());
        let op = for_request(7, async { reg.begin(OpKind::Fetch, Some(1), true) }).await;
        assert_eq!(op.request, Some(7));
    }

    #[test]
    fn a_cancelled_prompt_is_remembered() {
        let reg = Arc::new(OpRegistry::default());
        let op = reg.begin(OpKind::Clone, None, true);
        assert!(!op.prompt_cancelled());
        reg.get(op.id).unwrap().note_prompt_cancelled();
        assert!(op.prompt_cancelled());
    }
}
