//! Checks that the command pages in `docs/cmds/` are what
//! `cargo run -p xtask -- gen-md` writes.
//!
//! They change with the clap definitions and with `cli/src/man.rs`, and
//! are committed. The man pages are built into `target/man/` and aren't.

use std::collections::BTreeMap;

use tempfile::TempDir;

#[test]
fn docs_match_committed() {
    let tmp = TempDir::new().expect("tempdir");
    xtask::gen_md(tmp.path()).expect("gen_md");

    let workspace_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root");
    // The rest of `docs/` is written by hand.
    let docs = workspace_root.join("docs").join("cmds");

    let actual = read_dir_to_map(tmp.path());
    let committed = read_dir_to_map(&docs);

    let mut errors: Vec<String> = Vec::new();

    for (name, expected) in &actual {
        match committed.get(name) {
            None => errors.push(format!("docs/cmds/{name} is missing from the repo")),
            Some(found) if found != expected => {
                errors.push(format!("docs/cmds/{name} is out of date"));
            }
            _ => {}
        }
    }
    for name in committed.keys() {
        if !actual.contains_key(name) {
            errors.push(format!(
                "docs/cmds/{name} is committed but no longer generated. \
                 Delete it."
            ));
        }
    }

    if !errors.is_empty() {
        let summary = errors.join("\n  ");
        panic!(
            "docs/cmds/ is out of sync with the clap definitions or \
             cli/src/man.rs.\n\
             \n  {summary}\n\n\
             Re-run `cargo run -p xtask -- gen-md` and commit \
             the result.",
        );
    }
}

fn read_dir_to_map(dir: &std::path::Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let entries = match std::fs::read_dir(dir) {
        Ok(it) => it,
        Err(_) => return out,
    };
    for entry in entries.flatten() {
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".md") {
            continue;
        }
        if let Ok(bytes) = std::fs::read(entry.path()) {
            out.insert(name, bytes);
        }
    }
    out
}
