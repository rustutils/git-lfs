//! `t-alternates.sh`.
//!
//! Each repository's objects are in another clone, named as a Git
//! alternate, so fetch has nothing to download. A stale alternate is a
//! clone without its LFS objects.

use std::path::PathBuf;

use crate::harness::{Repo, Run, Test};

const BATCH: &str = "sending batch of size 1";

/// The remote repository `name` with `a.txt` pushed, with its clone's
/// local objects removed, and a clone in `{name}_alternate`, and in
/// `{name}_alternate_stale` without objects if `stale`. Returns the first
/// clone and the alternates' object directories, the good one first.
fn with_alternates<'a>(t: &'a Test, name: &str, stale: bool) -> (Repo<'a>, Vec<PathBuf>) {
    let repo = t.remote_with_file(name, "a.txt");
    let mut alternates = Vec::new();
    for (suffix, wanted) in [("_alternate", true), ("_alternate_stale", stale)] {
        if !wanted {
            continue;
        }
        let dir = format!("{name}{suffix}");
        let clone = t.clone(name, &dir);
        if suffix.ends_with("stale") {
            clone.remove_local_objects();
        }
        alternates.push(clone.path().join(".git/objects"));
    }
    repo.remove_local_objects();
    (repo, alternates)
}

/// Run `git lfs fetch origin main` in `repo`, traced, with `env` set.
fn fetch(repo: &Repo, env: &[(&str, String)]) -> Run {
    let mut cmd = repo
        .lfs_command()
        .args(["fetch", "origin", "main"])
        .env("GIT_TRACE", "1")
        .merged();
    for (key, value) in env {
        cmd = cmd.env(key, value);
    }
    cmd.run().ok()
}

/// Write `lines` to `repo`'s `.git/objects/info/alternates`.
fn write_alternates(repo: &Repo, lines: &[String]) {
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    repo.write(".git/objects/info/alternates", text);
}

fn display(path: &std::path::Path) -> String {
    path.display().to_string()
}

#[test]
fn alternates_single() {
    let t = Test::new();
    let (repo, alternates) = with_alternates(&t, "alternates-single-alternate", false);
    write_alternates(&repo, &[display(&alternates[0])]);

    assert_eq!(fetch(&repo, &[]).count(BATCH), 0);
}

#[test]
fn alternates_multiple() {
    let t = Test::new();
    let (repo, alternates) = with_alternates(&t, "alternates-multiple-alternates", true);
    write_alternates(&repo, &[display(&alternates[0]), display(&alternates[1])]);

    assert_eq!(fetch(&repo, &[]).count(BATCH), 0);
}

/// An object linked from an alternate is the alternate's file, so it keeps
/// its mode there, as in upstream, whatever `core.sharedRepository` says.
#[cfg(unix)]
#[test]
fn alternates_object_keeps_its_mode() {
    use std::os::unix::fs::PermissionsExt;

    let t = Test::new();
    let (repo, alternates) = with_alternates(&t, "alternates-object-mode", false);
    write_alternates(&repo, &[display(&alternates[0])]);
    repo.git(["config", "core.sharedRepository", "group"]).ok();
    let hex = crate::harness::oid("a.txt\n");
    let object = alternates[0]
        .with_file_name("lfs")
        .join("objects")
        .join(&hex[0..2])
        .join(&hex[2..4])
        .join(&hex);
    std::fs::set_permissions(&object, std::fs::Permissions::from_mode(0o400)).unwrap();

    assert_eq!(fetch(&repo, &[]).count(BATCH), 0);

    assert!(repo.local_object_path(&hex).is_file());
    let mode = std::fs::metadata(&object).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o400, "{mode:o}");
}

/// A commented-out alternate isn't used, so the object is downloaded.
#[test]
fn alternates_commented() {
    let t = Test::new();
    let (repo, alternates) = with_alternates(&t, "alternates-commented-alternate", false);
    write_alternates(&repo, &[format!("# {}", display(&alternates[0]))]);

    assert_eq!(fetch(&repo, &[]).count(BATCH), 1);
}

