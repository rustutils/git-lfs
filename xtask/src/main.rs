//! Generates the documentation and runs the shell tests.
//!
//! - `cargo xtask gen-man [<out-dir>]` writes the man pages, to
//!   `target/man/` by default.
//! - `cargo xtask gen-md [<out-dir>]` writes the manual's command pages,
//!   to `docs/cmds/` by default.
//! - `cargo xtask test [<suite>...] [--failures]` runs upstream's shell
//!   suites with `make` and prints a summary per suite. A suite is named
//!   `pull`, `t-pull`, or `t-pull.sh`. With no names, every suite runs.
//!
//! The work is in the `xtask` library, so the snapshot test can call it
//! without running this program.

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

#[derive(Parser)]
struct Args {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Generate man pages for `git-lfs` and every subcommand.
    GenMan {
        /// Output directory, created if missing.
        #[arg(default_value = "target/man")]
        out: PathBuf,
    },
    /// Generate the manual's command pages, in Markdown.
    GenMd {
        /// Output directory, created if missing. The snapshot test
        /// compares against the default.
        #[arg(default_value = "docs/cmds")]
        out: PathBuf,
    },
    /// Run upstream's shell suites and print a summary per suite.
    ///
    /// The output of `make` is printed as it comes.
    Test {
        /// Suites to run, as `pull`, `t-pull`, or `t-pull.sh`. All of
        /// them by default.
        suites: Vec<String>,
        /// The directory with the Makefile and the suites.
        #[arg(long, default_value = "tests")]
        dir: PathBuf,
        /// List the failing tests under each failing suite.
        #[arg(long)]
        failures: bool,
    },
}

fn main() -> ExitCode {
    match Args::parse().cmd {
        Cmd::GenMan { out } => to_exit(xtask::gen_man(&out)),
        Cmd::GenMd { out } => to_exit(xtask::gen_md(&out)),
        Cmd::Test {
            suites,
            dir,
            failures,
        } => match xtask::run_tests(&dir, &suites, failures) {
            Ok(0) => ExitCode::SUCCESS,
            Ok(code) => ExitCode::from(code.clamp(1, 255) as u8),
            Err(e) => {
                eprintln!("xtask: {e}");
                ExitCode::FAILURE
            }
        },
    }
}

fn to_exit(r: std::io::Result<()>) -> ExitCode {
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("xtask: {e}");
            ExitCode::FAILURE
        }
    }
}
