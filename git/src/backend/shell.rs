//! The backend that runs `git`.

use std::path::{Path, PathBuf};
use std::process::Command;

use super::Backend;
use crate::config::{ConfigList, parse_list_entries};
use crate::error::{checked_output, output};
use crate::repo::Layout;
use crate::{CommandError, Error};

/// Runs `git -C <dir>` for each operation.
#[derive(Debug, Clone)]
pub(crate) struct Shell {
    cwd: PathBuf,
}

impl Shell {
    /// A backend that runs `git` in `cwd`.
    pub(crate) fn new(cwd: &Path) -> Self {
        Self {
            cwd: cwd.to_path_buf(),
        }
    }

    /// `git -C <cwd>`, ready for arguments.
    fn git(&self) -> Command {
        let mut command = Command::new("git");
        command.arg("-C").arg(&self.cwd);
        command
    }
}

impl Backend for Shell {
    fn layout(&self) -> Result<Layout, Error> {
        // `--show-toplevel` is last because it fails where there's no
        // working tree, after the others have been printed.
        let mut command = self.git();
        command.args([
            "rev-parse",
            "--absolute-git-dir",
            "--git-common-dir",
            "--is-bare-repository",
            "--show-toplevel",
        ]);
        let out = output(&mut command).map_err(|source| Error::FindRepository { source })?;
        let stderr = || String::from_utf8_lossy(&out.stderr).trim().to_owned();
        let mut lines = out
            .stdout
            .split(|&b| b == b'\n')
            .filter(|line| !line.is_empty());
        let (Some(git_dir), Some(common), Some(bare)) = (lines.next(), lines.next(), lines.next())
        else {
            return Err(Error::NotARepository(stderr()));
        };
        // The common directory can be relative to `cwd`, such as `.git`,
        // `.`, or `../.git`.
        let common = crate::path_from_bytes(common);
        let common = if common.is_absolute() {
            common
        } else {
            self.cwd.join(common)
        };
        let work_tree = match lines.next() {
            Some(root) if out.status.success() => Ok(crate::path_from_bytes(root)),
            _ => Err(Error::NoWorkTree(stderr())),
        };
        Ok(Layout {
            git_dir: crate::path_from_bytes(git_dir),
            common_dir: crate::path::clean(&common),
            bare: bare == b"true",
            work_tree,
        })
    }

    fn config(&self) -> Result<ConfigList, CommandError> {
        let mut command = self.git();
        command.args(["config", "--includes", "--list", "--null"]);
        let out = checked_output(&mut command)?;
        Ok(parse_list_entries(&out.stdout))
    }

    fn config_file(&self, path: &Path) -> Result<ConfigList, CommandError> {
        let dir = path.parent().unwrap_or(Path::new("."));
        let mut file = std::ffi::OsString::from("--file=");
        file.push(path.file_name().unwrap_or(path.as_os_str()));
        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(dir)
            .args(["config", "--includes"])
            .arg(file)
            .args(["--list", "--null"]);
        let out = checked_output(&mut command)?;
        Ok(parse_list_entries(&out.stdout))
    }

    fn config_blob(&self, revision: &str) -> Result<Option<ConfigList>, CommandError> {
        let blob = format!("--blob={revision}");
        let mut command = self.git();
        command.args(["config", "--includes", &blob, "--list", "--null"]);
        let out = output(&mut command)?;
        match out.status.code() {
            Some(0) => Ok(Some(parse_list_entries(&out.stdout))),
            _ => Ok(None),
        }
    }

    fn current_branch(&self) -> Result<Option<String>, CommandError> {
        let mut command = self.git();
        command.args(["symbolic-ref", "--quiet", "--short", "HEAD"]);
        let out = output(&mut command)?;
        match out.status.code() {
            Some(0) => {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                Ok((!s.is_empty()).then_some(s))
            }
            // 1 is a detached `HEAD`.
            Some(1) => Ok(None),
            _ => Err(CommandError::from_output(&command, &out)),
        }
    }

    fn remotes(&self) -> Result<Vec<String>, CommandError> {
        Ok(crate::run_git(&self.cwd, &["remote"])?
            .lines()
            .filter(|l| !l.is_empty())
            .map(str::to_owned)
            .collect())
    }
}
