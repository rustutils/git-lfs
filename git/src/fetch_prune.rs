//! The `lfs.fetchrecent*` and `lfs.prune*` settings.
//!
//! Reads the same keys with the same defaults as upstream's
//! `NewFetchPruneConfig` in `lfs/config.go`.

use crate::Config;

/// Settings for `git lfs fetch --recent` and `git lfs prune`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FetchPruneConfig {
    /// `lfs.fetchrecentrefsdays`: fetch local refs other than `HEAD` with
    /// commits this many days old or newer. Default 7, and 0 means only
    /// `HEAD`.
    pub fetch_recent_refs_days: i64,
    /// `lfs.fetchrecentremoterefs`: apply
    /// [`Self::fetch_recent_refs_days`] to the remote's refs too. Default
    /// true.
    pub fetch_recent_refs_include_remotes: bool,
    /// `lfs.fetchrecentcommitsdays`: also fetch objects from commits this
    /// many days before each ref's latest commit. Default 0, which fetches
    /// only the ref itself.
    pub fetch_recent_commits_days: i64,
    /// `lfs.fetchrecentalways`: act as if `--recent` were always passed.
    /// Default false.
    pub fetch_recent_always: bool,
    /// `lfs.pruneoffsetdays`: days added to the fetch-recent windows when
    /// pruning. Objects outside the combined window can be pruned. Default
    /// 3.
    pub prune_offset_days: i64,
    /// `lfs.pruneverifyremotealways`: check that reachable objects exist
    /// on the remote before pruning them. Default false.
    pub prune_verify_remote_always: bool,
    /// `lfs.pruneverifyunreachablealways`: when verifying, check
    /// unreachable objects too. Default false.
    pub prune_verify_unreachable_always: bool,
    /// `lfs.pruneremotetocheck`: the remote checked for unpushed objects
    /// and verified against. Default `origin`.
    pub prune_remote_name: String,
}

impl FetchPruneConfig {
    /// Take the settings from `config`, with the defaults for unset
    /// keys.
    ///
    /// None of these keys are allowed in `.lfsconfig`, so in practice only
    /// git config is read. An unparsable number is read as the default.
    pub fn from_config(config: &Config) -> Self {
        let int = |key: &str, default: i64| -> i64 {
            config
                .get(key)
                .and_then(|s| s.parse().ok())
                .unwrap_or(default)
        };
        Self {
            fetch_recent_refs_days: int("lfs.fetchrecentrefsdays", 7),
            fetch_recent_refs_include_remotes: config.bool("lfs.fetchrecentremoterefs", true),
            fetch_recent_commits_days: int("lfs.fetchrecentcommitsdays", 0),
            fetch_recent_always: config.bool("lfs.fetchrecentalways", false),
            prune_offset_days: int("lfs.pruneoffsetdays", 3),
            prune_verify_remote_always: config.bool("lfs.pruneverifyremotealways", false),
            prune_verify_unreachable_always: config.bool("lfs.pruneverifyunreachablealways", false),
            prune_remote_name: config
                .get("lfs.pruneremotetocheck")
                .filter(|s| !s.is_empty())
                .unwrap_or("origin")
                .to_owned(),
        }
    }
}

/// The time `days` days before `time`, but not before the Unix epoch.
///
/// A negative count is none. A setting with a huge value then means
/// everything.
pub fn days_before(time: std::time::SystemTime, days: i64) -> std::time::SystemTime {
    let epoch = std::time::SystemTime::UNIX_EPOCH;
    let days = u64::try_from(days).unwrap_or(0);
    days.checked_mul(86_400)
        .and_then(|secs| time.checked_sub(std::time::Duration::from_secs(secs)))
        .map_or(epoch, |before| before.max(epoch))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::commit_helper;
    use std::path::Path;

    fn set(cwd: &Path, key: &str, value: &str) {
        std::process::Command::new("git")
            .arg("-C")
            .arg(cwd)
            .args(["config", key, value])
            .status()
            .unwrap();
    }

    #[test]
    fn defaults_match_upstream() {
        let tmp = commit_helper::init_repo();
        let cfg = FetchPruneConfig::from_config(&Config::load(tmp.path()).unwrap());
        assert_eq!(cfg.fetch_recent_refs_days, 7);
        assert!(cfg.fetch_recent_refs_include_remotes);
        assert_eq!(cfg.fetch_recent_commits_days, 0);
        assert!(!cfg.fetch_recent_always);
        assert_eq!(cfg.prune_offset_days, 3);
        assert!(!cfg.prune_verify_remote_always);
        assert!(!cfg.prune_verify_unreachable_always);
        assert_eq!(cfg.prune_remote_name, "origin");
    }

    #[test]
    fn reads_overrides() {
        let tmp = commit_helper::init_repo();
        set(tmp.path(), "lfs.fetchrecentrefsdays", "14");
        set(tmp.path(), "lfs.fetchrecentcommitsdays", "30");
        set(tmp.path(), "lfs.fetchrecentremoterefs", "false");
        set(tmp.path(), "lfs.fetchrecentalways", "yes");
        set(tmp.path(), "lfs.pruneoffsetdays", "0");
        set(tmp.path(), "lfs.pruneremotetocheck", "upstream");
        let cfg = FetchPruneConfig::from_config(&Config::load(tmp.path()).unwrap());
        assert_eq!(cfg.fetch_recent_refs_days, 14);
        assert_eq!(cfg.fetch_recent_commits_days, 30);
        assert!(!cfg.fetch_recent_refs_include_remotes);
        assert!(cfg.fetch_recent_always);
        assert_eq!(cfg.prune_offset_days, 0);
        assert_eq!(cfg.prune_remote_name, "upstream");
    }

    #[test]
    fn bool_accepts_git_styles() {
        let tmp = commit_helper::init_repo();
        for (raw, expected) in [
            ("true", true),
            ("TRUE", true),
            ("yes", true),
            ("On", true),
            ("1", true),
            ("false", false),
            ("no", false),
            ("OFF", false),
            ("0", false),
        ] {
            set(tmp.path(), "lfs.fetchrecentalways", raw);
            let cfg = FetchPruneConfig::from_config(&Config::load(tmp.path()).unwrap());
            assert_eq!(cfg.fetch_recent_always, expected, "raw={raw:?}");
        }
    }

    #[test]
    fn days_before_handles_any_count() {
        use std::time::{Duration, SystemTime};
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(10 * 86_400);
        let epoch = SystemTime::UNIX_EPOCH;
        assert_eq!(
            days_before(time, 3),
            epoch + Duration::from_secs(7 * 86_400)
        );
        assert_eq!(days_before(time, -1), time);
        // More than fits in 32 bits, which used to wrap around.
        assert_eq!(days_before(time, i64::from(u32::MAX) + 2), epoch);
        assert_eq!(days_before(time, i64::MAX), epoch);
    }
}
