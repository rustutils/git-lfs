//! Sizes of a kilobyte and more, which the shell suites don't cover: their
//! files are all smaller.
//!
//! Like upstream, sizes are printed in powers of 1000, and read in powers
//! of 1000 for `kb`, `mb`, and so on, and of 1024 for `kib`, `mib`, and
//! so on.

use crate::harness::{Repo, Run, Test};

/// The files of [`repo`], with their sizes.
const FILES: [(&str, usize); 4] = [
    ("a.dat", 2500),
    ("b.bin", 1_500_000),
    ("c.txt", 12_345),
    ("d.tiny", 999),
];

/// A repository with [`FILES`] committed, as plain files.
fn repo(t: &Test) -> Repo<'_> {
    let repo = t.init("sizes");
    for (name, size) in FILES {
        repo.write(name, vec![b'x'; size]);
    }
    repo.git(["add", "."]).ok();
    repo.git(["commit", "-m", "add files"]).ok();
    repo
}

/// The rows of a `migrate info` table: its lines with a tab, with each
/// column trimmed.
fn rows(run: &Run) -> Vec<Vec<String>> {
    let stdout = run.stdout();
    let rows = stdout.lines().filter(|line| line.contains('\t'));
    rows.map(|row| row.split('\t').map(|c| c.trim().to_owned()).collect())
        .collect()
}

/// The first two columns of each row of `git lfs migrate info` with
/// `args`.
fn info(repo: &Repo<'_>, args: &[&str]) -> Vec<(String, String)> {
    let run = repo
        .lfs(["migrate", "info", "--everything"].iter().chain(args))
        .ok();
    let pair = |row: Vec<String>| (row[0].clone(), row[1].clone());
    rows(&run).into_iter().map(pair).collect()
}

fn pairs(rows: &[(&str, &str)]) -> Vec<(String, String)> {
    let owned = |&(a, b): &(&str, &str)| (a.to_owned(), b.to_owned());
    rows.iter().map(owned).collect()
}

#[test]
fn ls_files_size_is_in_powers_of_1000() {
    let t = Test::new();
    let repo = repo(&t);
    repo.lfs(["track", "*"]).ok();
    repo.git(["add", "--renormalize", "."]).ok();
    let run = repo.lfs(["ls-files", "--size"]).ok();
    for (name, size) in [
        ("a.dat", "2.5 KB"),
        ("b.bin", "1.5 MB"),
        ("c.txt", "12 KB"),
        ("d.tiny", "999 B"),
    ] {
        let line = format!("* {name} ({size})");
        assert!(run.stdout().contains(&line), "no {line:?}\n{run}");
    }
}

#[test]
fn migrate_info_sizes_are_in_powers_of_1000() {
    let t = Test::new();
    let repo = repo(&t);
    assert_eq!(
        info(&repo, &[]),
        pairs(&[
            ("*.bin", "1.5 MB"),
            ("*.txt", "12 KB"),
            ("*.dat", "2.5 KB"),
            ("*.tiny", "999 B"),
        ])
    );
}

#[test]
fn migrate_info_unit_takes_both_kinds_of_unit() {
    let t = Test::new();
    let repo = repo(&t);
    assert_eq!(
        info(&repo, &["--unit=kb"]),
        pairs(&[
            ("*.bin", "1500"),
            ("*.txt", "12"),
            ("*.dat", "2.5"),
            ("*.tiny", "1.0"),
        ])
    );
    assert_eq!(
        info(&repo, &["--unit=KiB"]),
        pairs(&[
            ("*.bin", "1465"),
            ("*.txt", "12"),
            ("*.dat", "2.4"),
            ("*.tiny", "1.0"),
        ])
    );
}

/// `a.dat` has 2500 bytes: more than 2.45 kb, which is 2450, and less than
/// 2.45 kib, which is 2508.
#[test]
fn migrate_above_takes_both_kinds_of_unit() {
    let t = Test::new();
    let repo = repo(&t);
    let larger = |above: &str| -> Vec<String> {
        let rows = info(&repo, &[above]);
        rows.into_iter().map(|(pattern, _)| pattern).collect()
    };
    assert_eq!(larger("--above=2.45kb"), ["*.bin", "*.txt", "*.dat"]);
    assert_eq!(larger("--above=2.45 KB"), ["*.bin", "*.txt", "*.dat"]);
    assert_eq!(larger("--above=2.45kib"), ["*.bin", "*.txt"]);
    assert_eq!(larger("--above=1,000"), ["*.bin", "*.txt", "*.dat"]);
    assert_eq!(larger("--above=13000b"), ["*.bin"]);
}

#[test]
fn migrate_rejects_an_unknown_unit() {
    let t = Test::new();
    let repo = repo(&t);
    for (args, message) in [
        (
            &["info", "--above=1k"][..],
            "cannot parse --above=<n>: unknown unit: \"k\"",
        ),
        (
            &["info", "--unit=k"],
            "cannot parse --unit=<unit>: unknown unit: \"k\"",
        ),
        (
            &["import", "--above=1k"],
            "Cannot parse --above=<n>: unknown unit: \"k\"",
        ),
    ] {
        let run = repo
            .lfs(["migrate"].iter().chain(args).chain(&["--everything"]))
            .has(message);
        assert_eq!(run.code(), Some(2), "{run}");
    }
}

/// The progress line of a transfer shows its size the same way.
#[test]
fn transfer_progress_size_is_in_powers_of_1000() {
    let t = Test::new();
    let name = "sizes-progress";
    let repo = t.remote_and_clone(name);
    repo.lfs(["track", "*.dat"]).ok();
    repo.write("a.dat", vec![b'a'; 2500]);
    repo.write("b.dat", vec![b'b'; 12_345]);
    repo.git(["add", "."]).ok();
    repo.git(["commit", "-m", "add files"]).ok();
    repo.git(["push", "origin", "main"])
        .ok()
        .has("Uploading LFS objects: 100% (2/2), 15 KB");

    let clone = t.clone_skip_smudge(name, "clone");
    clone
        .lfs(["fetch"])
        .ok()
        .has("Downloading LFS objects: 100% (2/2), 15 KB");
    clone
        .lfs(["checkout"])
        .ok()
        .has("Checking out LFS objects: 100% (2/2), 15 KB");
}
