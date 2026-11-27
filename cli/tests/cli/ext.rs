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
