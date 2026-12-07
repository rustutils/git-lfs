//! `t-clean.sh`.

use crate::harness::{Repo, Run, Test, oid, pointer, sized};

/// Upstream's largest pointer, the read buffer size the shell tests get
/// from `lfstest-getlimit --max-pointer-size`.
const MAX_POINTER_SIZE: usize = 1024;

/// Run `git lfs clean` with `args` in `repo`, with `stdin`.
fn clean(repo: &Repo, args: &[&str], stdin: impl Into<Vec<u8>>) -> Run {
    repo.lfs_command()
        .args(["clean"])
        .args(args)
        .stdin(stdin)
        .run()
        .ok()
}

/// Check that cleaning `contents`, which looks like a pointer but isn't
/// one, gives a pointer to it.
#[track_caller]
fn assert_cleans_to_pointer(repo: &Repo, contents: &str) {
    let run = clean(repo, &[], contents);
    assert_eq!(run.stdout(), pointer(&oid(contents), contents.len()));
}

const WHATEVER_OID: &str = "cd293be6cea034bd45a0352775a219ef5dc7825ce55d1f7dae9762d80ce64411";

#[test]
fn clean_simple_file() {
    let t = Test::new();
    let repo = t.init("simple");

    let run = clean(&repo, &[], "whatever\n");

    assert_eq!(run.stdout(), pointer(WHATEVER_OID, 9));
    repo.assert_local_object(WHATEVER_OID, 9);
}

#[test]
fn clean_a_pointer() {
    let t = Test::new();
    let repo = t.init("pointer");

    let run = clean(&repo, &[], pointer(WHATEVER_OID, 9));

    assert_eq!(run.stdout(), pointer(WHATEVER_OID, 9));
    // Nothing is stored.
    let objects = repo.git_dir().join("lfs/objects");
    assert!(!objects.exists(), "{}", objects.display());
}

/// Outside a repository, clean fails and says so, without writing a
/// pointer.
#[test]
fn clean_outside_git_repository() {
    let t = Test::new();

    let run = t
        .repo("")
        .lfs_command()
        .args(["clean"])
        .stdin("x")
        .run()
        .fails();

    assert_eq!(run.stdout(), "", "{run}");
    assert!(run.stderr().contains("not a git repository"), "{run}");
}

#[test]
fn clean_pseudo_pointer() {
    let t = Test::new();
    let repo = t.init("pseudo");
    let contents = "version https://git-lfs.github.com/spec/v1
oid sha256:7cd8be1d2cd0dd22cd9d229bb6b5785009a05e8b39d405615d882caac56562b5
size 9999

This is my test pointer.  There are many like it, but this one is mine.";

    assert_cleans_to_pointer(&repo, contents);
}

/// The pointer-like start is followed by more than a read buffer of
/// newlines (upstream's PR 271).
#[test]
fn clean_pseudo_pointer_with_extra_data() {
    let t = Test::new();
    let repo = t.init("extra-data");
    let contents = format!(
        "version https://git-lfs.github.com/spec/v1
oid sha256:7cd8be1d2cd0dd22cd9d229bb6b5785009a05e8b39d405615d882caac56562b5
size 9999
{}
This is my test pointer.  There are many like it, but this one is mine.",
        "\n".repeat(MAX_POINTER_SIZE)
    );

    assert_cleans_to_pointer(&repo, &contents);
}

#[test]
fn clean_with_pointer_extension() {
    let t = Test::new();
    let repo = t.init("pointer-extension");
    let log = repo.case_inverter_extension();
    let contents = "abc\ndef";
    let inverted = "ABC\nDEF";

    let run = clean(&repo, &["--", "dir1/abc.dat"], contents);

    repo.assert_local_object(&oid(inverted), 7);
    assert_eq!(
        run.stdout(),
        format!(
            "version https://git-lfs.github.com/spec/v1\n\
             ext-0-caseinverter sha256:{}\n\
             oid sha256:{}\n\
             size 7\n",
            oid(contents),
            oid(inverted)
        )
    );
    let log = std::fs::read_to_string(log).unwrap();
    assert!(log.contains("clean: dir1/abc.dat"), "{log}");
}

/// Input as large as a read buffer, and larger (upstream's issue 2487).
#[test]
fn clean_stdin() {
    let t = Test::new();
    let repo = t.init("clean-over-stdin");

    for size in [MAX_POINTER_SIZE, MAX_POINTER_SIZE * 2] {
        let contents = sized("clean-over-stdin", size);
        let run = clean(&repo, &[], contents.as_str());
        assert_eq!(run.stdout(), pointer(&oid(&contents), size), "{size}");
    }
}

