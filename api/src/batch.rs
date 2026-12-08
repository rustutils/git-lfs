//! Request transfer actions for LFS objects.
//!
//! The [batch spec] defines the format.
//!
//! [batch spec]: https://gitlab.com/rustutils/git-lfs-rs/-/blob/master/docs/api/batch.md

use std::collections::HashMap;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Deserializer, Serialize};

use crate::client::Client;
use crate::error::ApiError;
use crate::lenient::Unparsed;
use crate::models::Ref;
use git_lfs_pointer::Oid;

/// Deserialize an object size, rejecting negative values.
///
/// The error wording matches upstream, which `t-push.sh` checks.
fn deserialize_object_size<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    use serde::de::Error;
    let size = i64::deserialize(d)?;
    u64::try_from(size).map_err(|_| D::Error::custom(format!("invalid size (got: {size})")))
}

pub use git_lfs_creds::Operation;

/// One object the client wants to transfer.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[non_exhaustive]
pub struct ObjectSpec {
    /// Object ID, the SHA-256 of the content.
    pub oid: Oid,
    /// Size of the object in bytes.
    pub size: u64,
}

impl ObjectSpec {
    /// An object to request, by OID and size.
    pub fn new(oid: Oid, size: u64) -> Self {
        Self { oid, size }
    }
}

/// Request body for `POST /objects/batch`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[non_exhaustive]
pub struct BatchRequest {
    /// Whether to upload or download the objects.
    pub operation: Operation,
    /// Transfer adapters the client supports.
    ///
    /// Omitted from the request when empty, in which case the server assumes
    /// `basic`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub transfers: Vec<String>,
    /// Ref the objects belong to, for servers that authorize by ref.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub r#ref: Option<Ref>,
    /// The objects to transfer.
    pub objects: Vec<ObjectSpec>,
    /// Hash algorithm naming the objects.
    ///
    /// The server assumes `sha256` when it is absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash_algo: Option<String>,
}

impl BatchRequest {
    /// Build a request for `operation` over `objects`.
    ///
    /// `transfers`, `ref`, and `hash_algo` start empty.
    pub fn new(operation: Operation, objects: Vec<ObjectSpec>) -> Self {
        Self {
            operation,
            transfers: Vec::new(),
            r#ref: None,
            objects,
            hash_algo: None,
        }
    }

    /// Set the transfer adapters the client supports.
    #[must_use]
    pub fn with_transfers(mut self, transfers: impl IntoIterator<Item = String>) -> Self {
        self.transfers = transfers.into_iter().collect();
        self
    }

    /// Set the ref the objects belong to.
    #[must_use]
    pub fn with_ref(mut self, r: Ref) -> Self {
        self.r#ref = Some(r);
        self
    }
}

/// Response body from `POST /objects/batch`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[non_exhaustive]
pub struct BatchResponse {
    /// Transfer adapter the server picked. `None` means `basic`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transfer: Option<String>,
    /// One result per object in the request.
    pub objects: Vec<ObjectResult>,
    /// Hash algorithm naming the objects. `None` means `sha256`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash_algo: Option<String>,
}

/// Result for one object in a batch response.
///
/// Holds either `actions` or `error`. Neither means the server already has
/// the object, which happens on uploads.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[non_exhaustive]
pub struct ObjectResult {
    /// OID of the matching [`ObjectSpec`].
    ///
    /// An `Err` holds what the server sent when that isn't an OID, so one
    /// bad object doesn't fail the whole response.
    #[serde(with = "crate::lenient")]
    pub oid: Result<Oid, Unparsed<Oid>>,
    /// Size in bytes.
    ///
    /// The spec requires it, but some servers (including upstream's test
    /// server) omit it. It is then 0, and callers that need the size should
    /// take it from the request.
    #[serde(default, deserialize_with = "deserialize_object_size")]
    pub size: u64,
    /// Whether the action requests are already authenticated.
    ///
    /// When absent or false, the client should find credentials for the
    /// action URLs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authenticated: Option<bool>,
    /// What to do next for this object.
    ///
    /// Also accepted as `_links`, the name used by older servers.
    #[serde(default, alias = "_links", skip_serializing_if = "Option::is_none")]
    pub actions: Option<Actions>,
    /// Why the server can't transfer this object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ObjectError>,
}

impl BatchResponse {
    /// A response with `objects`, the `basic` transfer adapter and the
    /// default hash algorithm.
    pub fn new(objects: Vec<ObjectResult>) -> Self {
        Self {
            transfer: None,
            objects,
            hash_algo: None,
        }
    }
}

