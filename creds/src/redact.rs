//! `Debug` output that leaves secrets out.
//!
//! Public for git-lfs-api, which redacts its own types the same way. Not
//! part of the stable API.

/// A secret in `Debug` output: `<redacted>`, or `""` if it's empty.
pub struct Redacted<'a>(pub &'a str);

impl std::fmt::Debug for Redacted<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0.is_empty() {
            f.write_str("\"\"")
        } else {
            f.write_str("<redacted>")
        }
    }
}

/// Headers in `Debug` output, with their values redacted.
pub struct RedactedHeaders<'a>(pub &'a std::collections::HashMap<String, String>);

impl std::fmt::Debug for RedactedHeaders<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut names: Vec<&String> = self.0.keys().collect();
        names.sort();
        f.debug_map()
            .entries(
                names
                    .into_iter()
                    .map(|name| (name, Redacted(&self.0[name]))),
            )
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use crate::{Credentials, NetrcCredentialHelper, SshAuth};

    #[test]
    fn debug_output_leaves_out_secrets() {
        let mut creds = Credentials::new("alice", "hunter2");
        creds.credential = Some("tok-cred".into());
        creds.state = vec!["tok-state".into()];
        let auth = SshAuth {
            header: HashMap::from([("Authorization".into(), "Bearer tok-ssh".into())]),
            ..SshAuth::default()
        };
        let netrc =
            NetrcCredentialHelper::from_contents("machine host login bob password tok-netrc");
        let out = format!("{creds:?} {auth:?} {netrc:?}");
        for secret in ["hunter2", "tok-"] {
            assert!(!out.contains(secret), "{out}");
        }
        for kept in ["alice", "Authorization", "bob", "<redacted>"] {
            assert!(out.contains(kept), "{out}");
        }
        assert!(format!("{:?}", Credentials::new("", "")).contains(r#"password: """#));
    }
}
