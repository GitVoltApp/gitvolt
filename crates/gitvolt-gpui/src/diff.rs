//! The diff and file view (`ui/src/diff`, `ui/src/image`): its colours (`textmate`), its rows (`model`) and how it's drawn (`view`).

mod anchors;
pub(crate) mod edit;
mod hex;
pub(crate) mod image;
mod kept;
pub(crate) mod language;
mod languages;
mod lines;
pub(crate) mod model;
pub(crate) mod motion;
mod staging;
pub(crate) mod swatch;
pub(crate) mod textmate;
pub(crate) mod view;

use crate::backend::Backends;
use gitvolt_core::api::{Reply, Request};
use gitvolt_core::error::GbError;
use gitvolt_core::payload::BlobSource;
use serde_json::Value;
use std::sync::Arc;

/// What `diffContents` answered, and the bytes of each side it marks `raw` (an image's, a PDF's, a media file's),
/// read with `blobBytes` by the request's path, as the web's `loadContents` does: handed to the views as they
/// came, with no base64 between.
pub(crate) struct Contents {
    pub(crate) v: Value,
    pub(crate) old: Option<Arc<Vec<u8>>>,
    pub(crate) new: Option<Arc<Vec<u8>>>,
    /// A remote repository's raw sides past the preview limit, not read: their size together ("Load (2.3 MB)").
    pub(crate) held: Option<u64>,
}

impl Contents {
    /// An answer with no raw side.
    #[cfg(test)]
    pub(crate) fn json(v: Value) -> Self {
        Self { v, old: None, new: None, held: None }
    }

    /// `"old"`'s or `"new"`'s bytes.
    pub(crate) fn bytes(&self, key: &str) -> Option<&Arc<Vec<u8>>> {
        if key == "old" { self.old.as_ref() } else { self.new.as_ref() }
    }
}

/// `load`: a remote repository's raw sides past the preview limit too (`Backends::preview_limit`); without it, they're
/// `held`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn read_contents(
    api: &Backends,
    repo: u32,
    path: String,
    old: BlobSource,
    new: BlobSource,
    force: bool,
    old_path: Option<String>,
    load: bool,
) -> Result<Contents, GbError> {
    let v = api
        .dispatch(Request::DiffContents {
            repo,
            path: path.clone(),
            old: old.clone(),
            new: new.clone(),
            force,
            old_path,
        })
        .await?;
    let mut out = Contents { v, old: None, new: None, held: None };
    let limit = if load { None } else { api.preview_limit(repo) };
    for (key, side) in [("old", old), ("new", new)] {
        if out.v[key]["raw"].as_bool() != Some(true) {
            continue;
        }
        let size = out.v[key]["size"].as_u64().unwrap_or(0);
        if limit.is_some_and(|l| size > l) {
            *out.held.get_or_insert(0) += size;
            continue;
        }
        let Reply::Bytes(bytes) = api.call(Request::BlobBytes { repo, path: path.clone(), side }).await? else {
            return Err(GbError::other("blobBytes answered JSON"));
        };
        *(if key == "old" { &mut out.old } else { &mut out.new }) = Some(Arc::new(bytes));
    }
    Ok(out)
}