impl ObjectResult {
    /// A result for an object, with no actions and no error.
    pub fn new(oid: Oid, size: u64) -> Self {
        Self {
            oid: Ok(oid),
            size,
            authenticated: None,
            actions: None,
            error: None,
        }
    }

    /// Like [`new`](Self::new), for an OID as a server sent it, which
    /// needn't be valid.
    pub fn with_oid_text(oid: impl Into<String>, size: u64) -> Self {
        Self {
            oid: Unparsed::parse(oid.into()),
            ..Self::new(Oid::EMPTY, size)
        }
    }

    /// The OID as the server sent it, valid or not.
    pub fn oid_text(&self) -> std::borrow::Cow<'_, str> {
        match &self.oid {
            Ok(oid) => oid.to_string().into(),
            Err(unparsed) => unparsed.raw.as_str().into(),
        }
    }
}

/// Error for one object in a batch response.
///
/// The spec uses these codes: 404 (not found), 409 (hash algorithm
/// mismatch), 410 (removed by the owner), and 422 (validation error).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[non_exhaustive]
pub struct ObjectError {
    /// HTTP status code classifying the error.
    pub code: u32,
    /// Human-readable description.
    pub message: String,
}

/// Next actions the server returned for one object.
///
/// Download batches set `download`. Upload batches set `upload` and
/// optionally `verify`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[non_exhaustive]
pub struct Actions {
    /// Where to fetch the object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download: Option<Action>,
    /// Where to send the object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload: Option<Action>,
    /// Where to confirm an upload after it completes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verify: Option<Action>,
}

/// One request the transfer adapter should make.
///
/// Over HTTP, `href` is the URL and `header` holds the headers to send. Over
/// the pure SSH transfer protocol, `href` is empty and `id` and `token`
/// identify the granted action in follow-up commands.
///
/// Its `Debug` output leaves out the header values and the token.
#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[non_exhaustive]
pub struct Action {
    /// URL to request. Empty over pure SSH.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub href: String,
    /// Headers to send with the request, typically `Authorization`.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub header: HashMap<String, String>,
    /// Seconds from now until the action expires.
    ///
    /// Takes precedence over `expires_at` when both are set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_in: Option<i64>,
    /// RFC 3339 timestamp at which the action expires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    /// Pure SSH only: identifier the server gave this action.
    ///
    /// Sent back with `get-object`, `put-object`, and `verify-object` so the
    /// server can match the command to the action it granted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Pure SSH only: token sent back along with [`id`](Self::id).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

impl std::fmt::Debug for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use git_lfs_creds::redact::{Redacted, RedactedHeaders};
        f.debug_struct("Action")
            .field("href", &self.href)
            .field("header", &RedactedHeaders(&self.header))
            .field("expires_in", &self.expires_in)
            .field("expires_at", &self.expires_at)
            .field("id", &self.id)
            .field("token", &self.token.as_deref().map(Redacted))
            .finish()
    }
}

impl Action {
    /// Whether the action has expired, or will within `buffer` of `now`.
    ///
    /// A nonzero `expires_in` counts from `now` and takes precedence.
    /// Otherwise `expires_at` is used. An action with neither, or with an
    /// `expires_at` that doesn't parse, never expires.
    pub fn is_expired_within(&self, now: SystemTime, buffer: Duration) -> bool {
        self.expiration(now)
            .is_some_and(|expiration| expiration < now + buffer)
    }

    /// When the action expires, counting a relative `expires_in` from
    /// `now`.
    ///
    /// A negative `expires_in` gives the Unix epoch. `None` when the
    /// action never expires, as for
    /// [`is_expired_within`](Self::is_expired_within).
    pub fn expiration(&self, now: SystemTime) -> Option<SystemTime> {
        match (self.expires_in, self.expires_at.as_deref()) {
            (Some(secs), _) if secs != 0 => Some(if secs < 0 {
                SystemTime::UNIX_EPOCH
            } else {
                now.checked_add(Duration::from_secs(secs as u64))
                    .unwrap_or(SystemTime::UNIX_EPOCH)
            }),
            (_, Some(s)) => git_lfs_creds::parse_rfc3339(s),
            _ => None,
        }
    }
}

