//! `t-malformed-pointers.sh`.

use crate::harness::{Repo, Test};

/// The largest file read as a possible pointer, upstream's
/// `blobSizeCutoff`.
const MAX_POINTER_SIZE: usize = 1024;

/// `len` bytes of base64 text, like `lfstest-genrandom --base64`.
fn base64_text(len: usize) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    (0..len)
        .map(|i| ALPHABET[(i * 7 + i / 64) % 64] as char)
        .collect()
}

/// The remote repository `name`, cloned, with `*.dat` tracked.
fn tracked<'a>(t: &'a Test, name: &str) -> Repo<'a> {
    let repo = t.remote_and_clone(name);
    repo.lfs(["track", "*.dat"]).ok();
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    repo
}

/// Add `paths` as they are, not as pointers.
fn add_unfiltered(repo: &Repo, paths: &[&str]) {
    repo.command("git")
        .args([
            "-c",
            "filter.lfs.process=",
            "-c",
            "filter.lfs.clean=cat",
            "-c",
            "filter.lfs.required=false",
            "add",
        ])
        .args(paths)
        .run()
        .ok();
}

#[test]
fn malformed_pointers() {
    let t = Test::new();
    let name = "malformed-pointers";
    let repo = tracked(&t, name);
    // Smaller than, the same as, and larger than the buffer pointers are
    // read with (upstream's issue 1729), and much larger than a pipe's
    // capacity (upstream's PR 1922).
    let files = [
        ("malformed_small.dat", MAX_POINTER_SIZE - 1),
        ("malformed_exact.dat", MAX_POINTER_SIZE),
        ("malformed_large.dat", MAX_POINTER_SIZE + 1),
        ("malformed_xxl.dat", 65536 * 16),
    ];
    for (path, size) in files {
        repo.write(path, base64_text(size));
    }
    let paths: Vec<&str> = files.iter().map(|(p, _)| *p).collect();
    add_unfiltered(&repo, &paths);
    repo.git(["commit", "-m", "add malformed pointer"]).ok();
    repo.git(["push", "origin", "main"]).ok();

    let run = t
        .repo("")
        .command("git")
        .args(["clone", &t.remote_url(name), &format!("{name}-assert")])
        .merged()
        .run()
        .ok();

    let clone = t.repo(&format!("{name}-assert"));
    for (path, size) in files {
        assert!(run.output().contains(path), "{path}\n{run}");
        assert_eq!(clone.read(path), base64_text(size), "{path}");
    }
}

#[test]
fn empty_pointers() {
    let t = Test::new();
    let name = "empty-pointers";
    let repo = tracked(&t, name);
    repo.write("empty.dat", "");
    add_unfiltered(&repo, &["empty.dat"]);
    repo.git(["commit", "-m", "add empty pointer"]).ok();
    assert_eq!(repo.blob(":0", "empty.dat").as_deref(), Some(""));
    repo.git(["push", "origin", "main"]).ok();

    let run = t
        .repo("")
        .command("git")
        .args(["clone", &t.remote_url(name), &format!("{name}-assert")])
        .merged()
        .run()
        .ok()
        .lacks("empty.dat");

    let clone = t.repo(&format!("{name}-assert"));
    assert_eq!(clone.read("empty.dat"), "", "{run}");
    assert_eq!(clone.blob(":0", "empty.dat").as_deref(), Some(""));
}
