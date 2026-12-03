//! URL rewriting with `url.<base>.insteadOf` and `pushInsteadOf`.
//!
//! With `git config url."https://github.com/".insteadOf gh:`, any URL that
//! starts with `gh:` is rewritten to start with `https://github.com/`
//! instead. LFS applies the same rewrite, so a setting like
//! `lfs.url = gh:org/repo` resolves the way `git fetch` would.
//!
//! The longest matching alias wins. When two entries give the same alias
//! different bases, the first one wins and a warning is printed, as in
//! upstream.

use std::collections::HashMap;

/// Base URL for each alias, from `url.<base>.insteadOf <alias>` entries.
pub type Aliases = HashMap<String, String>;

impl crate::Config {
    /// The `insteadOf` aliases, then the `pushInsteadOf` ones.
    ///
    /// Built once for this config, so the warning about an alias with
    /// two bases prints once.
    fn alias_maps(&self) -> &[Aliases; 2] {
        self.aliases.get_or_init(|| {
            ["insteadof", "pushinsteadof"].map(|suffix| {
                let entries: Vec<InsteadOf> = self
                    .entries()
                    .filter_map(|(key, value)| {
                        let base = key.strip_prefix("url.")?.strip_suffix(suffix)?;
                        Some(InsteadOf {
                            base: base.strip_suffix('.')?.to_owned(),
                            alias: value.to_owned(),
                        })
                    })
                    .collect();
                build_aliases(&entries)
            })
        })
    }

    /// The `url.<base>.insteadOf` aliases.
    pub fn aliases(&self) -> &Aliases {
        &self.alias_maps()[0]
    }

    /// The `url.<base>.pushInsteadOf` aliases.
    ///
    /// When none matches a push URL, [`aliases`](Self::aliases) apply,
    /// as in git.
    pub fn push_aliases(&self) -> &Aliases {
        &self.alias_maps()[1]
    }

    /// Rewrite `url` with the `insteadOf` aliases.
    pub fn rewrite_url(&self, url: &str) -> String {
        apply(self.aliases(), url)
    }

    /// Rewrite a push `url`, as git does.
    ///
    /// The `pushInsteadOf` aliases are tried first. If none matches, the
    /// `insteadOf` aliases are used.
    pub fn rewrite_push_url(&self, url: &str) -> String {
        try_apply(self.push_aliases(), url).unwrap_or_else(|| self.rewrite_url(url))
    }
}

/// Rewrite `url` with an alias map you already hold.
///
/// The longest alias that prefixes `url` is replaced with its base. With
/// no match, `url` is returned unchanged.
pub fn apply(aliases: &Aliases, url: &str) -> String {
    try_apply(aliases, url).unwrap_or_else(|| url.to_owned())
}

/// Like [`apply`], but `None` when no alias matches.
fn try_apply(aliases: &Aliases, url: &str) -> Option<String> {
    let mut best: Option<&str> = None;
    for alias in aliases.keys() {
        if !url.starts_with(alias.as_str()) {
            continue;
        }
        if best.is_none_or(|b| alias.len() > b.len()) {
            best = Some(alias);
        }
    }
    best.map(|alias| format!("{}{}", aliases[alias], &url[alias.len()..]))
}

/// One `url.<base>.insteadOf <alias>` or `pushInsteadOf` entry.
struct InsteadOf {
    base: String,
    alias: String,
}

