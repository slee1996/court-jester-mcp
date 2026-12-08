//! Stable source and embedded-tree hashes shared by verification and replay.

use crate::types::{CandidateProvenance, EmbeddedSource};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::process::Command;

pub(super) fn stable_digest(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}

pub(super) fn tree_digest(files: &[EmbeddedSource]) -> String {
    if files.len() == 1 {
        return stable_digest(&files[0].content);
    }
    let mut entries = files
        .iter()
        .map(|source| format!("{}\n{}", source.relative_path, source.content))
        .collect::<Vec<_>>();
    entries.sort();
    stable_digest(&entries.join("\n"))
}

fn find_git_dir(start: &Path) -> Option<&Path> {
    start.ancestors().find(|dir| dir.join(".git").exists())
}

fn git_candidate_state(source_file: &str) -> (Option<String>, Option<bool>) {
    let path = Path::new(source_file);
    let Some(parent) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) else {
        return (None, None);
    };
    if !parent.is_dir() || find_git_dir(parent).is_none() {
        return (None, None);
    }
    let commit = Command::new("git")
        .arg("--no-replace-objects")
        .args(["rev-parse", "--verify", "HEAD^{commit}"])
        .current_dir(parent)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|value| value.trim().to_string())
        .filter(|oid| {
            matches!(oid.len(), 40 | 64) && oid.bytes().all(|byte| byte.is_ascii_hexdigit())
        });
    let dirty = Command::new("git")
        .arg("--no-replace-objects")
        .args(["status", "--porcelain", "--untracked-files=normal", "--"])
        .arg(path)
        .current_dir(parent)
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|value| !value.trim().is_empty());
    (commit, dirty)
}

pub(super) fn candidate_provenance(code: &str, source_file: Option<&str>) -> CandidateProvenance {
    let (git_commit, git_dirty) = source_file.map(git_candidate_state).unwrap_or((None, None));
    CandidateProvenance {
        content_sha256: stable_digest(code),
        source_file: source_file.map(ToOwned::to_owned),
        source_bytes: Some(code.len()),
        git_commit,
        git_dirty,
    }
}

#[cfg(test)]
mod tests {
    use super::stable_digest;

    #[test]
    fn source_digest_preserves_standard_sha256_vectors() {
        assert_eq!(
            stable_digest(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            stable_digest("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            stable_digest(&"a".repeat(1_000_000)),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }
}
