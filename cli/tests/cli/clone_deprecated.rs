//! `t-clone-deprecated.sh`.

use crate::harness::Test;

#[test]
fn clone_deprecated_on_new_versions_of_git() {
    let t = Test::new();
    let name = "clone-deprecated-recent-versions";
    t.remote(name);
    std::fs::create_dir(t.dir().join(name)).unwrap();

    t.repo(name)
        .lfs_command()
        .args(["clone", &t.remote_url(name)])
        .merged()
        .run()
        .ok()
        .has("WARNING: `git lfs clone` is deprecated and will not be updated")
        .has("`git clone` has been updated in upstream Git to have comparable");
}
