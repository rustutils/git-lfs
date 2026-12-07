//! Generates the documentation and runs the shell tests.
//!
//! The man pages and the manual's command pages have one source: the
//! clap definitions in [`git_lfs::args`] and the hand-written sections
//! in [`git_lfs::man`], which are Markdown. [`gen_md`] writes the manual
//! pages and [`gen_man`] converts to groff. [`run_tests`] runs upstream's
//! shell suites.

use std::path::Path;

use clap::CommandFactory;
use git_lfs::args::Cli;
use git_lfs::man::extras_for;

mod groff;
mod markdown;
mod post_process;
mod render;
mod test;

pub use test::run as run_tests;

/// A page with no command behind it, such as the configuration reference
/// in section 5. All of its content comes from [`git_lfs::man`].
struct SyntheticPage {
    /// The page's name, such as `git-lfs-config`.
    name: &'static str,
    /// The man page section, such as `5` for file formats.
    section: &'static str,
    /// The summary in the NAME line.
    about: &'static str,
    /// The key to give [`extras_for`].
    extras_key: &'static str,
}

const SYNTHETIC_PAGES: &[SyntheticPage] = &[SyntheticPage {
    name: "git-lfs-config",
    section: "5",
    about: "Configuration options for git-lfs",
    extras_key: "config",
}];

/// A command with only the name and summary of `page`, for the
/// renderers. It has no `--help` or `--version`, so the page gets no
/// options section.
fn synthetic_command(page: &SyntheticPage) -> clap::Command {
    clap::Command::new(page.name)
        .about(page.about)
        .disable_help_flag(true)
        .disable_version_flag(true)
}

/// The page of one command: `git-lfs`, a subcommand such as
/// `git-lfs-fetch`, or a nested one such as `git-lfs-migrate-import`.
struct CommandPage {
    /// The page's name, such as `git-lfs-migrate-import`.
    page_name: String,
    /// The key to give [`extras_for`]: the name without `git-lfs-`, such
    /// as `migrate-import`, and empty for `git-lfs` itself.
    extras_key: String,
    /// The command the page documents.
    cmd: clap::Command,
}

/// The pages for `root` and every command below it.
///
/// The `help` subcommand that clap adds gets none.
fn command_pages(root: &clap::Command) -> Vec<CommandPage> {
    let mut out = Vec::new();
    out.push(CommandPage {
        page_name: "git-lfs".to_owned(),
        extras_key: String::new(),
        cmd: root.clone(),
    });
    collect_subcommands(root, "git-lfs", "", &mut out);
    out
}

fn collect_subcommands(
    cmd: &clap::Command,
    page_name: &str,
    extras_key: &str,
    out: &mut Vec<CommandPage>,
) {
    for sub in cmd.get_subcommands() {
        let sub_name = sub.get_name();
        if sub_name == "help" {
            continue;
        }
        let child_page = format!("{page_name}-{sub_name}");
        let child_key = if extras_key.is_empty() {
            sub_name.to_owned()
        } else {
            format!("{extras_key}-{sub_name}")
        };
        out.push(CommandPage {
            page_name: child_page.clone(),
            extras_key: child_key.clone(),
            cmd: sub.clone(),
        });
        collect_subcommands(sub, &child_page, &child_key, out);
    }
}

/// Write the man pages to `out`, creating it if it's missing.
///
/// There's a `git-lfs.1`, one page per subcommand, nested ones included,
/// such as `git-lfs-migrate-import.1`, and the pages in
/// `SYNTHETIC_PAGES`.
pub fn gen_man(out: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(out)?;
    let root = Cli::command();

    for page in command_pages(&root) {
        let path = out.join(format!("{}.1", page.page_name));
        let bytes =
            render::render_man(&page.page_name, page.cmd, extras_for(&page.extras_key), "1")?;
        std::fs::write(&path, bytes)?;
        eprintln!("wrote {}", path.display());
    }

    for page in SYNTHETIC_PAGES {
        let path = out.join(format!("{}.{}", page.name, page.section));
        let bytes = render::render_man(
            page.name,
            synthetic_command(page),
            extras_for(page.extras_key),
            page.section,
        )?;
        std::fs::write(&path, bytes)?;
        eprintln!("wrote {}", path.display());
    }
    Ok(())
}

/// Write the manual's command pages to `out`, creating it if it's
/// missing.
///
/// The pages are those of [`gen_man`], as Markdown.
pub fn gen_md(out: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(out)?;
    let root = Cli::command();

    for page in command_pages(&root) {
        let path = out.join(format!("{}.md", page.page_name));
        let body = render::render_md(&page.page_name, &page.cmd, extras_for(&page.extras_key));
        std::fs::write(&path, body)?;
        eprintln!("wrote {}", path.display());
    }

    for page in SYNTHETIC_PAGES {
        let path = out.join(format!("{}.md", page.name));
        let body = render::render_md(
            page.name,
            &synthetic_command(page),
            extras_for(page.extras_key),
        );
        std::fs::write(&path, body)?;
        eprintln!("wrote {}", path.display());
    }
    Ok(())
}
