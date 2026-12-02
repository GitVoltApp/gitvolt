//! The diff and file view: its colours (`textmate`), its rows (`model`) and how it's drawn (`view`).

pub mod edit;
pub mod hex;
pub mod image;
pub mod language;
mod languages;
mod lines;
pub mod model;
pub mod staging;
pub mod textmate;
pub mod view;

use gitvolt_core::api::{Api, Reply, Request};
use gitvolt_core::error::GbError;
use gitvolt_core::payload::BlobSource;
use serde_json::Value;

/// `diffContents`, each side the core marks `raw` (an image's, a PDF's, a media file's) then read
/// with `blobBytes` by the request's path, as the web's `loadContents` does, and handed on as the
/// `base64` the views decode.
pub async fn read_contents(
    api: &Api,
    repo: u32,
    path: String,
    old: BlobSource,
    new: BlobSource,
    force: bool,
    old_path: Option<String>,
) -> Result<Value, GbError> {
    use base64::Engine;
    let mut v = api
        .dispatch(Request::DiffContents {
            repo,
            path: path.clone(),
            old: old.clone(),
            new: new.clone(),
            force,
            old_path,
        })
        .await?;
    for (key, side) in [("old", old), ("new", new)] {
        if v[key]["raw"].as_bool() != Some(true) {
            continue;
        }
        let Reply::Bytes(bytes) = api.call(Request::BlobBytes { repo, path: path.clone(), side }).await? else {
            return Err(GbError::other("blobBytes answered JSON"));
        };
        v[key]["base64"] = Value::String(base64::engine::general_purpose::STANDARD.encode(bytes));
    }
    Ok(v)
}