/// The file on disk is smaller than what Git passes in, and smaller than a
/// read buffer (upstream's PR 6011).
#[test]
fn clean_ignore_file_size_on_disk_when_cleaning() {
    let t = Test::new();
    let repo = t.init("clean-ignore-file-size");
    let contents = vec![0u8; MAX_POINTER_SIZE * 2];
    repo.write("large.dat", "");

    let run = repo
        .lfs_command()
        .args(["clean", "--", "large.dat"])
        .stdin(contents.clone())
        .merged()
        .run()
        .ok();

    assert_eq!(run.stdout(), pointer(&oid(&contents), contents.len()));
}

/// A clean that can't store the object prints the error in the CLI's
/// shape: what failed, the trace down to the system error, and a hint.
#[cfg(unix)]
#[test]
fn clean_unwritable_store_reports_trace_and_hint() {
    use std::os::unix::fs::PermissionsExt;
    let t = Test::new();
    if t.is_root() {
        return;
    }
    let repo = t.init("clean-unwritable");
    let objects = repo.git_dir().join("lfs/objects");
    std::fs::create_dir_all(&objects).unwrap();
    std::fs::set_permissions(&objects, std::fs::Permissions::from_mode(0o555)).unwrap();
    let run = repo
        .lfs_command()
        .args(["clean", "b.bin"])
        .stdin("b\n")
        .run();
    std::fs::set_permissions(&objects, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(run.code(), Some(2), "{run}");
    let stderr = run.stderr();
    let lines: Vec<&str> = stderr.lines().collect();
    assert_eq!(lines.len(), 6, "{run}");
    assert_eq!(lines[0], "can't clean b.bin", "{run}");
    assert_eq!(
        lines[1],
        format!("  -> can't store object {}", oid("b\n")),
        "{run}"
    );
    let dir = objects.join(&oid("b\n")[..2]).join(&oid("b\n")[2..4]);
    assert_eq!(
        lines[2],
        format!("  -> creating directory {}", dir.display()),
        "{run}"
    );
    assert!(lines[3].starts_with("  -> Permission denied"), "{run}");
    assert_eq!(lines[4], "", "{run}");
    assert_eq!(
        lines[5], "hint: check that you can create that directory, and who owns it",
        "{run}"
    );
}

/// A clean whose extension has nowhere to put its output says which
/// temporary file it couldn't create.
#[cfg(unix)]
#[test]
fn clean_with_an_extension_and_an_unwritable_tmp_dir_says_why() {
    use std::os::unix::fs::PermissionsExt;
    let t = Test::new();
    if t.is_root() {
        return;
    }
    let repo = t.init("clean-extension-unwritable");
    repo.git(["config", "lfs.extension.copy.clean", "cat"]).ok();
    repo.git(["config", "lfs.extension.copy.smudge", "cat"])
        .ok();
    repo.git(["config", "lfs.extension.copy.priority", "0"])
        .ok();
    let tmp = repo.git_dir().join("lfs/tmp");
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o555)).unwrap();
    let run = repo
        .lfs_command()
        .args(["clean", "b.bin"])
        .stdin("b\n")
        .run();
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(run.code(), Some(2), "{run}");
    let stderr = run.stderr();
    let lines: Vec<&str> = stderr.lines().collect();
    assert_eq!(lines.len(), 6, "{run}");
    assert_eq!(lines[0], "can't clean b.bin", "{run}");
    assert_eq!(lines[1], "  -> can't run the clean extensions", "{run}");
    assert_eq!(
        lines[2],
        format!("  -> creating a temporary file in {}", tmp.display()),
        "{run}"
    );
    assert!(lines[3].starts_with("  -> Permission denied"), "{run}");
    assert_eq!(
        lines[5], "hint: check that you can write to that file's directory, and who owns it",
        "{run}"
    );
}

/// With a character device such as `/dev/null` on stdin, `clean`
/// exits 1 without output, before it installs the hooks.
#[test]
fn clean_refuses_a_character_device_on_stdin() {
    let t = Test::new();
    let repo = t.init("clean-null-stdin");
    let run = repo.lfs_command().args(["clean"]).null_stdin().run();
    assert_eq!(run.code(), Some(1), "{run}");
    assert_eq!(run.stdout(), "", "{run}");
    assert_eq!(
        run.stderr(),
        "Cannot read from STDIN: This command should be run by the Git 'clean' filter\n"
    );
    assert!(!repo.git_dir().join("hooks/pre-push").exists());
}
