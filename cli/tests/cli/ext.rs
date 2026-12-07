//! `t-ext.sh`.

use crate::harness::Test;

fn expected(name: &str, priority: u32) -> String {
    format!(
        "Extension: {name}\n    clean = {name}-clean %f\n    smudge = {name}-smudge %f\n    priority = {priority}\n"
    )
}

#[test]
fn ext() {
    let t = Test::new();
    let repo = t.init("ext");
    for (priority, name) in ["foo", "bar", "baz"].into_iter().enumerate() {
        for (key, value) in [
            ("clean", format!("{name}-clean %f")),
            ("smudge", format!("{name}-smudge %f")),
            ("priority", priority.to_string()),
        ] {
            repo.git(["config", &format!("lfs.extension.{name}.{key}"), &value])
                .ok();
        }
    }
    let (foo, bar, baz) = (expected("foo", 0), expected("bar", 1), expected("baz", 2));
    let all = format!("{foo}{bar}{baz}");

    for (args, want) in [
        (&["ext", "list", "foo"][..], foo.clone()),
        (&["ext", "list", "bar"], bar.clone()),
        (&["ext", "list", "baz"], baz),
        (&["ext", "list", "foo", "bar"], format!("{foo}{bar}")),
        (&["ext", "list"], all.clone()),
        (&["ext"], all),
    ] {
        assert_eq!(repo.lfs(args).ok().stdout(), want, "{args:?}");
    }
}

/// An extension gets a file name that isn't UTF-8 as it is, in place of `%f`,
/// as in upstream.
#[cfg(target_os = "linux")]
#[test]
fn extension_gets_a_file_name_that_is_not_utf8() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;

    let t = Test::new();
    let repo = t.init("ext-not-utf8");
    let seen = repo.path().with_file_name("ext-not-utf8-seen");
    let script = repo.path().with_file_name("ext-not-utf8-record");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s' \"$1\" > '{}'\ncat\n",
            seen.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let command = format!("{} %f", script.display());
    repo.git(["config", "lfs.extension.record.clean", &command])
        .ok();
    repo.git(["config", "lfs.extension.record.smudge", &command])
        .ok();
    repo.git(["config", "lfs.extension.record.priority", "0"])
        .ok();
    repo.lfs(["track", "*.dat"]).ok();
    let file = OsStr::from_bytes(b"caf\xe9.dat");
    std::fs::write(repo.path().join(file), "coffee\n").unwrap();
    repo.git([OsStr::new("add"), file]).ok();

    assert_eq!(std::fs::read(&seen).unwrap(), b"caf\xe9.dat");
}

/// A path with spaces is one argument to the extension, in place of `%f`.
#[cfg(unix)]
#[test]
fn extension_gets_a_path_with_spaces_as_one_argument() {
    use std::os::unix::fs::PermissionsExt;

    let t = Test::new();
    let repo = t.init("ext-spaces");
    let seen = repo.path().with_file_name("ext-spaces-seen");
    let script = repo.path().with_file_name("ext-spaces-record");
    // It changes the content, so the pointer names the extension.
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$#\" \"$1\" > '{}'\ntr a-z A-Z\n",
            seen.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let command = format!("{} %f", script.display());
    repo.git(["config", "lfs.extension.record.clean", &command])
        .ok();
    repo.git(["config", "lfs.extension.record.smudge", &command])
        .ok();
    repo.git(["config", "lfs.extension.record.priority", "0"])
        .ok();

    let run = repo
        .lfs_command()
        .args(["clean", "--", "a b.dat"])
        .stdin("hello\n")
        .run()
        .ok();
    assert!(run.stdout().contains("ext-0-record sha256:"), "{run}");
    assert_eq!(std::fs::read_to_string(&seen).unwrap(), "1\na b.dat\n");
}

/// `ext list` with an extension that isn't configured prints its name with
/// empty settings. Upstream prints an empty name, as NOTES.md records.
#[test]
fn ext_list_unknown_extension() {
    let t = Test::new();
    let repo = t.init("ext-list-unknown");
    let run = repo.lfs(["ext", "list", "unknown"]).ok();
    assert_eq!(
        run.stdout(),
        "Extension: unknown\n    clean = \n    smudge = \n    priority = 0\n",
        "{run}"
    );
}

