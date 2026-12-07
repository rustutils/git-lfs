//! The pointer extensions to run.

use std::ffi::OsString;
use std::path::Path;

use git_lfs_git::Config;

/// The commands of one configured pointer extension.
///
/// Clean runs each extension with a clean command, by priority, and
/// records each stage's input OID in the pointer. Smudge runs the ones the
/// pointer names in reverse, and checks each stage's output against the
/// recorded OID. An extension without a command for a filter is skipped
/// by that filter.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ExtensionCommands {
    /// Extension name, as configured under `lfs.extension.<name>`.
    pub name: String,
    /// Position in the chain, from 0 to 9. Lower runs first on clean.
    ///
    /// It's written into the pointer as the `N` in `ext-N-<name>`.
    pub priority: u8,
    /// Command from `lfs.extension.<name>.clean`, or empty.
    ///
    /// Commands are split on whitespace into a program and arguments,
    /// with no shell involved. `%f` is replaced with the working-tree
    /// path.
    pub clean: String,
    /// Command from `lfs.extension.<name>.smudge`, or empty.
    pub smudge: String,
}

impl ExtensionCommands {
    /// The extensions configured in `config`, by priority.
    ///
    /// Those with a priority outside 0 to 9 are left out, since a pointer
    /// can't record them.
    pub fn from_config(config: &Config) -> Vec<Self> {
        git_lfs_git::extension::list_extensions(config)
            .into_iter()
            .filter_map(|ext| {
                Some(Self {
                    priority: u8::try_from(ext.priority).ok().filter(|&p| p <= 9)?,
                    name: ext.name,
                    clean: ext.clean,
                    smudge: ext.smudge,
                })
            })
            .collect()
    }
}

/// How an extension that failed ended, from its exit code.
pub(crate) fn exit_text(code: Option<i32>) -> String {
    match code {
        Some(code) => format!("exited with code {code}"),
        None => "was killed by a signal".to_owned(),
    }
}

/// Split an extension's command into the program and its arguments,
/// with `%f` in each argument replaced by `path`, as upstream does.
///
/// Splitting comes first, so a path with spaces stays one argument.
/// `None` if the command is empty.
pub(crate) fn extension_command(command: &str, path: &Path) -> Option<(String, Vec<OsString>)> {
    let mut pieces = command.split_whitespace();
    let prog = pieces.next()?.to_owned();
    let args = pieces
        .map(|piece| {
            let mut arg = OsString::new();
            for (i, part) in piece.split("%f").enumerate() {
                if i > 0 {
                    arg.push(path);
                }
                arg.push(part);
            }
            arg
        })
        .collect();
    Some((prog, args))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_with_spaces_stays_one_argument() {
        let path = Path::new("my file.dat");
        let (prog, args) = extension_command("foo --file %f --flag=%f.%f", path).unwrap();
        assert_eq!(prog, "foo");
        assert_eq!(
            args,
            ["--file", "my file.dat", "--flag=my file.dat.my file.dat"]
        );
        assert!(extension_command("  ", path).is_none());
    }
}
