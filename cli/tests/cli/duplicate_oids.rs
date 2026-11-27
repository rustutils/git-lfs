//! `t-duplicate-oids.sh`.

use crate::harness::{Test, oid, pointer};

/// Two commits change the pointer's text, from the legacy version line to
/// the current one, but not its object.
#[test]
fn multiple_revs_with_same_oid_get_pushed_once() {
    let t = Test::new();
    let name = "multiple-revs-one-oid";
    let repo = t.remote_and_clone(name);
    repo.lfs(["track", "*.dat"]).ok();
    repo.git(["add", ".gitattributes"]).ok();
    repo.git(["commit", "-m", "initial commit"]).ok();
    let contents = "contents";
    let oid = oid(contents);
    let path = repo.local_object_path(&oid);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, contents).unwrap();

    let legacy = format!("version http://git-media.io/v/2\noid sha256:{oid}\nsize 8\n");
    for (text, message) in [
        (legacy, "commit legacy"),
        (pointer(&oid, 8), "commit latest"),
    ] {
        repo.write("a.dat", text);
        repo.git(["add", "a.dat"]).ok();
        repo.git(["commit", "-m", message]).ok();
    }

    repo.command("git")
        .args(["push", "origin", "main"])
        .merged()
        .run()
        .ok()
        .has("Uploading LFS objects: 100% (1/1), 8 B");

    t.assert_server_objects(name, &[&oid], &[]);
}
