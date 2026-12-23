//! Object ids against the repository they're looked up in. A repository's ids are all SHA-1 or all
//! SHA-256 (`extensions.objectFormat`). gix's object database takes for granted that an id is of its
//! own hash, so one from outside (the UI, a file, a commit message) is checked first.

use crate::error::{GbError, GbErrorKind, gix_err};
use gix::ObjectId;
use gix::hash::{Kind, Prefix};
use std::collections::HashSet;
use std::path::Path;

/// `s` as a full object id of a repository whose hash is `kind`: `None` for an abbreviation or the
/// other hash's id.
pub(crate) fn full_oid(kind: Kind, s: &str) -> Option<ObjectId> {
    ObjectId::from_hex(s.as_bytes()).ok().filter(|id| id.kind() == kind)
}

/// `full_oid` of an id sent by the UI. Everything else (for example text starting with `-`, which
/// git would read as an option) is rejected, so a parsed id is always safe to pass to git as an
/// argument.
pub fn parse_oid(kind: Kind, s: &str) -> Result<ObjectId, GbError> {
    full_oid(kind, s).ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, format!("not a full object id: {s:?}")))
}

/// `parse_oid` of a write's commit.
pub(crate) fn target_oid(kind: Kind, s: &str) -> Result<ObjectId, GbError> {
    full_oid(kind, s).ok_or_else(|| GbError::new(GbErrorKind::InvalidInput, format!("not an object id: {s}")))
}

/// What a short id names.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ByPrefix {
    One(ObjectId),
    Ambiguous,
    None,
}

/// The object whose id starts with `hex` (4 digits up to a full id); with `commits`, only commits
/// count (as `git rev-parse <hex>^{commit}` disambiguates).
///
/// Every short id is looked up here or through `resolve`, never with a prefix gix made of the text
/// alone: that takes the hash from the digits' count, so a short one is always SHA-1's, and gix-odb
/// then doesn't find a loose object of a SHA-256 repository (it does a packed one).
pub(crate) fn by_prefix(repo: &gix::Repository, hex: &str, commits: bool) -> ByPrefix {
    let kind = repo.object_hash();
    let padded = format!("{hex:0<width$}", width = kind.len_in_hex());
    // Longer than this repository's ids, or not hex: no id.
    let Some(prefix) = full_oid(kind, &padded).and_then(|id| Prefix::new(&id, hex.len()).ok()) else {
        return ByPrefix::None;
    };
    let mut found = HashSet::new();
    if repo.objects.lookup_prefix(prefix, Some(&mut found)).is_err() {
        return ByPrefix::None;
    }
    let mut found = found
        .into_iter()
        .filter(|id| !commits || repo.find_header(*id).is_ok_and(|h| h.kind() == gix::object::Kind::Commit));
    match (found.next(), found.next()) {
        (Some(id), None) => ByPrefix::One(id),
        (Some(_), Some(_)) => ByPrefix::Ambiguous,
        _ => ByPrefix::None,
    }
}

/// `repo.rev_parse_single(spec)`, for a spec that may start with a short id (`by_prefix` says why).
/// A ref with that name wins over a short id, as in gix.
pub(crate) fn resolve(repo: &gix::Repository, spec: &str) -> Result<ObjectId, GbError> {
    let parse = |spec: &str| repo.rev_parse_single(spec).map(|id| id.detach()).map_err(gix_err);
    let full = repo.object_hash().len_in_hex();
    let digits = spec.bytes().take_while(u8::is_ascii_hexdigit).count();
    let (hex, rest) = spec.split_at(digits);
    let short = (Prefix::MIN_HEX_LEN..full).contains(&digits);
    // gix misreads a SHA-256 repository's short ids, and anything longer than the repository's ids.
    let misread = digits > full || short && repo.object_hash() != Kind::Sha1;
    if !misread || !(rest.is_empty() || rest.starts_with(['^', '~'])) {
        return parse(spec);
    }
    if let Ok(Some(r)) = repo.try_find_reference(hex) {
        return parse(&format!("{}{rest}", r.name().as_bstr()));
    }
    match by_prefix(repo, hex, !rest.is_empty()) {
        ByPrefix::One(id) => parse(&format!("{id}{rest}")),
        ByPrefix::Ambiguous => Err(GbError::other(format!("{hex} is ambiguous"))),
        ByPrefix::None => Err(GbError::new(GbErrorKind::NotFound, format!("{hex} isn't in this repository"))),
    }
}

/// The hash of `worktree`'s repository, from its config file alone, for a read that has no
/// repository open (opening one costs far more). git reads the extension from that file only.
pub(crate) fn hash_of(worktree: &Path) -> Option<Kind> {
    let git_dir = crate::worktree::git_dir_of(worktree)?;
    let common = match std::fs::read_to_string(git_dir.join("commondir")) {
        Ok(c) => git_dir.join(c.trim()),
        Err(_) => git_dir,
    };
    let config = gix::config::File::from_path_no_includes(common.join("config"), gix::config::Source::Local).ok()?;
    let sha256 = config.string("extensions.objectFormat").is_some_and(|v| v.eq_ignore_ascii_case(b"sha256"));
    Some(if sha256 { Kind::Sha256 } else { Kind::Sha1 })
}

#[cfg(test)]
mod tests;
