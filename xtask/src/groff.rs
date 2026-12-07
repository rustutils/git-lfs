//! Converts the Markdown of the hand-written sections to groff.
//!
//! It knows:
//!
//! - paragraphs
//! - bold and italic
//! - code spans and fenced code blocks
//! - bulleted and numbered lists, one level deep
//! - definition lists, as Pandoc writes them, which become `.TP`
//! - links
//!
//! Anything else is left out or comes through as plain text.

use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TagEnd};

/// Convert `md` to groff, to go inside a `.SH` section. The result ends
/// with a newline.
pub fn from_markdown(md: &str) -> String {
    let mut out = String::new();
    let mut state = State::default();
    let parser = Parser::new_ext(
        md,
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_DEFINITION_LIST,
    );
    for event in parser {
        handle(event, &mut state, &mut out);
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
    fold_punct_after_ue(out)
}

/// Move the punctuation after a link into the argument of its `.UE`.
///
/// `.UE .` puts the period right after the URL, where it would otherwise
/// start the next line. pulldown-cmark gives the punctuation as its own
/// text event after the link ends, so it's moved here, afterwards.
fn fold_punct_after_ue(mut s: String) -> String {
    // `escape` puts `\&` before a `.` or `'` that starts a line.
    let patterns: &[(&str, &str)] = &[
        (".UE\n\\&.", ".UE .\n"),
        (".UE\n\\&'", ".UE '\n"),
        (".UE\n,", ".UE ,\n"),
        (".UE\n;", ".UE ;\n"),
        (".UE\n:", ".UE :\n"),
        (".UE\n!", ".UE !\n"),
        (".UE\n?", ".UE ?\n"),
        (".UE\n)", ".UE )\n"),
    ];
    for (from, to) in patterns {
        s = s.replace(from, to);
    }
    s
}

#[derive(Default)]
struct State {
    /// The kind of list we're in, if any.
    list: Option<ListKind>,
    /// In a code block, where text is kept as it is.
    in_code_block: bool,
    /// In a heading.
    in_heading: bool,
    /// In the term of a definition list, where a `<br/>` becomes `.TQ`
    /// and not `.br`. `.TP` takes one line as the term, so `.br` would
    /// put the second line in the body.
    in_def_title: bool,
    /// Set after `.br` or `.TQ`, which already ended the line. The next
    /// soft break is then skipped: a blank line would start a paragraph.
    suppress_next_soft_break: bool,
    /// Set at the start of a list item. The item's first paragraph then
    /// gets no `.PP`, which would put its text on the line below the
    /// marker.
    suppress_next_paragraph: bool,
    /// In a link that got a `.UR`, and so needs a `.UE`. An autolink
    /// gets neither.
    in_inline_link: bool,
}

#[derive(Clone, Copy)]
enum ListKind {
    Bullet,
    /// With the next item's number. The list starts at the number the
    /// Markdown gives.
    Ordered(u64),
}

fn handle(event: Event<'_>, state: &mut State, out: &mut String) {
    match event {
        Event::Start(Tag::Paragraph) => {
            if state.suppress_next_paragraph {
                state.suppress_next_paragraph = false;
            } else {
                ensure_blank_separator(out);
                out.push_str(".PP\n");
            }
        }
        Event::End(TagEnd::Paragraph) if !out.ends_with('\n') => {
            out.push('\n');
        }

        Event::Start(Tag::Heading { .. }) => {
            ensure_blank_separator(out);
            out.push_str(".SS ");
            state.in_heading = true;
        }
        Event::End(TagEnd::Heading(_)) => {
            state.in_heading = false;
            out.push('\n');
        }

        Event::Start(Tag::Emphasis) => out.push_str("\\fI"),
        Event::End(TagEnd::Emphasis) => out.push_str("\\fR"),
        Event::Start(Tag::Strong) => out.push_str("\\fB"),
        Event::End(TagEnd::Strong) => out.push_str("\\fR"),

        Event::Start(Tag::List(start)) => {
            state.list = Some(match start {
                Some(n) => ListKind::Ordered(n),
                None => ListKind::Bullet,
            });
            ensure_blank_separator(out);
        }
        Event::End(TagEnd::List(_)) => {
            state.list = None;
        }
        Event::Start(Tag::Item) => {
            match state.list {
                Some(ListKind::Bullet) => out.push_str(".IP \\(bu 2\n"),
                Some(ListKind::Ordered(n)) => {
                    // The marker is quoted, so its `.` doesn't start a
                    // macro. A width of 4 fits two digits.
                    out.push_str(&format!(".IP \"{n}.\" 4\n"));
                    state.list = Some(ListKind::Ordered(n + 1));
                }
                None => out.push_str(".PP\n"),
            }
            state.suppress_next_paragraph = true;
        }
        Event::End(TagEnd::Item) => {
            // A tight list has no paragraph events to clear the flag,
            // and the paragraph after the list needs its `.PP`.
            state.suppress_next_paragraph = false;
            if !out.ends_with('\n') {
                out.push('\n');
            }
        }

        Event::Start(Tag::DefinitionList) => ensure_blank_separator(out),
        Event::End(TagEnd::DefinitionList) if !out.ends_with('\n') => {
            out.push('\n');
        }
        Event::Start(Tag::DefinitionListTitle) => {
            out.push_str(".TP\n");
            state.in_def_title = true;
        }
        Event::End(TagEnd::DefinitionListTitle) => {
            state.in_def_title = false;
            if !out.ends_with('\n') {
                out.push('\n');
            }
        }
        Event::Start(Tag::DefinitionListDefinition) => {}
        Event::End(TagEnd::DefinitionListDefinition) if !out.ends_with('\n') => {
            out.push('\n');
        }

        Event::Start(Tag::CodeBlock(_)) => {
            ensure_blank_separator(out);
            out.push_str(".PP\n.RS 4\n.nf\n");
            state.in_code_block = true;
        }
        Event::End(TagEnd::CodeBlock) => {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(".fi\n.RE\n");
            state.in_code_block = false;
        }

        Event::Code(code) => {
            // Bold, which every viewer renders.
            out.push_str("\\fB");
            out.push_str(&escape(&code));
            out.push_str("\\fR");
        }

        Event::Text(text) => {
            if state.in_code_block {
                // Kept as it is, except for a `.` that starts a line,
                // which groff would read as a macro.
                for line in text.split_inclusive('\n') {
                    if line.starts_with('.') {
                        out.push('\\');
                        out.push('&');
                    }
                    out.push_str(line);
                }
            } else {
                out.push_str(&escape(&text));
            }
        }

        Event::SoftBreak => {
            if state.suppress_next_soft_break {
                state.suppress_next_soft_break = false;
            } else {
                out.push('\n');
            }
        }
        Event::HardBreak => {
            out.push_str("\n.br\n");
            state.suppress_next_soft_break = true;
        }

        // A link becomes `.UR` and `.UE`. A terminal that supports
        // hyperlinks makes the text clickable, and others show the URL
        // after it in angle brackets. An autolink's text is the URL
        // already.
        Event::Start(Tag::Link {
            link_type,
            dest_url,
            ..
        }) => match link_type {
            LinkType::Autolink | LinkType::Email => {}
            _ => {
                out.push_str("\n.UR ");
                out.push_str(&dest_url);
                out.push('\n');
                state.in_inline_link = true;
            }
        },
        Event::End(TagEnd::Link) if state.in_inline_link => {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(".UE\n");
            state.in_inline_link = false;
        }

        // Only `<br/>` is known. In the term of a definition list it
        // becomes `.TQ`, which starts another term line. Elsewhere it's a
        // line break.
        Event::InlineHtml(html) => {
            let trimmed = html.trim().to_ascii_lowercase();
            if trimmed == "<br/>" || trimmed == "<br>" || trimmed == "<br />" {
                if state.in_def_title {
                    out.push_str("\n.TQ\n");
                } else {
                    out.push_str("\n.br\n");
                }
                state.suppress_next_soft_break = true;
            }
        }

        // Everything else is left out, such as images, tables and
        // footnotes.
        _ => {}
    }
}

/// End the current line, if there is one, so the next macro starts its
/// own.
fn ensure_blank_separator(out: &mut String) {
    if out.is_empty() {
        return;
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
}

/// Escape what groff would interpret: a `.` or `'` that starts a line,
/// backslashes, and hyphens.
fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for line in s.split_inclusive('\n') {
        if line.starts_with('.') || line.starts_with('\'') {
            // `\&` has no width, and keeps groff from reading the line as
            // a macro.
            out.push_str("\\&");
        }
        for c in line.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '-' => out.push_str("\\-"),
                _ => out.push(c),
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paragraph_renders_pp() {
        let g = from_markdown("hello world");
        assert!(g.contains(".PP\nhello world\n"));
    }

    #[test]
    fn bold_and_italic() {
        let g = from_markdown("**bold** and *italic*");
        assert!(g.contains("\\fBbold\\fR"));
        assert!(g.contains("\\fIitalic\\fR"));
    }

    #[test]
    fn inline_code() {
        let g = from_markdown("run `git lfs fetch`");
        assert!(g.contains("\\fBgit lfs fetch\\fR"));
    }

    #[test]
    fn code_block() {
        let g = from_markdown("```\ngit lfs fetch\n```");
        assert!(g.contains(".nf\ngit lfs fetch\n"));
        assert!(g.contains(".fi\n"));
    }

    #[test]
    fn bullet_list() {
        let g = from_markdown("- foo\n- bar");
        assert!(g.contains(".IP \\(bu 2\n"));
        assert!(g.contains("foo"));
        assert!(g.contains("bar"));
    }

    #[test]
    fn inline_link_uses_ur_ue_macros() {
        // The period after the link goes into the argument of `.UE`.
        let g = from_markdown("Report at our [issue tracker](https://example.com/issues).");
        assert!(g.contains(".UR https://example.com/issues\n"), "got: {g}");
        assert!(g.contains("issue tracker\n.UE .\n"), "got: {g}");
    }

    #[test]
    fn autolink_skips_ur_ue_wrapper() {
        // An autolink's text is the URL already.
        let g = from_markdown("See <https://example.com/foo>");
        assert!(g.contains("https://example.com/foo"), "got: {g}");
        assert!(!g.contains(".UR"), "got: {g}");
        assert!(!g.contains(".UE"), "got: {g}");
    }

    #[test]
    fn definition_list_multiline_title_via_br() {
        // A `<br/>` in a term starts another term line with `.TQ`, with
        // no blank line after it from the soft break that follows.
        let g = from_markdown(
            "`first line`<br/>\n\
             `second line`\n\
             :   body text here\n",
        );
        assert!(
            g.contains(".TP\n\\fBfirst line\\fR\n.TQ\n\\fBsecond line\\fR\n"),
            "got: {g}"
        );
        assert!(!g.contains(".TQ\n\n"), "got: {g}");
        assert!(g.contains("body text here"), "got: {g}");
    }

    #[test]
    fn definition_list() {
        let g = from_markdown(
            "GIT_LFS_SKIP_SMUDGE\n\
             :   When set, behaves as `--skip`.\n\
             \n\
             GIT_LFS_PROGRESS\n\
             :   Path to a progress log.\n",
        );
        // Each term gets a `.TP`, with its body on the next line.
        assert!(g.contains(".TP\nGIT_LFS_SKIP_SMUDGE\n"), "got: {g}");
        assert!(g.contains(".TP\nGIT_LFS_PROGRESS\n"), "got: {g}");
        // The code span in the body is bold.
        assert!(g.contains("When set, behaves as"), "got: {g}");
        assert!(g.contains("\\fB\\-\\-skip\\fR"), "got: {g}");
    }

    #[test]
    fn leading_dot_in_text_is_escaped() {
        let g = from_markdown(".gitignore is special");
        assert!(g.contains("\\&.gitignore"));
    }
}
