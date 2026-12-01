//! A request's reply: what `Api::call` answers, and the reply types the router declares that
//! aren't plain payloads.

use super::to_json;
use crate::error::GbError;
use serde::Serialize;
use ts_rs::TS;

/// A request's reply: JSON, or a file's bytes as they are (`blobBytes`), which the app's IPC and
/// the harness's socket send without encoding them.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Json(serde_json::Value),
    Bytes(Vec<u8>),
}

/// A reply of bytes, not JSON (`Reply::Bytes`). The page gets an `ArrayBuffer` from the app's
/// IPC, a `Uint8Array` from the harness's socket and the website demo.
#[derive(TS)]
#[ts(export, type = "ArrayBuffer | Uint8Array")]
pub struct Bytes(pub Vec<u8>);

/// A reply with no type of its own (the harness's test writes, each its own outcome).
#[derive(Serialize, TS)]
#[ts(export, type = "unknown")]
pub struct AnyJson(pub serde_json::Value);

/// How a declared reply type becomes a `Reply`: JSON for a payload, as they are for `Bytes`.
pub(super) trait IntoReply {
    fn into_reply(self) -> Result<Reply, GbError>;
}

impl<T: Serialize> IntoReply for T {
    fn into_reply(self) -> Result<Reply, GbError> {
        to_json(self).map(Reply::Json)
    }
}

impl IntoReply for Bytes {
    fn into_reply(self) -> Result<Reply, GbError> {
        Ok(Reply::Bytes(self.0))
    }
}

/// A handler's answer as the reply it declared: `T` is the router's, so a handler whose value is
/// another type fails to compile.
pub(super) fn reply<T: IntoReply>(answer: Result<T, GbError>) -> Result<Reply, GbError> {
    answer?.into_reply()
}
