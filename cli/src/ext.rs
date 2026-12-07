//! `git lfs ext`: list the configured pointer extensions.
//!
//! Each extension is set by `lfs.extension.<name>.clean`,
//! `lfs.extension.<name>.smudge`, and `lfs.extension.<name>.priority`. The
//! output matches upstream's:
//! ```text
//! Extension: env-test
//!     clean = env-test-clean
//!     smudge = env-test-smudge
//!     priority = 0
//! ```

use git_lfs_git::Config;

/// Print every configured extension, in priority order.
///
/// As in upstream, two extensions with the same priority print that
/// instead, since their order isn't defined.
pub fn run(config: &Config) {
    let extensions = git_lfs_git::extension::list_extensions(config);
    if let Some(ext) = git_lfs_git::extension::duplicate_priority(&extensions) {
        println!("duplicate priority {} on {}", ext.priority, ext.name);
        return;
    }
    for ext in &extensions {
        print_ext(ext);
    }
}

/// Print the named extensions in argument order, or all of them if none
/// are named.
///
/// An unknown name prints a header with that name and empty fields.
/// Upstream prints an empty name in that header.
pub fn run_list(config: &Config, names: &[String]) {
    if names.is_empty() {
        return run(config);
    }
    let configured = git_lfs_git::extension::list_extensions(config);
    for name in names {
        match configured.iter().find(|e| e.name == *name) {
            Some(ext) => print_ext(ext),
            None => {
                let mut ext = git_lfs_git::extension::ExtensionConfig::default();
                ext.name = name.clone();
                print_ext(&ext);
            }
        }
    }
}

fn print_ext(ext: &git_lfs_git::extension::ExtensionConfig) {
    println!("Extension: {}", ext.name);
    println!("    clean = {}", ext.clean);
    println!("    smudge = {}", ext.smudge);
    println!("    priority = {}", ext.priority);
}
