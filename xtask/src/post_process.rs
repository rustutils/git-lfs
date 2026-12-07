//! Changes made to a page after it's rendered.
//!
//! - A code span in the help text becomes bold in a man page. Markdown
//!   keeps it.
//! - A reference to a man page, such as `git-lfs-config(5)` or
//!   `gitignore(5)`, becomes bold in a man page and a link in Markdown.
//!   Our own pages link to the page next to them, and Git's to
//!   <https://git-scm.com/docs/>.
//!
//! These work on the rendered text because clap_mangen renders the
//! options itself, with no hook for an argument's help text.
//!
//! In Markdown, a reference in a code span is left alone, but one in a
//! fenced code block is still linked.

use regex::Regex;
use std::sync::OnceLock;

/// Convert the code spans and man page references in a rendered man page.
pub fn for_groff(input: String) -> String {
    let s = transform_inline_code_groff(&input);
    transform_man_refs_groff(&s)
}

/// Link the man page references in a rendered Markdown page.
pub fn for_markdown(input: String) -> String {
    transform_man_refs_markdown(&input)
}

fn inline_code_re() -> &'static Regex {
    // A code span with single backticks, on one line.
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"`([^`\n]+)`").unwrap())
}

fn internal_ref_md_re() -> &'static Regex {
    // One of our pages, as Markdown has it.
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"\b(git-lfs-[a-z][a-z0-9-]*)\((1|5)\)").unwrap())
}

fn internal_ref_groff_re() -> &'static Regex {
    // One of our pages, as clap_mangen writes it, with `-` escaped as
    // `\-`. The whole reference is captured, to keep the escapes.
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(git\\-lfs\\-[a-z](?:[a-z0-9]|\\-)*\((?:1|5)\))").unwrap())
}

fn external_ref_re() -> &'static Regex {
    // The Git man pages we refer to.
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"\b(gitignore|gitattributes|gitconfig|git-worktree|git-clone)\((\d)\)").unwrap()
    })
}

fn transform_inline_code_groff(s: &str) -> String {
    inline_code_re().replace_all(s, r"\fB$1\fR").into_owned()
}

fn transform_man_refs_groff(s: &str) -> String {
    let s = internal_ref_groff_re()
        .replace_all(s, r"\fB$1\fR")
        .into_owned();
    external_ref_re()
        .replace_all(&s, r"\fB$1($2)\fR")
        .into_owned()
}

fn transform_man_refs_markdown(s: &str) -> String {
    map_outside_code_spans(s, |chunk| {
        let chunk = internal_ref_md_re().replace_all(chunk, r"[$1($2)](./$1.md)");
        external_ref_re()
            .replace_all(&chunk, r"[$1($2)](https://git-scm.com/docs/$1)")
            .into_owned()
    })
}

/// Apply `transform` to the parts of `s` outside code spans with single
/// backticks. The spans are kept as they are.
fn map_outside_code_spans(s: &str, transform: impl Fn(&str) -> String) -> String {
    let mut out = String::with_capacity(s.len());
    let mut buffer = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '`' {
            buffer.push(c);
            continue;
        }
        out.push_str(&transform(&buffer));
        buffer.clear();
        out.push('`');
        for c in chars.by_ref() {
            out.push(c);
            if c == '`' {
                break;
            }
        }
    }
    if !buffer.is_empty() {
        out.push_str(&transform(&buffer));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_code_to_groff() {
        let g = for_groff("invoke `git lfs fetch` first".to_owned());
        assert!(g.contains(r"\fBgit lfs fetch\fR"), "got: {g}");
    }

    #[test]
    fn inline_code_unmatched_backtick_passthrough() {
        let g = for_groff("price is $5 ` somewhere".to_owned());
        // A backtick with no closing one is kept.
        assert!(g.contains("price is $5 ` somewhere"), "got: {g}");
    }

    #[test]
    fn man_refs_groff_internal_escaped() {
        // clap_mangen escapes `-` as `\-`, and the escapes are kept.
        let g = for_groff(r"see git\-lfs\-config(5) and gitignore(5)".to_owned());
        assert!(g.contains(r"\fBgit\-lfs\-config(5)\fR"), "got: {g}");
        assert!(g.contains(r"\fBgitignore(5)\fR"), "got: {g}");
    }

    #[test]
    fn man_refs_markdown_internal() {
        let m = for_markdown("see git-lfs-config(5) and git-lfs-fetch(1)".to_owned());
        assert!(
            m.contains("[git-lfs-config(5)](./git-lfs-config.md)"),
            "got: {m}"
        );
        assert!(
            m.contains("[git-lfs-fetch(1)](./git-lfs-fetch.md)"),
            "got: {m}"
        );
    }

    #[test]
    fn man_refs_markdown_external() {
        let m = for_markdown("see gitignore(5) and gitattributes(5)".to_owned());
        assert!(
            m.contains("[gitignore(5)](https://git-scm.com/docs/gitignore)"),
            "got: {m}"
        );
        assert!(
            m.contains("[gitattributes(5)](https://git-scm.com/docs/gitattributes)"),
            "got: {m}"
        );
    }

    #[test]
    fn man_refs_markdown_skips_code_spans() {
        // A reference in a code span is not linked.
        let m = for_markdown("literal `git-lfs-config(5)` here".to_owned());
        assert!(m.contains("`git-lfs-config(5)`"), "got: {m}");
        assert!(!m.contains("](./git-lfs-config.md)"), "got: {m}");
    }

    #[test]
    fn man_refs_groff_unknown_section_skipped() {
        // Our pages are only in sections 1 and 5.
        let g = for_groff(r"imaginary git\-lfs\-thing(7) here".to_owned());
        assert!(g.contains(r"git\-lfs\-thing(7)"), "got: {g}");
        assert!(!g.contains(r"\fBgit\-lfs\-thing(7)\fR"), "got: {g}");
    }
}
