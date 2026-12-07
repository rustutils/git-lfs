//! `t-track.sh`.
//!
//! "track escapes backslash and hash", "track with a forbidden pattern
//! tracks the others", "track touches read-only files", and the tests
//! after it aren't from the shell suite.

use crate::harness::{Repo, Run, Test, git_lfs, oid};

/// Check that `count` lines of `.gitattributes` have `ext` followed by
/// `attribute`, like the shell suites' `assert_attributes_count`.
#[track_caller]
fn assert_attributes_count(repo: &Repo, ext: &str, attribute: &str, count: usize) {
    let attributes = repo.read(".gitattributes");
    let actual = attributes
        .lines()
        .filter(|line| {
            line.find(ext)
                .is_some_and(|i| line[i + ext.len()..].contains(attribute))
        })
        .count();
    assert_eq!(
        actual, count,
        "{attribute} entries for {ext} in:\n{attributes}"
    );
}

/// Check that stdout is `expected`, give or take a final newline, as the
/// shell's `$(...)` compares it.
#[track_caller]
fn assert_output(run: &Run, expected: &str) {
    assert_eq!(run.stdout().trim_end_matches('\n'), expected, "{run}");
}

/// Check that `git status --porcelain` lists only untracked files.
#[track_caller]
fn assert_nothing_staged(repo: &Repo) {
    let run = repo.git(["status", "--porcelain"]).ok();
    let staged = run
        .stdout()
        .lines()
        .filter(|l| !l.starts_with("??"))
        .count();
    assert_eq!(staged, 0, "{run}");
}

#[test]
fn track() {
    let t = Test::new();
    let repo = t.init("track");
    repo.write(
        ".gitattributes",
        "###############################################################################
# Set default behavior to automatically normalize line endings.
###############################################################################
* text=auto

#*.cs     diff=csharp
",
    );

    repo.lfs(["track", "*.jpg"]).ok().has(r#"Tracking "*.jpg""#);
    assert_attributes_count(&repo, "jpg", "filter=lfs", 1);
    repo.lfs(["track", "*.jpg"])
        .ok()
        .has(r#""*.jpg" already supported"#);
    assert_attributes_count(&repo, "jpg", "filter=lfs", 1);

    repo.write(".git/info/attributes", "*.mov filter=lfs -text\n");
    repo.write("a/.gitattributes", "*.gif filter=lfs -text\n");
    repo.write("a/b/.gitattributes", "*.png filter=lfs -text\n");
    repo.lfs(["track"])
        .ok()
        .has("Listing tracked patterns")
        .has("*.mov (.git/info/attributes)")
        .has("*.jpg (.gitattributes)")
        .has("*.gif (a/.gitattributes)")
        .has("*.png (a/b/.gitattributes)");

    // The existing lines are kept.
    let attributes = repo.read(".gitattributes");
    for text in [
        "Set default behavior",
        "############",
        "* text=auto",
        "diff=csharp",
        "*.jpg",
    ] {
        assert!(attributes.contains(text), "no {text:?} in:\n{attributes}");
    }

    repo.append("a/b/.gitattributes", "*.gif -filter -text\n");
    repo.append("a/b/.gitattributes", "*.mov -filter -text\n");
    let run = repo.lfs(["track"]).ok();
    let stdout = run.stdout();
    let last: Vec<&str> = stdout.lines().rev().take(3).collect();
    assert!(last[2].contains("Listing excluded patterns"), "{run}");
    for pattern in ["*.gif", "*.mov"] {
        let line = format!("{pattern} (a/b/.gitattributes)");
        assert!(last.iter().any(|l| l.contains(&line)), "{run}");
    }
}

/// A quoted pattern is listed as the pattern it is, also when it gets the
/// filter from a macro. It used to be cut at its first space, quote included.
#[test]
fn track_lists_quoted_patterns() {
    let t = Test::new();
    let repo = t.init("track-quoted");
    repo.write(
        ".gitattributes",
        "\"a b.dat\" filter=lfs diff=lfs merge=lfs -text\n\
         [attr]big filter=lfs diff=lfs merge=lfs -text\n\
         \"c d.bin\" big\n\
         \"e f.bin\" !big\n",
    );
    let run = repo
        .lfs(["track"])
        .ok()
        .has("    a b.dat (.gitattributes)")
        .has("    c d.bin (.gitattributes)")
        .has("    e f.bin (.gitattributes)");
    assert!(!run.output().contains("\"a"), "{run}");
}

#[test]
fn track_no_excluded() {
    let t = Test::new();
    let repo = t.init("track_no_excluded");
    repo.write(".git/info/attributes", "*.mov filter=lfs -text\n");
    repo.write("a/.gitattributes", "*.gif filter=lfs -text\n");
    repo.write(
        "a/b/.gitattributes",
        "*.png filter=lfs -text\n*.gif -filter -text\n*.mov -filter=lfs -text\n",
    );
    repo.lfs(["track", "--no-excluded"])
        .ok()
        .lacks("Listing excluded patterns");
}

/// A new repository `name` with an empty `foo.dat` added.
fn foo_added<'a>(t: &'a Test, name: &str) -> Repo<'a> {
    let repo = t.init(name);
    repo.write("foo.dat", "");
    repo.git(["add", "foo.dat"]).ok();
    repo
}

