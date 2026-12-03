//! The commands Git runs as filters: `git lfs clean`, `git lfs smudge`
//! and `git lfs filter-process`.

use std::io::{self, BufWriter, Read, Write};
use std::path::Path;

use git_lfs_filter::{CleanExtension, SmudgeError, SmudgeExtension, smudge_with_fetch};

use crate::smudge_fetcher::SmudgeFetcher;
use crate::{env, fetch, install};

type Outcome = Result<u8, Box<dyn std::error::Error>>;

/// Run `git lfs clean`: content on stdin, its pointer on stdout.
pub fn clean(repo: &git_lfs_git::Repo, path: Option<&Path>) -> Outcome {
    if !require_stdin("This command should be run by the Git 'clean' filter") {
        return Ok(1);
    }
    let _ = install::try_install_hooks(repo);
    let store = crate::open_store(repo)?;
    // No `with_references`: clean only writes to the store.
    let stdin = io::stdin().lock();
    let mut input: Box<dyn Read> = Box::new(stdin);
    let mut output: Box<dyn Write> = Box::new(BufWriter::new(io::stdout().lock()));
    let extensions = collect_clean_extensions(repo.config());
    let path_str = path
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    git_lfs_filter::clean(&store, &mut input, &mut output, &path_str, &extensions)?;
    output.flush()?;
    Ok(0)
}

/// Run `git lfs smudge`: a pointer on stdin, its content on stdout.
///
/// With `skip` or `GIT_LFS_SKIP_SMUDGE`, the pointer is written back.
pub fn smudge(repo: &git_lfs_git::Repo, path: Option<&Path>, skip: bool) -> Outcome {
    if !require_stdin("This command should be run by the Git 'smudge' filter") {
        return Ok(1);
    }
    let _ = install::try_install_hooks(repo);
    let store = crate::open_store_with_alternates(repo)?;
    let stdin = io::stdin().lock();
    let mut input: Box<dyn Read> = Box::new(stdin);
    let mut output: Box<dyn Write> = Box::new(BufWriter::new(io::stdout().lock()));
    if skip || skip_smudge_env() {
        io::copy(&mut input, &mut output)?;
    } else {
        let mut fetcher = SmudgeFetcher::new(repo, &store);
        let smudge_extensions = collect_smudge_extensions(repo.config());
        let path_str = path
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        // A path that `lfs.fetchinclude` or `lfs.fetchexclude`
        // filters out gets the pointer, as in filter-process.
        let include_set = fetch::build_pattern_set(repo.config(), &[], "lfs.fetchinclude")?;
        let exclude_set = fetch::build_pattern_set(repo.config(), &[], "lfs.fetchexclude")?;
        let filter_passes =
            path.is_none_or(|p| fetch::path_passes_filter(Some(p), &include_set, &exclude_set));
        // Keep the input, so the pointer can be written out if the
        // download fails. Input that isn't a pointer can be a
        // large file, which goes to a temporary file.
        let mut input = git_lfs_filter::spool(&mut input, &store.tmp_dir())?;
        if !filter_passes {
            io::copy(&mut input, &mut output)?;
        } else {
            let result = smudge_with_fetch(
                &store,
                &mut input,
                &mut output,
                &path_str,
                &smudge_extensions,
                |p| fetcher.fetch_plain(p),
            );
            match result {
                Ok(_) => {}
                Err(e @ SmudgeError::FetchFailed { .. }) => {
                    // Like upstream, write the pointer instead.
                    io::Seek::rewind(&mut input)?;
                    io::copy(&mut input, &mut output)?;
                    output.flush()?;
                    if let Some(line) = e.download_error_line() {
                        eprintln!("{line}");
                    }
                    if !env::skip_download_errors(repo.config()) {
                        return Ok(2);
                    }
                }
                Err(e) => return Err(Box::new(e)),
            }
            fetcher.persist_access_mode();
        }
    }
    output.flush()?;
    Ok(0)
}

