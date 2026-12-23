use super::*;
use crate::testing::TestRepo;

fn repo(r: &TestRepo) -> gix::Repository {
    gix::open(r.path()).unwrap()
}

/// `n` loose commits written in one process, so that some share a short id. Their files go by
/// short relative names: 2000 temp-dir paths overrun Windows' 32K command line.
fn loose_commits(r: &TestRepo, n: usize) -> Vec<String> {
    let dir = r.root().join("o");
    std::fs::create_dir(&dir).unwrap();
    let tree = r.hash().empty_tree();
    let files: Vec<String> = (0..n)
        .map(|i| {
            let text =
                format!("tree {tree}\nauthor A <a@example.com> 0 +0000\ncommitter A <a@example.com> 0 +0000\n\nc{i}\n");
            std::fs::write(dir.join(format!("{i}")), text).unwrap();
            format!("../o/{i}")
        })
        .collect();
    let mut args = vec!["hash-object", "-t", "commit", "-w"];
    args.extend(files.iter().map(String::as_str));
    r.git(&args).lines().map(String::from).collect()
}

#[test]
fn a_full_id_is_of_the_repositorys_hash() {
    let (sha1, sha256) = ("ab".repeat(20), "ab".repeat(32));
    assert_eq!(parse_oid(Kind::Sha1, &sha1).unwrap().to_string(), sha1);
    assert_eq!(parse_oid(Kind::Sha256, &sha256).unwrap().to_string(), sha256);
    let g = "g".repeat(40);
    for (kind, other) in [(Kind::Sha1, sha256.as_str()), (Kind::Sha256, sha1.as_str())] {
        for bad in [other, "HEAD", "1111111", "--output=/tmp/x", "", &g, &sha256[..50]] {
            assert_eq!(parse_oid(kind, bad).unwrap_err().kind, GbErrorKind::InvalidInput, "{kind}: {bad}");
        }
    }
}

#[test]
fn the_hash_is_read_from_the_config_file() {
    for (r, kind) in TestRepo::both().into_iter().zip([Kind::Sha1, Kind::Sha256]) {
        r.commit("one");
        r.git(&["branch", "side"]);
        let linked = r.add_worktree("side", "side");
        assert_eq!((hash_of(r.path()), hash_of(&linked)), (Some(kind), Some(kind)));
        assert_eq!(repo(&r).object_hash(), kind);
        assert_eq!(hash_of(r.root()), None, "not a repository");
    }
}

/// gix alone doesn't find the loose one in a SHA-256 repository (`by_prefix`).
#[test]
fn a_short_id_finds_loose_and_packed_objects() {
    for r in TestRepo::both() {
        let packed = r.commit("packed");
        r.git(&["repack", "-adq"]);
        let loose = r.commit("loose");
        let repo = repo(&r);
        for id in [&packed, &loose] {
            let oid = parse_oid(r.hash(), id).unwrap();
            for len in [7, 8, 39, 40, id.len()] {
                assert_eq!(by_prefix(&repo, &id[..len], true), ByPrefix::One(oid), "{len} of {id}");
                assert_eq!(resolve(&repo, &id[..len]).unwrap(), oid, "{len} of {id}");
            }
            assert_eq!(resolve(&repo, &format!("{}^{{commit}}", &id[..7])).unwrap(), oid);
            assert_eq!(resolve(&repo, &id[..9].to_uppercase()).unwrap(), oid);
        }
        assert_eq!(resolve(&repo, &format!("{}^", &loose[..7])).unwrap().to_string(), packed);
        assert_eq!(resolve(&repo, "HEAD~1").unwrap().to_string(), packed);
        let blob = r.git(&["rev-parse", "HEAD:file_1.txt"]);
        assert_eq!(by_prefix(&repo, &blob[..10], true), ByPrefix::None, "a blob is no commit");
        assert!(resolve(&repo, &format!("{}^{{commit}}", &blob[..10])).is_err());
        assert_eq!(resolve(&repo, &blob[..10]).unwrap().to_string(), blob);
    }
}

#[test]
fn a_short_id_of_two_objects_is_ambiguous() {
    for r in TestRepo::both() {
        r.commit("one");
        let mut seen = HashSet::new();
        let ids = loose_commits(&r, 2000);
        let shared = ids.iter().map(|id| &id[..4]).find(|p| !seen.insert(*p)).expect("a shared prefix");
        // One of the two packed: both count all the same.
        let one = ids.iter().find(|id| id.starts_with(shared)).unwrap();
        r.git(&["update-ref", "refs/heads/packed", one]);
        r.git(&["repack", "-adq"]);
        let repo = repo(&r);
        assert_eq!(by_prefix(&repo, shared, true), ByPrefix::Ambiguous);
        assert!(resolve(&repo, shared).is_err());
        assert!(resolve(&repo, &format!("{shared}^{{commit}}")).is_err());
    }
}

#[test]
fn an_id_of_the_other_hash_is_not_found() {
    for r in TestRepo::both() {
        let id = r.commit("one");
        let repo = repo(&r);
        // Starting as one that exists does: gix would compare it past the shorter id's end.
        for packed in [false, true] {
            if packed {
                r.git(&["repack", "-adq"]);
            }
            let longer = format!("{id}{}", "0".repeat(64 - id.len().min(63)));
            assert_eq!(by_prefix(&repo, &longer, false), ByPrefix::None);
            assert!(resolve(&repo, &longer).is_err());
            assert!(resolve(&repo, &format!("{longer}^{{commit}}")).is_err());
        }
        assert_eq!(by_prefix(&repo, "zzzzzzz", false), ByPrefix::None);
        assert_eq!(by_prefix(&repo, &id[..3], false), ByPrefix::None, "too short");
    }
}

#[test]
fn a_ref_named_like_an_id_wins_over_a_short_id() {
    for r in TestRepo::both() {
        let (one, two) = (r.commit("one"), r.commit("two"));
        r.git(&["branch", &two[..7], &one]);
        // Longer than an id: only a name (git refuses a branch named as a full id).
        let long = "a".repeat(64);
        if r.hash() == Kind::Sha1 {
            r.git(&["branch", &long[..], &one]);
            assert_eq!(resolve(&repo(&r), &long).unwrap().to_string(), one);
        }
        assert_eq!(resolve(&repo(&r), &two[..7]).unwrap().to_string(), one);
    }
}