#[test]
fn track_verbose() {
    let t = Test::new();
    let repo = foo_added(&t, "track_verbose_logs");
    let run = repo.lfs(["track", "--verbose", "foo.dat"]).ok();
    assert!(run.stdout().contains(r#"Touching "foo.dat""#), "{run}");
}

#[test]
fn track_dry_run() {
    let t = Test::new();
    let repo = foo_added(&t, "track_dry_run");
    let run = repo.lfs(["track", "--dry-run", "foo.dat"]).ok();
    let stdout = run.stdout();
    assert!(stdout.contains(r#"Tracking "foo.dat""#), "{run}");
    assert!(stdout.contains(r#"Touching "foo.dat""#), "{run}");
    repo.git(["status", "--porcelain"]).ok().has("A  foo.dat");
}

#[test]
fn track_directory() {
    let t = Test::new();
    let repo = t.init("dir");
    let run = repo.lfs(["track", "foo bar/*"]).ok();
    assert_output(&run, r#"Tracking "foo bar/*""#);
    assert_eq!(
        repo.read(".gitattributes"),
        "foo[[:space:]]bar/* filter=lfs diff=lfs merge=lfs -text\n"
    );

    repo.write("foo bar/a", "a\n");
    repo.write("foo bar/b", "b\n");
    repo.git(["add", "foo bar"]).ok();
    repo.git(["commit", "-am", "add foo bar"]).ok();
    repo.assert_pointer("main", "foo bar/a", &oid("a\n"), 2);
    repo.assert_pointer("main", "foo bar/b", &oid("b\n"), 2);
}

#[test]
fn track_without_trailing_linebreak() {
    let t = Test::new();
    let repo = t.init("no-linebreak");
    repo.write(".gitattributes", "*.mov filter=lfs -text");
    repo.lfs(["track", "*.gif"]).ok();
    assert_eq!(
        repo.read(".gitattributes"),
        "*.mov filter=lfs -text\n*.gif filter=lfs diff=lfs merge=lfs -text\n"
    );
}

#[test]
fn track_with_existing_crlf() {
    let t = Test::new();
    let repo = t.init("existing-crlf");
    repo.git(["config", "core.autocrlf", "true"]).ok();
    repo.lfs(["track", "*.mov"]).ok();
    repo.lfs(["track", "*.gif"]).ok();
    let crlf = "*.mov filter=lfs diff=lfs merge=lfs -text\r\n\
                *.gif filter=lfs diff=lfs merge=lfs -text\r\n";
    assert_eq!(repo.read(".gitattributes"), crlf);

    // The file's line endings win over the setting.
    repo.git(["config", "core.autocrlf", "false"]).ok();
    repo.lfs(["track", "*.jpg"]).ok();
    assert_eq!(
        repo.read(".gitattributes"),
        format!("{crlf}*.jpg filter=lfs diff=lfs merge=lfs -text\r\n")
    );
}

#[test]
fn track_with_autocrlf_true() {
    let t = Test::new();
    let repo = t.init("autocrlf-true");
    repo.git(["config", "core.autocrlf", "true"]).ok();
    repo.write(".gitattributes", "*.mov filter=lfs -text");
    repo.lfs(["track", "*.gif"]).ok();
    assert_eq!(
        repo.read(".gitattributes"),
        "*.mov filter=lfs -text\r\n*.gif filter=lfs diff=lfs merge=lfs -text\r\n"
    );
}

#[test]
fn track_with_autocrlf_input() {
    let t = Test::new();
    let repo = t.init("autocrlf-input");
    repo.git(["config", "core.autocrlf", "input"]).ok();
    repo.write(".gitattributes", "*.mov filter=lfs -text");
    repo.lfs(["track", "*.gif"]).ok();
    let attributes = repo.read(".gitattributes");
    assert!(!attributes.contains('\r'), "{attributes:?}");
}

/// Outside a repository, track exits 128, as Git does. The shell test
/// goes on to expect the same for `../*.foo` inside one, but only reaches
/// that when the suite itself runs in a repository, and upstream tracks
/// the pattern there.
#[test]
fn track_outside_git_repo() {
    let t = Test::new();
    let run = t.command(t.dir(), git_lfs()).args(["track", "*.foo"]).run();
    assert_eq!(run.code(), Some(128), "{run}");
    // Beyond the shell test: the message, and the one inside the Git
    // directory, where `.gitattributes` has no place.
    assert_eq!(run.stdout(), "Not in a Git repository.\n", "{run}");
    let repo = t.init("repo");
    let run = repo.at(".git").lfs(["track", "*.foo"]);
    assert_eq!(run.code(), Some(128), "{run}");
    assert_eq!(
        run.stdout(),
        "This operation must be run in a work tree.\n",
        "{run}"
    );
}

#[test]
fn track_representation() {
    let t = Test::new();
    let repo = t.init("track-representation");
    repo.lfs(["track", "*.jpg"]).ok();
    std::fs::create_dir(repo.path().join("a")).unwrap();
    repo.lfs(["track", "a/test.file"]).ok();

    let sub = repo.at("a");
    let run = sub.lfs(["track", "test.file"]).ok();
    assert_output(&run, r#""test.file" already supported"#);
    sub.lfs(["track", "file.bin"]).ok();
    let run = repo.lfs(["track", "a/file.bin"]).ok();
    assert_output(&run, r#""a/file.bin" already supported"#);
}

#[test]
fn track_absolute() {
    let t = Test::new();
    let repo = t.init("track-absolute");
    repo.lfs(["track", "/images"]).ok();
    let attributes = repo.read(".gitattributes");
    assert!(attributes.starts_with("/images"), "{attributes}");
}

#[test]
fn track_in_git_dir() {
    let t = Test::new();
    let repo = t.init("track-in-dot-git");
    repo.write("test.file", "some content\n");
    let run = repo.at(".git").lfs(["track", "../test.file"]);
    assert_eq!(run.code(), Some(128), "{run}");
}

#[test]
fn track_in_symlinked_dir() {
    let t = Test::new();
    t.init("track-symlinkdst");
    std::os::unix::fs::symlink("track-symlinkdst", t.dir().join("track-symlinksrc")).unwrap();
    let repo = t.repo("track-symlinksrc");
    repo.lfs(["track", "*.png"]).ok();
    let attributes = repo.read(".gitattributes");
    assert!(attributes.starts_with("*.png"), "{attributes}");
}

/// A new repository `name` with an empty `.gitattributes` committed.
fn attributes_committed<'a>(t: &'a Test, name: &str) -> Repo<'a> {
    let repo = t.init(name);
    repo.write(".gitattributes", "");
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "Initial commit"]).ok();
    repo
}

/// Check that tracking `pattern` fails with `message` on stdout, and
/// leaves nothing staged.
#[track_caller]
fn assert_forbidden(repo: &Repo, pattern: &str, message: &str) {
    let run = repo.lfs(["track", pattern]).fails();
    assert!(run.stdout().contains(message), "{run}");
    assert_nothing_staged(repo);
}

#[test]
fn track_blocklisted_files_by_name() {
    let t = Test::new();
    let repo = attributes_committed(&t, "track_blocklisted_by_name");
    assert_forbidden(
        &repo,
        ".gitattributes",
        "Pattern '.gitattributes' matches forbidden file '.gitattributes'",
    );
}

#[test]
fn track_blocklisted_files_with_glob() {
    let t = Test::new();
    let repo = attributes_committed(&t, "track_blocklisted_glob");
    assert_forbidden(&repo, ".git*", "Pattern '.git*' matches forbidden file");
    assert_forbidden(&repo, "*", "Pattern '*' matches forbidden file");
}

#[test]
fn track_lockable() {
    let t = Test::new();
    let repo = t.init("track_lockable");
    let track = |args: &[&str], message: &str| {
        repo.lfs(["track"].iter().chain(args)).ok().has(message);
    };

    track(&["--lockable", "*.jpg"], r#"Tracking "*.jpg""#);
    assert_attributes_count(&repo, "jpg", "lockable", 1);
    // Tracking again changes nothing, so it stays lockable.
    track(&["*.jpg"], r#""*.jpg" already supported"#);
    assert_attributes_count(&repo, "jpg", "lockable", 1);

    // Each change of lockability replaces the line.
    for (args, lockable) in [
        (&["*.png"][..], 0),
        (&["--lockable", "*.png"], 1),
        (&["--not-lockable", "*.png"], 0),
    ] {
        track(args, r#"Tracking "*.png""#);
        assert_attributes_count(&repo, "png", "filter=lfs", 1);
        assert_attributes_count(&repo, "png", "lockable", lockable);
    }

    repo.lfs(["track"])
        .ok()
        .has("Listing tracked patterns")
        .has("*.jpg [lockable] (.gitattributes)")
        .has("*.png (.gitattributes)");
}

#[test]
fn track_lockable_read_only_read_write() {
    let t = Test::new();
    let repo = t.init("track_lockable_ro_rw");
    repo.write("test.bin", "blah blah\n");
    repo.write("test.dat", "foo bar\n");
    repo.write("subfolder/test.bin", "sub blah blah\n");
    repo.write("subfolder/test.dat", "sub foo bar\n");
    repo.git(["add", "test.bin", "test.dat", "subfolder"]).ok();
    // Which of the files are writeable: bin, then dat.
    let assert_writeable = |bin: bool, dat: bool| {
        for dir in ["", "subfolder/"] {
            for (ext, writeable) in [("bin", bin), ("dat", dat)] {
                let file = format!("{dir}test.{ext}");
                assert_eq!(repo.is_writeable(&file), writeable, "{file}");
            }
        }
    };
    assert_writeable(true, true);

    repo.lfs(["track", "*.bin"]).ok().has(r#"Tracking "*.bin""#);
    repo.lfs(["track", "--lockable", "*.dat"])
        .ok()
        .has(r#"Tracking "*.dat""#);
    assert_writeable(true, false);

    repo.git(["add", ".gitattributes", "test.bin", "test.dat"])
        .ok();
    repo.git(["commit", "-m", "First commit"]).ok();
    assert_writeable(true, false);

    repo.lfs(["track", "--lockable", "*.bin"])
        .ok()
        .has(r#"Tracking "*.bin""#);
    assert_writeable(false, false);
    repo.lfs(["track", "--not-lockable", "*.bin"])
        .ok()
        .has(r#"Tracking "*.bin""#);
    assert_writeable(true, false);
}

#[test]
fn track_escaped_pattern() {
    let t = Test::new();
    let repo = t.init("track-escaped-pattern");
    repo.lfs(["track", " "]).ok().has(r#"Tracking " ""#);
    assert_attributes_count(&repo, "[[:space:]]", "filter=lfs", 1);
    repo.lfs(["track", "#"]).ok().has(r##"Tracking "#""##);
    assert_attributes_count(&repo, "\\#", "filter=lfs", 1);
}

#[test]
fn track_symlinked_repository() {
    let t = Test::new();
    let name = "tracked-symlinked-repository";
    let repo = t.init(name);
    repo.write("a.dat", "");
    let dir = t.dir().join("tracked-symlinked-repository-tmp");
    std::fs::create_dir(&dir).unwrap();
    std::os::unix::fs::symlink(format!("../{name}"), dir.join(name)).unwrap();

    let linked = t.repo(&format!("tracked-symlinked-repository-tmp/{name}"));
    assert_output(&linked.lfs(["track", "a.dat"]).ok(), r#"Tracking "a.dat""#);
    assert_output(
        &linked.lfs(["track", "a.dat"]).ok(),
        r#""a.dat" already supported"#,
    );
}

#[test]
fn track_git_lfs_track_no_install_hooks() {
    let t = Test::new();
    let repo = t.init("track-no-setup-hooks");
    let assert_no_hooks = || {
        for hook in ["pre-push", "post-checkout", "post-commit", "post-merge"] {
            let path = repo.git_dir().join("hooks").join(hook);
            assert!(!path.exists(), "{}", path.display());
        }
    };
    assert_no_hooks();
    repo.lfs_command()
        .args(["track"])
        .env("GIT_LFS_TRACK_NO_INSTALL_HOOKS", "1")
        .run()
        .ok();
    assert_no_hooks();

    // The shell test stops here. The variable is a boolean, so a false
    // value leaves the hooks on.
    repo.lfs_command()
        .args(["track"])
        .env("GIT_LFS_TRACK_NO_INSTALL_HOOKS", "0")
        .run()
        .ok();
    assert!(repo.git_dir().join("hooks/pre-push").exists());
}

#[test]
fn track_with_comments() {
    let t = Test::new();
    let repo = t.init("track-with=comments");
    repo.write(
        ".gitattributes",
        "*.jpg filter=lfs diff=lfs merge=lfs -text\n\
         # *.png filter=lfs diff=lfs merge=lfs -text\n\
         *.pdf filter=lfs diff=lfs merge=lfs -text\n",
    );
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();

    let run = repo.lfs(["track"]).ok();
    assert_eq!(run.count(".jpg"), 1, "{run}");
    assert_eq!(run.count(".pdf"), 1, "{run}");
    assert_eq!(run.count(".png"), 0, "{run}");
}

#[test]
fn track_with_current_directory_prefix() {
    let t = Test::new();
    let repo = t.init("track-with-current-directory-prefix");
    repo.lfs(["track", "./a.dat"]).ok();
    repo.write("a.dat", "a");
    repo.git(["add", ".gitattributes", "a.dat"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    let attributes = repo.read(".gitattributes");
    assert!(attributes.starts_with("a.dat"), "{attributes}");
}

#[test]
fn track_global_gitattributes() {
    let t = Test::new();
    let repo = t.init("track-global-gitattributes");
    let global = t.dir().join("gitattributes-global");
    std::fs::write(&global, "*.dat filter=lfs diff=lfs merge=lfs -text\n").unwrap();
    repo.git([
        "config",
        "--local",
        "core.attributesfile",
        global.to_str().unwrap(),
    ])
    .ok();
    repo.lfs(["track"]).ok().has("*.dat");
}

/// Without `core.attributesfile`, the global attributes are read from
/// `$XDG_CONFIG_HOME/git/attributes`, or from `$HOME/.config/git/attributes`
/// when `XDG_CONFIG_HOME` is empty.
#[test]
fn track_xdg_gitattributes() {
    let t = Test::new();
    let repo = t.init("track-xdg-gitattributes");
    let xdg = t.dir().join("xdg");
    std::fs::create_dir_all(xdg.join("git")).unwrap();
    std::fs::write(xdg.join("git/attributes"), "*.xdg filter=lfs\n").unwrap();
    let home = t.home().join(".config/git");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("attributes"), "*.home filter=lfs\n").unwrap();

    for (value, has, lacks) in [
        (xdg.as_os_str(), "*.xdg", "*.home"),
        ("".as_ref(), "*.home", "*.xdg"),
    ] {
        repo.lfs_command()
            .args(["track"])
            .env("XDG_CONFIG_HOME", value)
            .run()
            .ok()
            .has(has)
            .lacks(lacks);
    }
}

/// A `core.attributesfile` that doesn't exist is the only global file
/// looked at, as in Git.
#[test]
fn track_missing_attributesfile_hides_xdg_gitattributes() {
    let t = Test::new();
    let repo = t.init("track-missing-attributesfile");
    let xdg = t.dir().join("xdg");
    std::fs::create_dir_all(xdg.join("git")).unwrap();
    std::fs::write(xdg.join("git/attributes"), "*.xdg filter=lfs\n").unwrap();
    let track = || {
        repo.lfs_command()
            .args(["track"])
            .env("XDG_CONFIG_HOME", &xdg)
            .run()
            .ok()
    };
    track().has("*.xdg");

    let missing = t.dir().join("no-such-attributes");
    repo.git(["config", "core.attributesfile", missing.to_str().unwrap()])
        .ok();
    track().lacks("*.xdg");
}

/// Git before 2.42 reads `$PREFIX/etc/gitattributes`. Later versions don't,
/// so the test does nothing with them.
#[test]
fn track_system_gitattributes() {
    let t = Test::new();
    if t.git_version() >= (2, 42) {
        return;
    }
    let name = "track-system-gitattributes";
    let repo = t.init(name);
    let prefix = t.dir().join("prefix").join(name);
    std::fs::create_dir_all(prefix.join("etc")).unwrap();
    std::fs::write(
        prefix.join("etc/gitattributes"),
        "*.dat filter=lfs diff=lfs merge=lfs -text\n",
    )
    .unwrap();
    repo.lfs_command()
        .args(["track"])
        .env("PREFIX", &prefix)
        .run()
        .ok()
        .has("*.dat");
}

#[test]
fn track_escaped_pattern_in_gitattributes() {
    let t = Test::new();
    let repo = t.init("track-escaped");
    let file = "file with spaces.#";
    repo.write(file, "I need escaping\n");

    let tracking = format!(r#"Tracking "{file}""#);
    let supported = format!(r#""{file}" already supported"#);
    assert_output(&repo.lfs(["track", file]).ok(), &tracking);
    assert_output(&repo.lfs(["track", file]).ok(), &supported);
    // Changing the flags tracks it again, on the same line.
    assert_output(&repo.lfs(["track", "-l", file]).ok(), &tracking);
    assert_eq!(repo.read(".gitattributes").lines().count(), 1);

    let nested = format!("foo/bar/{file}");
    assert_output(
        &repo.lfs(["track", &nested]).ok(),
        &format!(r#"Tracking "{nested}""#),
    );
    assert_output(
        &repo.lfs(["track", &nested]).ok(),
        &format!(r#""{nested}" already supported"#),
    );
}

/// Track `file` by name, then commit it, and check Git stored it as a
/// pointer, so it understood the escaping.
fn track_filename(name: &str, file: &str, check: impl Fn(&Repo)) {
    let t = Test::new();
    let repo = t.init(name);
    check(&repo);
    repo.git(["add", "."]).ok();
    let contents = "I need escaping";
    repo.write(file, contents);
    repo.git(["add", "."]).ok();
    repo.git(["commit", "-m", "Add unusually named file"]).ok();
    repo.assert_pointer("main", file, &oid(contents), 15);
}

#[test]
fn track_escaped_glob_pattern_in_gitattributes() {
    let file = "[foo]bar.txt";
    track_filename("track-escaped-glob", file, |repo| {
        repo.lfs(["track", "--filename", file]).ok();
        repo.lfs(["track", "--filename", file])
            .ok()
            .has("already supported");
    });
}

/// The `\n` is a backslash and an `n`, not a newline.
#[test]
fn track_escaped_glob_pattern_with_spaces_in_gitattributes() {
    let file = r"*[foo] \n bar?.txt";
    track_filename("track-escaped-glob-spaces", file, |repo| {
        // `git ls-files` mishandling the backslash would give this error.
        repo.lfs(["track", "--filename", file])
            .ok()
            .lacks("Error marking");
    });
}

#[test]
fn track_verbose_logging() {
    let t = Test::new();
    let repo = t.init("track-verbose-logging");
    let file = "[foo]bar.bin";
    repo.write(file, "I need escaping");
    repo.write("a.txt", "Hello, world!\n");
    repo.git(["add", "a.txt", file]).ok();
    repo.git(["commit", "-m", "some files"]).ok();

    let found = "Found 1 files previously added to Git matching pattern:";
    repo.lfs(["track", "-v", "*.txt"]).ok().has(found);
    repo.lfs(["track", "-v", "--filename", file])
        .ok()
        .has(found);
}

#[test]
fn json_output() {
    let t = Test::new();
    let repo = t.init("track-json");
    repo.lfs(["track", "*.dat"]).ok();
    repo.lfs(["track", "--lockable", "*.bin"]).ok();
    repo.append(".gitattributes", "a.dat !filter\n");

    let pattern = |pattern: &str, lockable: bool, tracked: bool| {
        format!(
            "  {{\n   \"pattern\": \"{pattern}\",\n   \"source\": \".gitattributes\",\n   \"lockable\": {lockable},\n   \"tracked\": {tracked}\n  }}"
        )
    };
    let expected = format!(
        "{{\n \"patterns\": [\n{},\n{},\n{}\n ]\n}}\n",
        pattern("*.dat", false, true),
        pattern("*.bin", true, true),
        pattern("a.dat", false, false),
    );
    let run = repo.lfs(["track", "--json"]).ok();
    assert_eq!(run.stdout(), expected, "{run}");
}

/// A backslash or a `#` anywhere in a pattern is escaped in
/// `.gitattributes`, so the pattern matches the file it names. Unescaped,
/// `back\slash.x` would match `backslash.x`.
#[test]
fn track_escapes_backslash_and_hash() {
    let t = Test::new();
    let repo = t.init("track-backslash-hash");
    let files = [r"back\slash.x", "a#b.x", "#lead.x"];
    let run = repo.command(git_lfs()).args(["track"]).args(files).run();
    // The names are quoted as Go's `%q` does, which doubles a backslash.
    run.ok()
        .has(r#"Tracking "back\\slash.x""#)
        .has(r##"Tracking "a#b.x""##)
        .has(r##"Tracking "#lead.x""##);
    // Upstream writes the lines in another order.
    let attributes = repo.read(".gitattributes");
    let mut lines: Vec<&str> = attributes.lines().collect();
    lines.sort();
    assert_eq!(
        lines,
        [
            r"\#lead.x filter=lfs diff=lfs merge=lfs -text",
            r"a\#b.x filter=lfs diff=lfs merge=lfs -text",
            r"back\\slash.x filter=lfs diff=lfs merge=lfs -text",
        ]
    );

    // Tracking them again finds them, and adds nothing.
    let run = repo.command(git_lfs()).args(["track"]).args(files).run();
    assert_eq!(run.ok().count("already supported"), 3);
    assert_eq!(repo.read(".gitattributes").lines().count(), 3);

    // Git reads the lines as these files, and not as `backslash.x`.
    let run = repo
        .command("git")
        .args(["check-attr", "filter", "--"])
        .args(files)
        .args(["backslash.x"])
        .run()
        .ok();
    assert_eq!(run.count(": filter: lfs"), 3, "{run}");
    assert!(
        run.stdout().contains("backslash.x: filter: unspecified"),
        "{run}"
    );
}

/// A pattern that matches a forbidden file is left out with a message, and
/// the other patterns are tracked. Like upstream, every pattern gets its
/// `Tracking` line before the refusal.
#[test]
fn track_with_a_forbidden_pattern_tracks_the_others() {
    let t = Test::new();
    let repo = attributes_committed(&t, "track-forbidden-and-others");
    let run = repo.lfs(["track", ".gitattributes", "*.zzz"]).ok();
    assert_eq!(
        run.stdout(),
        "Tracking \".gitattributes\"\n\
         Tracking \"*.zzz\"\n\
         Pattern '.gitattributes' matches forbidden file '.gitattributes'. \
         If you would like to track .gitattributes, modify '.gitattributes' manually.\n",
        "{run}"
    );
    assert_eq!(
        repo.read(".gitattributes"),
        "*.zzz filter=lfs diff=lfs merge=lfs -text\n"
    );

    // With nothing left to track, it fails.
    let run = repo.lfs(["track", ".gitattributes", "*.zzz"]);
    assert_eq!(run.code(), Some(1), "{run}");
    assert_eq!(repo.read(".gitattributes").lines().count(), 1);
}

/// Files a new pattern matches get a new modification time, so Git takes
/// another look at them. That includes read-only files, such as lockable
/// ones.
#[test]
fn track_touches_read_only_files() {
    use std::os::unix::fs::PermissionsExt;
    let t = Test::new();
    let repo = t.init("track-touch-read-only");
    repo.write("a.dat", "a");
    repo.git(["add", "a.dat"]).ok();
    repo.git(["commit", "-m", "add a.dat"]).ok();
    repo.age(&["a.dat"]);
    let path = repo.path().join("a.dat");
    let before = std::fs::metadata(&path).unwrap().modified().unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();

    repo.lfs(["track", "*.dat"]).ok();
    let after = std::fs::metadata(&path).unwrap().modified().unwrap();
    assert!(after > before, "{before:?} to {after:?}");
    // Git now sees that the file should be a pointer.
    repo.git(["status", "--porcelain"]).ok().has(" M a.dat");
}

/// The permission bits of `path` in `repo`.
#[cfg(unix)]
fn mode(repo: &Repo, path: &str) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    let meta = std::fs::metadata(repo.path().join(path)).unwrap();
    meta.permissions().mode() & 0o777
}

/// A new `.gitattributes` gets the mode of any other new file. Upstream
/// asks for 0660, so with a umask of 022 its file isn't readable by
/// others.
#[cfg(unix)]
#[test]
fn track_creates_gitattributes_with_the_usual_mode() {
    let t = Test::new();
    let repo = t.init("track-new-mode");
    repo.write("other", "");

    repo.lfs(["track", "*.dat"]).ok();
    assert_eq!(mode(&repo, ".gitattributes"), mode(&repo, "other"));
}

/// An existing `.gitattributes` keeps its mode, with track and untrack.
#[cfg(unix)]
#[test]
fn track_and_untrack_keep_the_mode_of_gitattributes() {
    use std::os::unix::fs::PermissionsExt;
    let t = Test::new();
    let repo = t.init("track-keep-mode");
    repo.write(".gitattributes", "*.txt text\n");
    let path = repo.path().join(".gitattributes");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o664)).unwrap();

    repo.lfs(["track", "*.dat"]).ok();
    assert_eq!(mode(&repo, ".gitattributes"), 0o664);
    repo.lfs(["untrack", "*.dat"]).ok();
    assert_eq!(mode(&repo, ".gitattributes"), 0o664);
}

/// Lines that aren't UTF-8 are written back as they were, with track and
/// untrack.
#[test]
fn track_and_untrack_keep_lines_that_are_not_utf8() {
    let t = Test::new();
    let repo = t.init("track-latin1");
    // `caf\xe9.txt`, in Latin-1.
    let line = b"caf\xe9.txt text\n";
    repo.write(".gitattributes", line);
    let read = || std::fs::read(repo.path().join(".gitattributes")).unwrap();

    repo.lfs(["track", "*.dat"]).ok();
    let mut expected = line.to_vec();
    expected.extend_from_slice(b"*.dat filter=lfs diff=lfs merge=lfs -text\n");
    assert_eq!(read(), expected);

    repo.lfs(["untrack", "*.dat"]).ok();
    assert_eq!(read(), line);
}

/// A `.gitattributes` that is a symbolic link is written through.
#[cfg(unix)]
#[test]
fn track_writes_through_a_symbolic_link() {
    let t = Test::new();
    let repo = t.init("track-symlink");
    repo.write("real-attributes", "*.txt text\n");
    std::os::unix::fs::symlink("real-attributes", repo.path().join(".gitattributes")).unwrap();

    repo.lfs(["track", "*.dat"]).ok();
    let link = std::fs::symlink_metadata(repo.path().join(".gitattributes")).unwrap();
    assert!(link.file_type().is_symlink());
    assert_eq!(
        repo.read("real-attributes"),
        "*.txt text\n*.dat filter=lfs diff=lfs merge=lfs -text\n"
    );
}

/// A directory that can't be read is skipped when looking for `.gitattributes`
/// files.
#[cfg(unix)]
#[test]
fn track_with_a_directory_that_cannot_be_read() {
    use std::os::unix::fs::PermissionsExt;

    let t = Test::new();
    if t.is_root() {
        return;
    }
    let repo = t.init("track-unreadable-dir");
    repo.lfs(["track", "*.dat"]).ok();
    let dir = repo.path().join("private");
    std::fs::create_dir(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o000)).unwrap();

    let run = repo.lfs(["track"]);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    run.ok().has("*.dat (.gitattributes)");
}

/// In a linked worktree, a pattern that the root `.gitattributes` has for a
/// directory is found from inside it.
#[test]
fn track_in_a_linked_worktree() {
    let t = Test::new();
    let repo = t.init("track-worktree");
    repo.lfs(["track", "a/*.dat"]).ok();
    repo.write("a/keep", "");
    repo.git(["add", ".gitattributes", "a/keep"]).ok();
    repo.git(["commit", "-m", "track"]).ok();
    let dir = t.dir().join("track-worktree-linked");
    repo.command("git")
        .args(["worktree", "add"])
        .args([&dir])
        .run()
        .ok();

    t.command(&dir.join("a"), "git")
        .args(["lfs", "track", "*.dat"])
        .run()
        .ok()
        .has("\"*.dat\" already supported");
    // Upstream leaves an empty file here.
    let added = std::fs::read_to_string(dir.join("a/.gitattributes")).unwrap_or_default();
    assert_eq!(added, "");
}

/// `--lockable` and `--not-lockable` together are refused, and nothing is
/// tracked. Upstream applies `--lockable`, as NOTES.md records.
#[test]
fn track_lockable_and_not_lockable_fails() {
    let t = Test::new();
    let repo = t.init("track-lockable-conflict");
    let run = repo
        .lfs_command()
        .args(["track", "--lockable", "--not-lockable", "*.bin"])
        .run();
    assert_eq!(run.code(), Some(2), "{run}");
    run.has("--lockable and --not-lockable are mutually exclusive");
    assert!(!repo.path().join(".gitattributes").exists());
}

/// `track` lists every line that sets the filter, as tracked only when it's
/// `lfs`, and every lockable line, under the tracked patterns. A macro's
/// last filter wins. Without patterns it prints nothing, and with patterns
/// it prints both headings.
#[test]
fn track_lists_other_filters_and_lockable_lines() {
    let t = Test::new();
    let repo = t.init("track-other-filters");
    assert_eq!(repo.lfs(["track"]).ok().stdout(), "");

    repo.write(".gitattributes", "*.dat filter=lfs\n");
    assert_eq!(
        repo.lfs(["track"]).ok().stdout(),
        "Listing tracked patterns\n    *.dat (.gitattributes)\nListing excluded patterns\n"
    );

    repo.write(".git/info/attributes", "[attr]over filter=lfs filter=foo\n");
    repo.write(
        ".gitattributes",
        "*.a over\n*.h filter=foo\n*.l lockable\n*.f filter=lfs filter=foo\n*.o text\n",
    );
    assert_eq!(
        repo.lfs(["track"]).ok().stdout(),
        "Listing tracked patterns\n    \
         *.l [lockable] (.gitattributes)\n\
         Listing excluded patterns\n    \
         *.a (.gitattributes)\n    \
         *.h (.gitattributes)\n    \
         *.f (.gitattributes)\n"
    );
}

/// A macro that names another macro is followed, as Git applies it.
/// Upstream doesn't list the line, as NOTES.md records.
#[test]
fn track_lists_a_macro_through_another_macro() {
    let t = Test::new();
    let repo = t.init("track-macro-chain");
    repo.write(
        ".git/info/attributes",
        "[attr]lfs filter=lfs\n[attr]big lfs\n",
    );
    repo.write(".gitattributes", "*.bin big\n");
    repo.lfs(["track"]).ok().has("    *.bin (.gitattributes)\n");
    let attr = repo.git(["check-attr", "filter", "--", "a.bin"]).ok();
    assert_eq!(attr.stdout(), "a.bin: filter: lfs\n");
}

/// A file whose name isn't UTF-8 that a new pattern matches is touched,
/// and made read-only with `--lockable`, as in upstream.
#[cfg(target_os = "linux")]
#[test]
fn track_a_file_that_is_not_utf8() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let t = Test::new();
    let repo = t.init("track-not-utf8");
    let name = OsStr::from_bytes(b"\xffa.bin");
    std::fs::write(repo.path().join(name), "a\n").unwrap();
    repo.git(["add", "."]).ok();
    repo.git(["commit", "-m", "add a file"]).ok();

    let run = repo.lfs(["track", "*.bin"]).ok();
    assert_eq!(run.stderr(), "", "{run}");
    if t.is_root() {
        return;
    }
    repo.lfs(["track", "--lockable", "*.bin"]).ok();
    repo.refute_writeable(name);
    repo.lfs(["track", "--not-lockable", "*.bin"]).ok();
    repo.assert_writeable(name);
}

/// A pattern that isn't UTF-8 is written to `.gitattributes` with its
/// bytes, listed with them, and untracked, as in upstream.
#[cfg(target_os = "linux")]
#[test]
fn track_a_pattern_that_is_not_utf8() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let t = Test::new();
    let repo = t.init("track-pattern-not-utf8");
    let pattern = OsStr::from_bytes(b"\xff*.dat");

    let run = repo.lfs([OsStr::new("track"), pattern]).ok();
    assert_eq!(run.stdout_bytes(), b"Tracking \"\\xff*.dat\"\n", "{run}");
    let attrs = std::fs::read(repo.path().join(".gitattributes")).unwrap();
    assert_eq!(attrs, b"\xff*.dat filter=lfs diff=lfs merge=lfs -text\n");

    let run = repo.lfs(["track"]).ok();
    let listed = b"    \xff*.dat (.gitattributes)\n";
    assert!(
        run.stdout_bytes()
            .windows(listed.len())
            .any(|w| w == listed),
        "{run}"
    );

    let run = repo.lfs([OsStr::new("untrack"), pattern]).ok();
    assert_eq!(run.stdout_bytes(), b"Untracking \"\\xff*.dat\"\n", "{run}");
    let attrs = std::fs::read(repo.path().join(".gitattributes")).unwrap();
    assert_eq!(attrs, b"");
}