/// An extension that can't start, or that exits non-zero, fails `clean`
/// and `smudge` with exit code 2, naming the extension.
#[cfg(unix)]
#[test]
fn extension_that_fails() {
    use std::os::unix::fs::PermissionsExt;

    let t = Test::new();
    let repo = t.init("ext-fails");
    let upper = repo.path().with_file_name("ext-fails-upper");
    std::fs::write(&upper, "#!/bin/sh\ntr a-z A-Z\n").unwrap();
    let fail = repo.path().with_file_name("ext-fails-exit-3");
    std::fs::write(&fail, "#!/bin/sh\ncat\nexit 3\n").unwrap();
    for script in [&upper, &fail] {
        std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let missing = repo.path().with_file_name("ext-fails-missing");
    let configure = |filter: &str, command: &std::path::Path| {
        let key = format!("lfs.extension.e.{filter}");
        repo.git(["config", &key, &command.display().to_string()])
            .ok();
    };
    repo.git(["config", "lfs.extension.e.priority", "0"]).ok();
    configure("clean", &upper);
    configure("smudge", &upper);
    let pointer = repo
        .lfs_command()
        .args(["clean", "a.dat"])
        .stdin("x\n")
        .run()
        .ok()
        .stdout();

    for (command, why) in [
        (&missing, "can't start extension \"e\""),
        (&fail, "extension \"e\" exited with code 3"),
    ] {
        configure("clean", command);
        let run = repo
            .lfs_command()
            .args(["clean", "a.dat"])
            .stdin("x\n")
            .run();
        assert_eq!(run.code(), Some(2), "{run}");
        assert!(run.stderr().contains(why), "{run}");

        configure("clean", &upper);
        configure("smudge", command);
        let run = repo
            .lfs_command()
            .args(["smudge", "a.dat"])
            .stdin(pointer.clone())
            .run();
        assert_eq!(run.code(), Some(2), "{run}");
        assert!(run.stderr().contains(why), "{run}");
    }
}

/// Any `lfs.extension.<name>.<key>` names an extension, as in upstream, so
/// `ext list` shows one with only an unknown key. A name with a dot is
/// left out, and `clean` doesn't record it in the pointer, which couldn't
/// be parsed.
#[test]
fn ext_names_from_config_keys() {
    let t = Test::new();
    let repo = t.init("ext-keys");
    repo.git(["config", "lfs.extension.foo.other", "x"]).ok();
    // It would change the content, and so be recorded, if it ran.
    repo.git(["config", "lfs.extension.a.b.clean", "tr a-z A-Z"])
        .ok();
    repo.git(["config", "lfs.extension.a.b.priority", "1"]).ok();

    assert_eq!(
        repo.lfs(["ext", "list"]).ok().stdout(),
        "Extension: foo\n    clean = \n    smudge = \n    priority = 0\n"
    );

    repo.git(["config", "--unset", "lfs.extension.foo.other"])
        .ok();
    let pointer = repo
        .lfs_command()
        .args(["clean", "a.dat"])
        .stdin("hi\n")
        .run()
        .ok()
        .stdout();
    assert!(!pointer.contains("ext-"), "{pointer}");
}

/// An extension without a clean command is skipped by `clean`. Upstream
/// tries to run the empty command and fails, as NOTES.md records.
#[test]
fn clean_skips_an_extension_without_a_command() {
    let t = Test::new();
    let repo = t.init("ext-no-command");
    repo.git(["config", "lfs.extension.foo.other", "x"]).ok();
    let pointer = repo
        .lfs_command()
        .args(["clean", "a.dat"])
        .stdin("hi\n")
        .run()
        .ok()
        .stdout();
    assert!(!pointer.contains("ext-"), "{pointer}");
}

/// An extension's name can have characters such as `-`, as in upstream.
/// `clean` records it in the pointer, and `smudge` reads that pointer back.
#[cfg(unix)]
#[test]
fn extension_name_with_a_hyphen() {
    let t = Test::new();
    let repo = t.init("ext-hyphen");
    for (key, value) in [
        ("clean", "tr a-z A-Z"),
        ("smudge", "tr A-Z a-z"),
        ("priority", "0"),
    ] {
        repo.git(["config", &format!("lfs.extension.my-ext.{key}"), value])
            .ok();
    }
    let pointer = repo
        .lfs_command()
        .args(["clean", "a.dat"])
        .stdin("hi\n")
        .run()
        .ok()
        .stdout();
    assert!(pointer.contains("\next-0-my-ext sha256:"), "{pointer}");

    let run = repo
        .lfs_command()
        .args(["pointer", "--check", "--stdin"])
        .stdin(pointer.clone())
        .run();
    assert_eq!(run.code(), Some(0), "{run}");
    let content = repo
        .lfs_command()
        .args(["smudge", "a.dat"])
        .stdin(pointer)
        .run()
        .ok()
        .stdout();
    assert_eq!(content, "hi\n");
}

/// A pointer can't record an extension name with a space, so `clean` fails
/// and names it. Upstream writes a pointer that doesn't parse.
#[cfg(unix)]
#[test]
fn clean_fails_for_an_extension_name_with_a_space() {
    let t = Test::new();
    let repo = t.init("ext-space");
    repo.git(["config", "lfs.extension.my ext.clean", "tr a-z A-Z"])
        .ok();
    let run = repo
        .lfs_command()
        .args(["clean", "a.dat"])
        .stdin("hi\n")
        .run();
    assert_eq!(run.code(), Some(2), "{run}");
    assert_eq!(run.stdout(), "", "{run}");
    assert!(run.stderr().contains("extension name \"my ext\""), "{run}");
}

/// Set `lfs.extension.<name>` in `repo`.
#[cfg(unix)]
fn configure(repo: &crate::harness::Repo, name: &str, priority: &str, clean: &str, smudge: &str) {
    for (key, value) in [("clean", clean), ("smudge", smudge), ("priority", priority)] {
        repo.git(["config", &format!("lfs.extension.{name}.{key}"), value])
            .ok();
    }
}

/// Clean `hello` in `repo`, check that smudging the pointer gives it
/// back, and return the pointer.
#[cfg(unix)]
fn clean_and_smudge_hello(repo: &crate::harness::Repo) -> String {
    let clean = repo.lfs_command().args(["clean", "a.dat"]).stdin("hello\n");
    let pointer = clean.run().ok().stdout();
    let smudge = repo
        .lfs_command()
        .args(["smudge", "a.dat"])
        .stdin(pointer.clone());
    assert_eq!(smudge.run().ok().stdout(), "hello\n");
    pointer
}

/// `clean` numbers the extensions from 0 in the order they ran, as
/// upstream does, whatever their priorities are, also above 9.
#[cfg(unix)]
#[test]
fn clean_numbers_extensions_in_order() {
    use crate::harness::oid;

    let t = Test::new();
    let repo = t.init("ext-order");
    configure(&repo, "swap", "12", "tr L X", "tr X L");
    configure(&repo, "up", "3", "tr a-z A-Z", "tr A-Z a-z");

    assert_eq!(
        clean_and_smudge_hello(&repo),
        format!(
            "version https://git-lfs.github.com/spec/v1\n\
             ext-0-up sha256:{}\n\
             ext-1-swap sha256:{}\n\
             oid sha256:{}\n\
             size 6\n",
            oid("hello\n"),
            oid("HELLO\n"),
            oid("HEXXO\n"),
        )
    );
}

/// An extension that leaves the content as it was gets no line in the
/// pointer, as in upstream, and the ones after it move up.
#[cfg(unix)]
#[test]
fn clean_leaves_out_an_extension_that_changed_nothing() {
    use crate::harness::oid;

    let t = Test::new();
    let repo = t.init("ext-unchanged");
    configure(&repo, "same", "0", "cat", "cat");
    configure(&repo, "up", "1", "tr a-z A-Z", "tr A-Z a-z");

    assert_eq!(
        clean_and_smudge_hello(&repo),
        format!(
            "version https://git-lfs.github.com/spec/v1\n\
             ext-0-up sha256:{}\n\
             oid sha256:{}\n\
             size 6\n",
            oid("hello\n"),
            oid("HELLO\n"),
        )
    );
}

/// Two extensions with the same priority have no defined order, so `clean`
/// fails and `ext` says so in place of its list, as in upstream.
#[cfg(unix)]
#[test]
fn duplicate_extension_priority() {
    let t = Test::new();
    let repo = t.init("ext-duplicate");
    configure(&repo, "a", "1", "cat", "cat");
    configure(&repo, "b", "1", "cat", "cat");
    let message = "duplicate priority 1 on ";

    let run = repo
        .lfs_command()
        .args(["clean", "a.dat"])
        .stdin("hi\n")
        .run();
    assert_eq!(run.code(), Some(2), "{run}");
    assert_eq!(run.stdout(), "", "{run}");
    assert!(run.stderr().contains(message), "{run}");

    let listed = repo.lfs(["ext"]).ok().stdout();
    assert!(listed.starts_with(message), "{listed}");
    assert!(!listed.contains("Extension:"), "{listed}");
}

/// A negative priority reads as 0, as in upstream.
#[test]
fn negative_extension_priority_is_zero() {
    let t = Test::new();
    let repo = t.init("ext-negative");
    repo.git(["config", "lfs.extension.foo.priority", "-3"])
        .ok();

    assert_eq!(
        repo.lfs(["ext", "list"]).ok().stdout(),
        "Extension: foo\n    clean = \n    smudge = \n    priority = 0\n"
    );
}
