//! Config entries from gix, in the form `git config --list` prints them.

use gix::bstr::ByteSlice;
use gix::config::Source;

use crate::config::ConfigList;

/// The entries of `file` that Git would list, in order.
///
/// Keys are in Git's canonical case: the section and the name in lower
/// case, the subsection as written. gix's own settings, which Git
/// doesn't have, are left out.
pub(super) fn list(file: &gix::config::File) -> ConfigList {
    let mut entries = ConfigList::new();
    for section in file.sections() {
        if matches!(section.meta().source, Source::Api | Source::EnvOverride) {
            continue;
        }
        let header = section.header();
        let mut prefix = header.name().to_str_lossy().to_ascii_lowercase();
        if let Some(sub) = header.subsection_name() {
            prefix.push('.');
            prefix.push_str(&sub.to_str_lossy());
        }
        for (name, value) in section.body() {
            entries.push((
                format!("{prefix}.{}", name.to_ascii_lowercase()),
                value.to_str_lossy().into_owned(),
            ));
        }
    }
    entries
}

/// The entries of the config file in `bytes`, or `None` if it doesn't
/// parse or includes another file, which the caller leaves to Git.
pub(super) fn parse(bytes: &[u8]) -> Option<ConfigList> {
    let meta = gix::config::file::Metadata::from(Source::Local);
    let file = gix::config::File::from_bytes_no_includes(bytes, meta, Default::default()).ok()?;
    let includes = file.sections().any(|section| {
        let name = section.header().name();
        name.eq_ignore_ascii_case(b"include") || name.eq_ignore_ascii_case(b"includeif")
    });
    (!includes).then(|| list(&file))
}

/// The settings in `GIT_CONFIG_PARAMETERS`, which `git -c` passes on, as
/// `key=value`, or `key` alone for a key without a value.
///
/// gix doesn't read the variable. `None` if it's set but doesn't parse.
pub(super) fn parameters() -> Option<Vec<Vec<u8>>> {
    match std::env::var_os("GIT_CONFIG_PARAMETERS") {
        None => Some(Vec::new()),
        Some(value) => parse_parameters(value.as_encoded_bytes()),
    }
}

/// Parse `GIT_CONFIG_PARAMETERS`: words quoted as by Git's `sq_quote`,
/// separated by spaces. Each is `'key'='value'`, `'key'` alone, or in
/// the older form `'key=value'`.
fn parse_parameters(mut input: &[u8]) -> Option<Vec<Vec<u8>>> {
    let mut settings = Vec::new();
    loop {
        input = input.trim_ascii_start();
        if input.is_empty() {
            return Some(settings);
        }
        let mut setting = quoted_word(&mut input)?;
        if let Some(rest) = input.strip_prefix(b"=") {
            input = rest;
            setting.push(b'=');
            if input.first() == Some(&b'\'') {
                setting.extend(quoted_word(&mut input)?);
            }
        }
        settings.push(setting);
    }
}

/// One word quoted as by Git's `sq_quote`, where `'` is written `'\''`
/// and `!` is written `'\!'`, taken from the start of `input`.
fn quoted_word(input: &mut &[u8]) -> Option<Vec<u8>> {
    let mut rest = input.strip_prefix(b"'")?;
    let mut word = Vec::new();
    loop {
        let end = rest.iter().position(|&b| b == b'\'')?;
        word.extend_from_slice(&rest[..end]);
        rest = &rest[end + 1..];
        match rest {
            [b'\\', c @ (b'\'' | b'!'), b'\'', tail @ ..] => {
                word.push(*c);
                rest = tail;
            }
            _ => break,
        }
    }
    *input = rest;
    Some(word)
}

#[cfg(test)]
mod tests {
    use super::super::Gitoxide;
    use super::parse_parameters;
    use crate::backend::{Backend, Shell};
    use crate::tests::commit_helper::init_repo;

    #[test]
    fn lists_config_as_git_does() {
        let tmp = init_repo();
        let dir = tmp.path();
        std::fs::write(
            dir.join("included.cfg"),
            "[lfs]\n\turl = https://included.example/\n",
        )
        .unwrap();
        let mut config = std::fs::OpenOptions::new()
            .append(true)
            .open(dir.join(".git/config"))
            .unwrap();
        std::io::Write::write_all(
            &mut config,
            concat!(
                "[Remote \"Origin\"]\n",
                "\tURL = https://example.com/r.git\n",
                "\tlfsUrl = \"https://quoted.example/ with space\"\n",
                "[lfs \"https://Host.example/\"]\n",
                "\taccess = basic\n",
                "[core]\n",
                "\tflag\n",
                "\tlong = one \\\n",
                "two\n",
                "\tescaped = \"tab\\there\"\n",
                "[include]\n",
                "\tpath = ../included.cfg\n",
                "[lfs]\n",
                "\tconcurrentTransfers = 3 ; a comment\n",
                "\tconcurrentTransfers = 4\n",
            )
            .as_bytes(),
        )
        .unwrap();
        drop(config);

        let shell = Shell::open(dir).0.config().unwrap();
        let (gitoxide, _) = Gitoxide::open(dir).unwrap();
        assert_eq!(gitoxide.config().unwrap(), shell);
    }

    #[test]
    fn parses_git_config_parameters() {
        let parsed = |s: &str| {
            parse_parameters(s.as_bytes()).map(|v| {
                v.iter()
                    .map(|w| String::from_utf8_lossy(w).into_owned())
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(parsed(""), Some(vec![]));
        assert_eq!(
            parsed("'lfs.url'='https://x/' 'core.flag' 'a.b'= 'old.style=v'"),
            Some(vec![
                "lfs.url=https://x/".into(),
                "core.flag".into(),
                "a.b=".into(),
                "old.style=v".into()
            ])
        );
        assert_eq!(
            parsed(r"'a.b'='it'\''s'\!''"),
            Some(vec!["a.b=it's!".into()])
        );
        assert_eq!(parsed("'unterminated"), None);
        assert_eq!(parsed("bare"), None);
    }

    #[test]
    fn reads_lfsconfig_as_git_does() {
        let tmp = init_repo();
        let dir = tmp.path();
        let lfsconfig = dir.join(".lfsconfig");
        std::fs::write(
            &lfsconfig,
            "[lfs]\n\turl = https://lfsconfig.example/\n[remote \"Origin\"]\n\tlfsurl = x\n",
        )
        .unwrap();
        let (gitoxide, _) = Gitoxide::open(dir).unwrap();
        let shell = Shell::open(dir).0;
        assert_eq!(
            gitoxide.config_file(&lfsconfig).unwrap(),
            shell.config_file(&lfsconfig).unwrap()
        );
        for revision in [":.lfsconfig", "HEAD:.lfsconfig", "HEAD", "nothing"] {
            assert_eq!(
                gitoxide.config_blob(revision).unwrap(),
                shell.config_blob(revision).unwrap(),
                "{revision} before adding"
            );
        }
        crate::tests::commit_helper::run(dir, &["add", ".lfsconfig"]);
        crate::tests::commit_helper::run(dir, &["commit", "-qm", "lfsconfig"]);
        for revision in [":.lfsconfig", "HEAD:.lfsconfig", "HEAD"] {
            assert_eq!(
                gitoxide.config_blob(revision).unwrap(),
                shell.config_blob(revision).unwrap(),
                "{revision} after committing"
            );
        }
    }
}
