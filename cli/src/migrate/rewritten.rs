//! What a rewrite does once the new commits exist: move the local refs
//! and tags to them, and write the `--object-map` file.

use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use git_lfs_git::CommandError;

use super::{MigrateError, Step};
use crate::error::{FileAction, FileError};

/// Map each rewritten commit's old SHA to its new one.
///
/// Pairs the `:<mark> <sha>` lines of fast-import's marks file with
/// `commit_marks`.
fn read_oid_map(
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

/// Move the local refs on rewritten commits, and return the map from
/// each old commit to its new one.
///
/// fast-import only updates the refs that were walked. The others that
/// pointed at a rewritten commit are moved here, as upstream does. A
/// marks file that can't be read is an error: without it there's no
/// telling which refs to move.
pub(super) fn move_refs(
    cwd: &Path,
    marks_path: &Path,
    commit_marks: &[(u32, String)],
) -> Result<HashMap<String, String>, MigrateError> {
    let oid_map = read_oid_map(marks_path, commit_marks).map_err(MigrateError::Marks)?;
    if !oid_map.is_empty() {
        update_local_refs(cwd, &oid_map)?;
    }
    super::step_done("Updating refs");
    Ok(oid_map)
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
        .map_err(|e| MigrateError::ObjectMap(FileError::new(FileAction::Create, path, e)))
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
fn update_local_refs(cwd: &Path, oid_map: &HashMap<String, String>) -> Result<(), MigrateError> {
    let mut list = Command::new("git");
    list.arg("-C").arg(cwd).args([
        "for-each-ref",
        "--format=%(objectname) %(objecttype) %(refname)",
        "refs/heads/",
        "refs/tags/",
    ]);
    let out = list
        .output()
        .map_err(|e| MigrateError::spawn(Step::ListRefs, &list, e))?;
    if !out.status.success() {
        return Err(MigrateError::output(Step::ListRefs, &list, &out));
    }
    let mut failed: Vec<(String, MigrateError)> = Vec::new();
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
                    failed.push((refname.into_owned(), e));
                    continue;
                }
            },
        };
        let mut update = Command::new("git");
        update
            .arg("-C")
            .arg(cwd)
            .arg("update-ref")
            .arg(&name)
            .args([&new_sha, sha]);
        let step = || Step::MoveRef(refname.clone().into_owned());
        let moved = update
            .output()
            .map_err(|e| MigrateError::spawn(step(), &update, e))?;
        if !moved.status.success() {
            failed.push((
                refname.clone().into_owned(),
                MigrateError::output(step(), &update, &moved),
            ));
        }
    }
    let mut failed = failed.into_iter();
    if let Some((first, source)) = failed.next() {
        let mut refs = vec![first];
        refs.extend(failed.map(|(name, _)| name));
        return Err(MigrateError::MoveRefs {
            refs,
            source: Box::new(source),
        });
    }
    Ok(())
}

/// Write a copy of the tag object `id` that points at the rewritten
/// commit, and return its ID.
///
/// `None` if what it points at wasn't rewritten. A tag of a tag is
/// followed down. `done` remembers each tag, so one that several refs or
/// tags share is written once.
fn rewrite_tag(
    cwd: &Path,
    id: &str,
    oid_map: &HashMap<String, String>,
    done: &mut HashMap<String, Option<String>>,
) -> Result<Option<String>, MigrateError> {
    if let Some(known) = done.get(id) {
        return Ok(known.clone());
    }
    let mut cat_file = Command::new("git");
    cat_file.arg("-C").arg(cwd).args(["cat-file", "tag", id]);
    let read_tag = || Step::ReadTag(id.to_owned());
    let out = cat_file
        .output()
        .map_err(|e| MigrateError::spawn(read_tag(), &cat_file, e))?;
    if !out.status.success() {
        return Err(MigrateError::output(read_tag(), &cat_file, &out));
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
        return Err(MigrateError::TagNoTarget { id: id.to_owned() });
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
    let mut hash_object = Command::new("git");
    hash_object
        .arg("-C")
        .arg(cwd)
        .args(["hash-object", "-t", "tag", "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let write_tag = || Step::WriteTag(id.to_owned());
    let mut child = hash_object
        .spawn()
        .map_err(|e| MigrateError::spawn(write_tag(), &hash_object, e))?;
    let io_error = |e| MigrateError::Step {
        step: write_tag(),
        source: CommandError::io(&hash_object, e),
    };
    {
        let mut stdin = child.stdin.take().expect("piped");
        stdin.write_all(&rewritten).map_err(io_error)?;
    }
    let out = child.wait_with_output().map_err(io_error)?;
    if !out.status.success() {
        return Err(MigrateError::output(write_tag(), &hash_object, &out));
    }
    let new_id = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    done.insert(id.to_owned(), Some(new_id.clone()));
    Ok(Some(new_id))
}