/// Build the alias map from entries in config order.
///
/// When an alias appears again with a different base, the first base is
/// kept and a warning is logged once for that alias, as in upstream.
fn build_aliases(entries: &[InsteadOf]) -> Aliases {
    let mut map = Aliases::new();
    let mut warned: std::collections::HashSet<String> = Default::default();
    for entry in entries {
        if let Some(existing) = map.get(&entry.alias) {
            if existing != &entry.base && warned.insert(entry.alias.clone()) {
                log::warn!(
                    "warning: Multiple 'url.*.insteadof' keys with the same alias: {:?}",
                    entry.alias
                );
            }
            continue;
        }
        map.insert(entry.alias.clone(), entry.base.clone());
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_rewrites_with_the_longest_alias() {
        let pair = |k: &str, v: &str| (k.to_owned(), v.to_owned());
        let config = crate::Config::from_entries(
            [
                pair("url.https://github.com/.insteadOf", "gh:"),
                pair("url.https://github.com/.insteadOf", "hub:"),
                pair("url.https://github.com/org/.insteadOf", "gh:org/"),
                pair("url.ssh://git@github.com/.pushInsteadOf", "gh:"),
                pair("url.https://dotted.example.com/a.b/.insteadOf", "dot:"),
            ],
            [],
        );
        assert_eq!(config.rewrite_url("https://plain/x"), "https://plain/x");
        assert_eq!(
            config.rewrite_url("gh:other/repo"),
            "https://github.com/other/repo"
        );
        assert_eq!(
            config.rewrite_url("gh:org/repo"),
            "https://github.com/org/repo"
        );
        assert_eq!(
            config.rewrite_push_url("gh:org/repo"),
            "ssh://git@github.com/org/repo"
        );
        assert_eq!(config.rewrite_push_url("hub:x"), "https://github.com/x");
        assert_eq!(
            config.rewrite_url("dot:y"),
            "https://dotted.example.com/a.b/y"
        );
    }

    #[test]
    fn apply_returns_input_when_no_alias_matches() {
        let aliases = Aliases::new();
        assert_eq!(
            apply(&aliases, "https://github.com/foo"),
            "https://github.com/foo"
        );
    }

    #[test]
    fn apply_rewrites_simple_prefix() {
        let mut aliases = Aliases::new();
        aliases.insert("alias:".into(), "http://actual-url/".into());
        assert_eq!(apply(&aliases, "alias:rest"), "http://actual-url/rest");
    }

    #[test]
    fn apply_picks_longest_match() {
        let mut aliases = Aliases::new();
        // `alias` and `alias:` both prefix `alias:rest`, but the
        // longer match wins.
        aliases.insert("alias".into(), "http://wrong-url/".into());
        aliases.insert("alias:".into(), "http://actual-url/".into());
        assert_eq!(apply(&aliases, "alias:rest"), "http://actual-url/rest");
    }

    #[test]
    fn apply_does_not_rewrite_non_prefix() {
        let mut aliases = Aliases::new();
        aliases.insert("alias:".into(), "http://actual-url/".into());
        // Doesn't start with the alias, so left alone.
        assert_eq!(apply(&aliases, "badalias:rest"), "badalias:rest");
    }

    #[test]
    fn build_aliases_does_not_warn_on_duplicate_same_value() {
        // Two entries with the same alias and the same base are not a
        // conflict. (We can't capture stderr here, but we can at least
        // exercise the path and check the resulting map.)
        let entries = vec![
            InsteadOf {
                base: "https://host.example/domain/".into(),
                alias: "git@host.example:domain/".into(),
            },
            InsteadOf {
                base: "https://host.example/domain/".into(),
                alias: "git@host.example:domain/".into(),
            },
        ];
        let map = build_aliases(&entries);
        assert_eq!(map.len(), 1);
        assert_eq!(
            map["git@host.example:domain/"],
            "https://host.example/domain/"
        );
    }

    #[test]
    fn build_aliases_keeps_first_base_on_conflict() {
        let entries = vec![
            InsteadOf {
                base: "http://actual-url/".into(),
                alias: "alias:".into(),
            },
            InsteadOf {
                base: "http://dupe-url".into(),
                alias: "alias:".into(),
            },
        ];
        let map = build_aliases(&entries);
        assert_eq!(map["alias:"], "http://actual-url/");
    }

    #[test]
    fn build_aliases_handles_multiple_distinct_aliases() {
        let entries = vec![
            InsteadOf {
                base: "http://actual-url/".into(),
                alias: "alias:".into(),
            },
            InsteadOf {
                base: "http://actual-url/".into(),
                alias: "alias2:".into(),
            },
        ];
        let map = build_aliases(&entries);
        assert_eq!(map["alias:"], "http://actual-url/");
        assert_eq!(map["alias2:"], "http://actual-url/");
    }
}
