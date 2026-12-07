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
    repo.git(["config", "lfs.extension.a.b.clean", "cat"]).ok();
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
#[test]
fn clean_fails_for_an_extension_name_with_a_space() {
    let t = Test::new();
    let repo = t.init("ext-space");
    repo.git(["config", "lfs.extension.my ext.clean", "cat"])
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
