//! Crash logs: writing them, and `git lfs logs`, which lists, shows, and
//! clears them in `.git/lfs/logs`.
//!
//! A panic writes a log, as does a command that fails with an error that
//! [`error::unexpected`](crate::error::unexpected) picks out, such as a
//! server error. The shape is upstream's:
//!
//! ```text
//! git-lfs/<version> (rust)
//! <git --version>
//!
//! $ git-lfs <arguments>
//! <the error, or the panic and its backtrace>
//!
//! Current time in UTC:
//! 2026-12-06 08:09:31
//!
//! Environment:
//! <the GIT_ variables>
//! ```
//!
//! Upstream also lists `git lfs env`'s settings and the machine's IP
//! addresses. Log names are UTC timestamps with nanoseconds,
//! `YYYYMMDDTHHMMSS.NNNNNNNNN.log`, so sorting them by name sorts them by
//! time.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, thiserror::Error)]
pub enum LogsError {
    #[error(transparent)]
    Git(#[from] git_lfs_git::Error),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("Error reading log: {0}")]
    Read(String),
}

/// List the log names, oldest first.
pub fn list(repo: &git_lfs_git::Repo) -> Result<u8, LogsError> {
    let dir = log_dir(repo)?;
    for name in sorted_logs(&dir) {
        println!("{name}");
    }
    Ok(0)
}

/// Print the newest log.
pub fn last(repo: &git_lfs_git::Repo) -> Result<u8, LogsError> {
    let dir = log_dir(repo)?;
    let logs = sorted_logs(&dir);
    let Some(name) = logs.last() else {
        println!("No logs to show");
        return Ok(0);
    };
    show(repo, name)
}

/// Print the log called `name`.
///
/// A missing or unreadable log is a [`LogsError::Read`], which the
/// command reports with exit code 2, like upstream.
pub fn show(repo: &git_lfs_git::Repo, name: &str) -> Result<u8, LogsError> {
    let dir = log_dir(repo)?;
    let bytes = fs::read(dir.join(name)).map_err(|_| LogsError::Read(name.to_owned()))?;
    crate::stdio::write_stdout_bytes(&bytes);
    Ok(0)
}

/// Delete the log directory.
pub fn clear(repo: &git_lfs_git::Repo) -> Result<u8, LogsError> {
    let dir = log_dir(repo)?;
    if dir.exists() {
        fs::remove_dir_all(&dir)?;
    }
    println!("Cleared {}", dir.display());
    Ok(0)
}

/// Panic with a sample message, which writes a crash log.
pub fn boomtown() -> ! {
    panic!("Sample panic message: Sample error message: Sample wrapped error message");
}

/// Where [`crash`] writes, once the command has opened its repository.
static CRASH_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Write crash logs to `repo`'s log directory. Outside a repository,
/// none are written.
pub fn set_crash_dir(repo: &git_lfs_git::Repo) {
    if repo.exists()
        && let Ok(dir) = log_dir(repo)
    {
        CRASH_DIR.set(dir).ok();
    }
}

/// Write a crash log with `report`, and say where it is.
pub fn crash(report: &str) {
    let Some(dir) = CRASH_DIR.get() else {
        return;
    };
    match write_crash_log(dir, report) {
        Ok(path) => {
            eprintln!();
            eprintln!("Errors logged to '{}'.", path.display());
            eprintln!("Use `git lfs logs last` to view the log.");
        }
        Err(e) => eprintln!("Unable to log panic to '{}': {e}", dir.display()),
    }
}

fn write_crash_log(dir: &Path, report: &str) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let path = dir.join(format!("{}.log", panic_timestamp()));
    fs::write(&path, crash_log(report))?;
    Ok(path)
}

/// The text of a crash log with `report`.
fn crash_log(report: &str) -> String {
    let git_version = crate::git_version::output().unwrap_or_else(|| "git: <unknown>".to_owned());
    // Upstream logs the program's base name.
    let mut args = std::env::args_os();
    let prog = args
        .next()
        .and_then(|arg0| {
            Path::new(&arg0)
                .file_name()
                .map(|f| f.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "git-lfs".to_owned());
    let mut command = prog;
    for arg in args {
        command.push(' ');
        command.push_str(&arg.to_string_lossy());
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let (y, mo, d, h, mi, s) = epoch_to_ymdhms(secs);
    let mut env: Vec<String> = std::env::vars_os()
        .filter(|(k, _)| k.as_encoded_bytes().starts_with(b"GIT_"))
        .map(|(k, v)| format!("{}={}", k.to_string_lossy(), v.to_string_lossy()))
        .collect();
    env.sort();
    format!(
        "{}\n{git_version}\n\n$ {command}\n{}\n\nCurrent time in UTC:\n\
         {y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}\n\nEnvironment:\n{}",
        crate::version(),
        report.trim_end(),
        env.iter()
            .map(|line| format!("{line}\n"))
            .collect::<String>(),
    )
}

/// The log directory, which may not exist.
fn log_dir(repo: &git_lfs_git::Repo) -> Result<PathBuf, LogsError> {
    Ok(repo.lfs_dir()?.join("logs"))
}

/// The names of the files in `dir`, sorted, or none if it can't be read.
fn sorted_logs(dir: &Path) -> Vec<String> {
    let Ok(rd) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = rd
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        .collect();
    names.sort();
    names
}

/// The current UTC time as `YYYYMMDDTHHMMSS.NNNNNNNNN`.
///
/// Like upstream's `Format("20060102T150405.999999999")`, except that
/// upstream drops trailing zeros from the nanoseconds.
fn panic_timestamp() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let nanos = now.subsec_nanos();
    let secs = now.as_secs() as i64;
    let (y, mo, d, hr, mn, se) = epoch_to_ymdhms(secs);
    format!("{y:04}{mo:02}{d:02}T{hr:02}{mn:02}{se:02}.{nanos:09}")
}

/// Split Unix time into UTC year, month, day, hour, minute, and second.
fn epoch_to_ymdhms(secs: i64) -> (i32, u32, u32, u32, u32, u32) {
    const SECS_PER_DAY: i64 = 86_400;
    let days = secs.div_euclid(SECS_PER_DAY);
    let tod = secs.rem_euclid(SECS_PER_DAY);
    let hr = (tod / 3600) as u32;
    let mn = ((tod % 3600) / 60) as u32;
    let se = (tod % 60) as u32;

    // Days since 1970-01-01.
    let mut year = 1970;
    let mut remaining = days;
    loop {
        let dy = if is_leap(year) { 366 } else { 365 };
        if remaining < dy {
            break;
        }
        remaining -= dy;
        year += 1;
    }
    let months = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let mut month = 1u32;
    for (i, &dm) in months.iter().enumerate() {
        let days_in = if i == 1 && is_leap(year) { 29 } else { dm };
        if remaining < days_in {
            break;
        }
        remaining -= days_in;
        month += 1;
    }
    (year, month, remaining as u32 + 1, hr, mn, se)
}

fn is_leap(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_to_ymdhms_basics() {
        // 1970-01-01T00:00:00
        assert_eq!(epoch_to_ymdhms(0), (1970, 1, 1, 0, 0, 0));
        // 2000-01-01T00:00:00 = 946684800
        assert_eq!(epoch_to_ymdhms(946_684_800), (2000, 1, 1, 0, 0, 0));
        // 2024-02-29T12:00:00 (leap day)
        assert_eq!(epoch_to_ymdhms(1_709_208_000), (2024, 2, 29, 12, 0, 0));
    }
}