#[test]
fn alternates_quoted() {
    let t = Test::new();
    let (repo, alternates) = with_alternates(&t, "alternates-quoted-alternate", false);
    write_alternates(&repo, &[format!("\"{}\"", display(&alternates[0]))]);

    assert_eq!(fetch(&repo, &[]).count(BATCH), 0);
}

/// Check that with `GIT_ALTERNATE_OBJECT_DIRECTORIES` set to `dirs`,
/// `repo`, emptied of Git objects, fetches nothing and can push.
#[track_caller]
fn assert_environment_alternates(repo: &Repo, dirs: &[PathBuf]) {
    let objects = repo.path().join(".git/objects");
    for entry in std::fs::read_dir(&objects).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            std::fs::remove_dir_all(&path).unwrap();
        } else {
            std::fs::remove_file(&path).unwrap();
        }
    }
    repo.git(["init"]).ok();
    let value = std::env::join_paths(dirs).unwrap();
    let value = value.to_string_lossy().into_owned();
    let env = [("GIT_ALTERNATE_OBJECT_DIRECTORIES", value.clone())];

    assert_eq!(fetch(repo, &env).count(BATCH), 0);

    let url = repo
        .git(["config", "remote.origin.url"])
        .ok()
        .stdout()
        .trim_end()
        .to_owned();
    repo.lfs_command()
        .args(["push", &url, "main"])
        .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", &value)
        .run()
        .ok();
}

#[test]
fn alternates_os_environment_single() {
    let t = Test::new();
    let (repo, alternates) = with_alternates(&t, "alternates-environment-single-alternate", false);
    assert_environment_alternates(&repo, &alternates);
}

/// The stale alternate comes first.
#[test]
fn alternates_os_environment_multiple() {
    let t = Test::new();
    let (repo, alternates) =
        with_alternates(&t, "alternates-environment-multiple-alternates", true);
    let dirs = [alternates[1].clone(), alternates[0].clone()];
    assert_environment_alternates(&repo, &dirs);
}

/// An object that is only in an alternate is pushed, with its branch and by its
/// ID. Upstream reports it missing.
#[test]
fn alternates_push() {
    let t = Test::new();
    for (name, by_id) in [
        ("alternates-push-branch", false),
        ("alternates-push-object-id", true),
    ] {
        let (repo, alternates) = with_alternates(&t, name, false);
        write_alternates(&repo, &[display(&alternates[0])]);
        let oid = crate::harness::oid("a.txt\n");
        repo.refute_local_object(&oid);

        let other = format!("{name}-other");
        t.remote(&other);
        repo.git(["remote", "add", "other", &t.remote_url(&other)])
            .ok();
        if by_id {
            repo.lfs(["push", "--object-id", "other", &oid]).ok();
        } else {
            repo.git(["push", "other", "main"]).ok();
        }
        t.assert_server_objects(&other, &[&oid], &[]);
    }
}

/// A quoted alternate with octal escapes, as Git quotes a path that isn't
/// ASCII, is unquoted, as in upstream.
#[test]
fn alternates_quoted_with_octal_escapes() {
    let t = Test::new();
    let (repo, alternates) = with_alternates(&t, "alternates-octal-caf\u{e9}", false);
    let quoted: String = display(&alternates[0])
        .bytes()
        .map(|b| {
            if b.is_ascii() {
                char::from(b).to_string()
            } else {
                format!("\\{b:03o}")
            }
        })
        .collect();
    assert!(quoted.contains("\\303\\251"), "{quoted}");
    write_alternates(&repo, &[format!("\"{quoted}\"")]);

    assert_eq!(fetch(&repo, &[]).count(BATCH), 0);
}

/// A quoted alternate that can't be unquoted is skipped, as in upstream, so the
/// object is downloaded.
#[test]
fn alternates_quoted_badly() {
    let t = Test::new();
    let (repo, alternates) = with_alternates(&t, "alternates-bad-quote", false);
    write_alternates(&repo, &[format!("\"{}\\q\"", display(&alternates[0]))]);

    assert_eq!(fetch(&repo, &[]).count(BATCH), 1);
}