impl Client {
    /// Send a batch request to `POST /objects/batch`.
    ///
    /// A failure for a single object comes back as
    /// [`ObjectResult::error`], not as an `Err`.
    pub async fn batch(&self, req: &BatchRequest) -> Result<BatchResponse, ApiError> {
        // Over SSH, an upload batch needs upload-scoped auth and a download
        // batch needs download-scoped auth.
        let op = req.operation;
        self.post_json("objects/batch", req, op, self.batch_retries)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operation_serializes_lowercase() {
        let s = serde_json::to_string(&Operation::Download).unwrap();
        assert_eq!(s, "\"download\"");
    }

    #[test]
    fn request_skips_empty_optional_fields() {
        let req = BatchRequest::new(Operation::Download, vec![ObjectSpec::new(Oid::EMPTY, 10)]);
        let v = serde_json::to_value(&req).unwrap();
        assert!(v.get("transfers").is_none());
        assert!(v.get("ref").is_none());
        assert!(v.get("hash_algo").is_none());
    }

    #[test]
    fn parses_canonical_download_response() {
        let body = r#"{
            "transfer": "basic",
            "objects": [{
                "oid": "1111111",
                "size": 123,
                "authenticated": true,
                "actions": {
                    "download": {
                        "href": "https://some-download.com",
                        "header": { "Key": "value" },
                        "expires_at": "2016-11-10T15:29:07Z"
                    }
                }
            }],
            "hash_algo": "sha256"
        }"#;
        let resp: BatchResponse = serde_json::from_str(body).unwrap();
        assert_eq!(resp.transfer.as_deref(), Some("basic"));
        let obj = &resp.objects[0];
        assert_eq!(obj.authenticated, Some(true));
        let action = obj.actions.as_ref().unwrap().download.as_ref().unwrap();
        assert_eq!(action.href, "https://some-download.com");
        assert_eq!(action.header.get("Key").unwrap(), "value");
        assert!(action.expires_in.is_none());
    }

    #[test]
    fn action_with_no_expiry_never_expires() {
        let action = Action::default();
        let action = Action {
            href: "x".into(),
            ..action
        };
        assert!(!action.is_expired_within(SystemTime::now(), Duration::from_secs(5)));
    }

    #[test]
    fn action_with_negative_expires_in_is_expired() {
        let action = Action {
            href: "x".into(),
            expires_in: Some(-5),
            ..Default::default()
        };
        assert!(action.is_expired_within(SystemTime::now(), Duration::from_secs(5)));
    }

    #[test]
    fn action_with_past_expires_at_is_expired() {
        let action = Action {
            href: "x".into(),
            expires_at: Some("2016-11-10T15:29:07Z".into()),
            ..Default::default()
        };
        assert!(action.is_expired_within(SystemTime::now(), Duration::from_secs(5)));
    }

    #[test]
    fn action_with_far_future_expires_at_is_not_expired() {
        let action = Action {
            href: "x".into(),
            expires_at: Some("2099-01-01T00:00:00Z".into()),
            ..Default::default()
        };
        assert!(!action.is_expired_within(SystemTime::now(), Duration::from_secs(5)));
    }

    #[test]
    fn action_expires_in_takes_precedence_over_expires_at() {
        // A past expires_at and a future expires_in: expires_in wins.
        let action = Action {
            href: "x".into(),
            expires_in: Some(3600),
            expires_at: Some("2016-11-10T15:29:07Z".into()),
            ..Default::default()
        };
        assert!(!action.is_expired_within(SystemTime::now(), Duration::from_secs(5)));
    }

    /// A malformed OID is kept as the server sent it, and written back
    /// the same.
    #[test]
    fn keeps_an_oid_that_does_not_parse() {
        let body = format!(
            r#"{{"objects":[{{"oid":"1111111","size":1}},{{"oid":"{}","size":2}}]}}"#,
            Oid::EMPTY
        );
        let resp: BatchResponse = serde_json::from_str(&body).unwrap();
        let unparsed = resp.objects[0].oid.as_ref().unwrap_err();
        assert_eq!(unparsed.raw, "1111111");
        assert!(std::error::Error::source(unparsed).is_some());
        assert_eq!(resp.objects[1].oid, Ok(Oid::EMPTY));
        assert_eq!(serde_json::to_string(&resp).unwrap(), body);
        assert_eq!(resp.objects[0], ObjectResult::with_oid_text("1111111", 1));
    }

    #[test]
    fn parses_per_object_error() {
        let body = r#"{
            "transfer": "basic",
            "objects": [{
                "oid": "1111111", "size": 123,
                "error": { "code": 404, "message": "Object does not exist" }
            }]
        }"#;
        let resp: BatchResponse = serde_json::from_str(body).unwrap();
        let err = resp.objects[0].error.as_ref().unwrap();
        assert_eq!(err.code, 404);
        assert_eq!(err.message, "Object does not exist");
    }

    #[test]
    fn parses_upload_already_present_no_actions() {
        let body = r#"{
            "objects": [{ "oid": "1111111", "size": 123 }]
        }"#;
        let resp: BatchResponse = serde_json::from_str(body).unwrap();
        let obj = &resp.objects[0];
        assert!(obj.actions.is_none());
        assert!(obj.error.is_none());
    }
}
