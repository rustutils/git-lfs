//! Ctrl-C during a command.

use std::path::PathBuf;

use crate::harness::{Run, Test};

/// Run `git lfs fetch` with a standalone custom adapter that takes the
/// download and never answers, and send SIGINT once it has the download.
/// Returns the run and the directory where the adapter records the
/// `download` and `terminate` events it got.
fn interrupt_fetch(t: &Test) -> (Run, PathBuf) {
    use std::os::unix::fs::PermissionsExt;

    let repo = t.remote_with_file("interrupt", "a.dat");
    repo.remove_local_objects();
    let marks = t.dir().join("marks");
    std::fs::create_dir(&marks).unwrap();
    let script = format!(
        "#!/bin/sh\n\
         while IFS= read -r line; do\n\
         case \"$line\" in\n\
         *'\"init\"'*) echo '{{}}' ;;\n\
         *'\"download\"'*) touch '{marks}/download' ;;\n\
         *'\"terminate\"'*) touch '{marks}/terminate'; exit 0 ;;\n\
         esac\n\
         done\n",
        marks = marks.display()
    );
    let adapter = t.dir().join("adapter");
    std::fs::write(&adapter, script).unwrap();
    std::fs::set_permissions(&adapter, std::fs::Permissions::from_mode(0o755)).unwrap();
    for (key, value) in [
        ("lfs.customtransfer.hang.path", adapter.to_str().unwrap()),
        ("lfs.standalonetransferagent", "hang"),
    ] {
        repo.git(["config", key, value]).ok();
    }

    let download = marks.join("download");
    let run = repo
        .lfs_command()
        .args(["fetch"])
        .interrupt_when(move || download.exists())
        .run();
    (run, marks)
}

/// Ctrl-C ends a command with upstream's message and exit code 130.
#[test]
fn interrupt_exits_with_130() {
    let t = Test::new();
    let (run, _) = interrupt_fetch(&t);
    assert_eq!(run.code(), Some(130), "{run}");
    run.has("Exiting because of \"interrupt\" signal.");
}

/// Ctrl-C stops a custom adapter's transfer with `terminate`, so it can
/// clean up, before the command exits.
#[test]
fn interrupt_terminates_custom_adapter() {
    let t = Test::new();
    let (run, marks) = interrupt_fetch(&t);
    assert_eq!(run.code(), Some(130), "{run}");
    assert!(marks.join("terminate").exists(), "{run}");
}
