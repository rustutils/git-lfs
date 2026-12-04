//! What a rewrite does once the new commits exist: move the local refs
//! and tags to them, and write the `--object-map` file.

use std::collections::HashMap;
use std::io::Write;
use std::path::Path;

use super::MigrateError;

/// Map each rewritten commit's old SHA to its new one.
///
/// Pairs the `:<mark> <sha>` lines of fast-import's marks file with
/// `commit_marks`.
pub(super) fn read_oid_map(
    marks_path: &Path,
    commit_marks: &[(u32, String)],
) -> std::io::Result<HashMap<String, String>> {
    let raw = std::fs::read_to_string(marks_path)?;
    let mut mark_to_new: HashMap<u32, String> = HashMap::new();
    for line in raw.lines() {
        let Some(rest) = line.strip_prefix(':') else {
            continue;
        };
        let Some((mark, sha)) = rest.split_once(' ') else {
            continue;
        };
        let Ok(m) = mark.parse::<u32>() else {
            continue;
        };
        mark_to_new.insert(m, sha.trim().to_owned());
    }
    let mut map = HashMap::new();
    for (mark, old_oid) in commit_marks {
        if let Some(new_oid) = mark_to_new.get(mark) {
            map.insert(old_oid.clone(), new_oid.clone());
        }
    }
    Ok(map)
}

/// The error for a marks file from `git fast-import` that can't be read.
///
/// Without it there's no telling which refs to move, so the migration
/// stops rather than leave them behind.
pub(super) fn marks_error(e: std::io::Error) -> MigrateError {
    MigrateError::Other(format!("could not read the marks of git fast-import: {e}"))
}

/// Create the `--object-map` file, if one is asked for.
///
/// It's created before the rewrite, so a path that can't be written
/// stops the migration before any history changes. Like upstream, a file
/// that's already there is an error.
pub(super) fn create_object_map(
    path: Option<&Path>,
) -> Result<Option<std::fs::File>, MigrateError> {
    let Some(path) = path else {
        return Ok(None);
    };
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map(Some)
        .map_err(|e| MigrateError::Other(format!("could not create object map file: {e}")))
}

/// Write the `--object-map` file: an `old,new` line per rewritten
/// commit, in stream order.
pub(super) fn write_object_map(
    out: &mut std::fs::File,
    oid_map: &HashMap<String, String>,
    commit_marks: &[(u32, String)],
) -> std::io::Result<()> {
    for (_, old_oid) in commit_marks {
        if let Some(new_oid) = oid_map.get(old_oid) {
            writeln!(out, "{old_oid},{new_oid}")?;
        }
    }
    Ok(())
}

/// Move each branch and tag whose commit was rewritten to the new one.
///
/// An annotated tag gets a new tag object with the same name, tagger and
/// message, as upstream writes. Every ref is tried. If any can't be
/// moved, the error names them.
pub(super) fn update_local_refs(
    cwd: &Path,
    oid_map: &HashMap<String, String>,
) -> Result<(), MigrateError> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args([
            "for-each-ref",
            "--format=%(objectname) %(objecttype) %(refname)",
            "refs/heads/",
            "refs/tags/",
        ])
        .output()
        .map_err(MigrateError::Io)?;
    if !out.status.success() {
        return Err(MigrateError::Other(format!(
            "git for-each-ref failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let mut failed: Vec<String> = Vec::new();
    let mut tags: HashMap<String, Option<String>> = HashMap::new();
    for line in out.stdout.split(|&b| b == b'\n') {
        // The name keeps its bytes, even if they aren't UTF-8, so the
        // ref moved is the one listed.
        let mut fields = line.splitn(3, |&b| b == b' ');
        let (Some(sha), Some(kind), Some(name)) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        let (Ok(sha), Ok(kind)) = (std::str::from_utf8(sha), std::str::from_utf8(kind)) else {
            continue;
        };
        let name = crate::ref_args::from_bytes(name);
        let refname = name.to_string_lossy();
        let new_sha = match oid_map.get(sha) {
            Some(new) => new.clone(),
            None if kind != "tag" => continue,
            None => match rewrite_tag(cwd, sha, oid_map, &mut tags) {
                Ok(Some(new)) => new,
                Ok(None) => continue,
                Err(e) => {
                    failed.push(format!("{refname}: {e}"));
                    continue;
                }
            },
        };
        let moved = std::process::Command::new("git")
            .arg("-C")
            .arg(cwd)
            .arg("update-ref")
            .arg(&name)
            .args([&new_sha, sha])
            .output()
            .map_err(MigrateError::Io)?;
        if !moved.status.success() {
            failed.push(format!(
                "{refname}: {}",
                String::from_utf8_lossy(&moved.stderr).trim()
            ));
        }
    }
    if !failed.is_empty() {
        return Err(MigrateError::Other(format!(
            "could not move every ref to its rewritten commit:\n{}",
            failed.join("\n")
        )));
    }
    Ok(())
}

/// Write a copy of the tag object `id` that points at the rewritten
/// commit, and return its ID.
///
/// `None` if what it points at wasn't rewritten. A tag of a tag is followed down. `done` remembers each tag,
/// so one that several refs or tags share is written once.
fn rewrite_tag(
    cwd: &Path,
    id: &str,
    oid_map: &HashMap<String, String>,
    done: &mut HashMap<String, Option<String>>,
) -> Result<Option<String>, MigrateError> {
    if let Some(known) = done.get(id) {
        return Ok(known.clone());
    }
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(cwd)
            .args(args)
            .output()
    };
    let out = git(&["cat-file", "tag", id]).map_err(MigrateError::Io)?;
    if !out.status.success() {
        return Err(MigrateError::Other(format!(
            "could not read tag {id}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    // The headers are ASCII, and the message needn't be UTF-8.
    let body = out.stdout;
    let header_end = body
        .windows(2)
        .position(|w| w == b"\n\n")
        .unwrap_or(body.len());
    let headers = String::from_utf8_lossy(&body[..header_end]);
    let field = |name: &str| {
        headers
            .lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix(' '))
    };
    let (Some(target), Some(kind)) = (field("object"), field("type")) else {
        return Err(MigrateError::Other(format!("tag {id} has no target")));
    };
    let new_target = match kind {
        "commit" => oid_map.get(target).cloned(),
        "tag" => rewrite_tag(cwd, target, oid_map, done)?,
        _ => None,
    };
    let Some(new_target) = new_target else {
        done.insert(id.to_owned(), None);
        return Ok(None);
    };

    // The first line is `object <id>`. The rest is kept as it is.
    let first_line_end = body.iter().position(|b| *b == b'\n').unwrap_or(body.len());
    let mut rewritten = format!("object {new_target}").into_bytes();
    rewritten.extend_from_slice(&body[first_line_end..]);
    let mut child = std::process::Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["hash-object", "-t", "tag", "-w", "--stdin"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(MigrateError::Io)?;
    {
        use std::io::Write;
        let mut stdin = child.stdin.take().expect("piped");
        stdin.write_all(&rewritten).map_err(MigrateError::Io)?;
    }
    let out = child.wait_with_output().map_err(MigrateError::Io)?;
    if !out.status.success() {
        return Err(MigrateError::Other(format!(
            "could not rewrite tag {id}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let new_id = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    done.insert(id.to_owned(), Some(new_id.clone()));
    Ok(Some(new_id))
}