/// Run `git lfs filter-process`, Git's long-running filter protocol.
pub fn filter_process(repo: &git_lfs_git::Repo, skip: bool) -> Outcome {
    if !require_stdin("This command should be run by the Git filter process") {
        return Ok(1);
    }
    let _ = install::try_install_hooks(repo);
    let store = crate::open_store_with_alternates(repo)?;
    let mut fetcher = SmudgeFetcher::new(repo, &store);
    let stdin = io::stdin().lock();
    let stdout = io::stdout().lock();
    let clean_extensions = collect_clean_extensions(repo.config());
    let smudge_extensions = collect_smudge_extensions(repo.config());
    // Paths that `lfs.fetchinclude` or `lfs.fetchexclude`
    // filters out are smudged to the pointer, as upstream does.
    let include_set = fetch::build_pattern_set(repo.config(), &[], "lfs.fetchinclude")?;
    let exclude_set = fetch::build_pattern_set(repo.config(), &[], "lfs.fetchexclude")?;
    let path_filter = move |path: &str| -> bool {
        let p = std::path::Path::new(path);
        fetch::path_passes_filter(Some(p), &include_set, &exclude_set)
    };
    git_lfs_filter::filter_process(
        &store,
        stdin,
        stdout,
        |p, request| fetcher.fetch(p, request.treeish),
        skip || skip_smudge_env(),
        env::skip_download_errors(repo.config()),
        &clean_extensions,
        &smudge_extensions,
        &path_filter,
    )?;
    fetcher.persist_access_mode();
    Ok(0)
}

/// Check that stdin isn't a character device, such as a terminal or
/// `/dev/null`, which can't be what the command expects. If it is, print
/// why, with `purpose`, like upstream's `requireStdin`, and return false.
pub fn require_stdin(purpose: &str) -> bool {
    if stdin_is_char_device() {
        eprintln!("Cannot read from STDIN: {purpose}");
        return false;
    }
    true
}

fn stdin_is_char_device() -> bool {
    #[cfg(unix)]
    {
        use std::os::fd::AsFd;
        use std::os::unix::fs::FileTypeExt;
        let Ok(fd) = io::stdin().as_fd().try_clone_to_owned() else {
            return false;
        };
        std::fs::File::from(fd)
            .metadata()
            .is_ok_and(|m| m.file_type().is_char_device())
    }
    #[cfg(not(unix))]
    {
        io::IsTerminal::is_terminal(&io::stdin())
    }
}

/// Whether `GIT_LFS_SKIP_SMUDGE` is true, which makes smudge write
/// pointers instead of content.
fn skip_smudge_env() -> bool {
    git_lfs_git::config::env_bool("GIT_LFS_SKIP_SMUDGE", false)
}

/// The configured pointer extensions that have a clean command.
///
/// Extensions with a priority outside 0 to 9 are skipped, since a pointer
/// can't record them.
pub fn collect_clean_extensions(config: &git_lfs_git::Config) -> Vec<CleanExtension> {
    git_lfs_git::extension::list_extensions(config)
        .into_iter()
        .filter_map(|ext| {
            if ext.clean.trim().is_empty() {
                return None;
            }
            let priority = u8::try_from(ext.priority).ok().filter(|&p| p <= 9)?;
            Some(CleanExtension {
                name: ext.name,
                priority,
                command: ext.clean,
            })
        })
        .collect()
}

/// The configured pointer extensions that have a smudge command.
///
/// Extensions with a priority outside 0 to 9 are skipped, as in
/// [`collect_clean_extensions`].
pub fn collect_smudge_extensions(config: &git_lfs_git::Config) -> Vec<SmudgeExtension> {
    git_lfs_git::extension::list_extensions(config)
        .into_iter()
        .filter_map(|ext| {
            if ext.smudge.trim().is_empty() {
                return None;
            }
            let priority = u8::try_from(ext.priority).ok().filter(|&p| p <= 9)?;
            Some(SmudgeExtension {
                name: ext.name,
                priority,
                command: ext.smudge,
            })
        })
        .collect()
}
