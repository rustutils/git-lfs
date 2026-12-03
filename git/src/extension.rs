//! Pointer extension config.
//!
//! Extensions run external programs on each object during clean and
//! smudge, as described in [`docs/extensions.md`][ext]. Each is configured
//! with `lfs.extension.<name>.clean`, `.smudge` and `.priority`. Only
//! `priority` can come from `.lfsconfig`.
//!
//! [ext]: https://gitlab.com/rustutils/git-lfs/-/blob/master/docs/extensions.md

use std::collections::BTreeSet;

use crate::Config;

/// One configured extension.
///
/// Unset keys come back empty, and an unset or unparsable priority as 0,
/// as in upstream. Callers that run extensions must reject an empty
/// `clean` or `smudge` themselves.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct ExtensionConfig {
    pub name: String,
    /// Command for the clean filter.
    pub clean: String,
    /// Command for the smudge filter.
    pub smudge: String,
    /// Position in the chain. Lower runs first on clean.
    pub priority: i64,
}

/// Every configured extension, sorted by priority.
///
/// Extensions with the same priority are sorted by name. Upstream rejects
/// duplicate priorities, but this function returns them.
pub fn list_extensions(config: &Config) -> Vec<ExtensionConfig> {
    let mut extensions: Vec<ExtensionConfig> = list_extension_names(config)
        .into_iter()
        .map(|name| read_extension(config, &name))
        .collect();
    extensions.sort_by(|a, b| a.priority.cmp(&b.priority).then(a.name.cmp(&b.name)));
    extensions
}

/// The names of all configured extensions.
///
/// An extension that only `.lfsconfig` names is listed too, with its
/// priority and no commands.
pub fn list_extension_names(config: &Config) -> BTreeSet<String> {
    config
        .entries()
        .filter_map(|(key, _)| extension_name_from_key(key))
        .collect()
}

/// Get `<name>` from `lfs.extension.<name>.<key>`.
///
/// The name may contain dots, so this strips the known suffixes rather
/// than splitting on `.`.
fn extension_name_from_key(key: &str) -> Option<String> {
    let rest = key.strip_prefix("lfs.extension.")?;
    for suffix in [".clean", ".smudge", ".priority"] {
        if let Some(name) = rest.strip_suffix(suffix) {
            return Some(name.to_owned());
        }
    }
    None
}

fn read_extension(config: &Config, name: &str) -> ExtensionConfig {
    let lookup = |suffix: &str| -> String {
        config
            .get(&format!("lfs.extension.{name}.{suffix}"))
            .unwrap_or_default()
            .to_owned()
    };
    let clean = lookup("clean");
    let smudge = lookup("smudge");
    let priority = lookup("priority").parse::<i64>().unwrap_or(0);
    ExtensionConfig {
        name: name.to_owned(),
        clean,
        smudge,
        priority,
    }
}
