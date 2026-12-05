//! Integration tests for the API client, using wiremock to stand in for
//! a real LFS server. These tests cover the full HTTP path: request
//! building, header injection, JSON encoding, status-code handling, and
//! response decoding.

use std::sync::Arc;

use git_lfs_api::{
    ApiError, Auth, BatchRequest, BatchResponse, Client, CreateLockError, CreateLockRequest,
    DeleteLockRequest, ListLocksFilter, ObjectSpec, Operation, Ref, VerifyLocksRequest,
};
use git_lfs_creds::{Credentials, Helper, HelperError, Query};
use serde_json::json;
use url::Url;
use wiremock::matchers::{body_json, header, header_exists, method, path, query_param};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const LFS_MEDIA_TYPE: &str = "application/vnd.git-lfs+json";

fn client(server: &MockServer, auth: Auth) -> Client {
    let endpoint = Url::parse(&server.uri()).unwrap();
    Client::new(endpoint, auth)
}

// ---- batch ----------------------------------------------------------------

#[tokio::test]
async fn batch_download_happy_path() {
    let server = MockServer::start().await;

    let req_body = json!({
        "operation": "download",
        "objects": [{ "oid": "abc", "size": 10 }],
    });
    let resp_body = json!({
        "transfer": "basic",
        "objects": [{
            "oid": "abc", "size": 10, "authenticated": true,
            "actions": {
                "download": {
                    "href": "https://cdn.example/abc",
                    "header": { "Authorization": "Basic ..." },
                    "expires_in": 86400
                }
            }
        }]
    });

    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .and(header("Accept", LFS_MEDIA_TYPE))
        .and(header("Content-Type", LFS_MEDIA_TYPE))
        .and(body_json(&req_body))
        .respond_with(ResponseTemplate::new(200).set_body_json(&resp_body))
        .mount(&server)
        .await;

    let client = client(&server, Auth::None);
    let req = BatchRequest::new(Operation::Download, vec![ObjectSpec::new("abc", 10)]);
    let resp = client.batch(&req).await.unwrap();

    assert_eq!(resp.transfer.as_deref(), Some("basic"));
    assert_eq!(resp.objects.len(), 1);
    let obj = &resp.objects[0];
    assert_eq!(obj.oid, "abc");
    assert_eq!(obj.authenticated, Some(true));
    let dl = obj.actions.as_ref().unwrap().download.as_ref().unwrap();
    assert_eq!(dl.href, "https://cdn.example/abc");
    assert_eq!(dl.expires_in, Some(86400));
}

#[tokio::test]
async fn batch_sends_optional_fields_when_set() {
    let server = MockServer::start().await;

    let req_body = json!({
        "operation": "upload",
        "transfers": ["basic"],
        "ref": { "name": "refs/heads/main" },
        "objects": [{ "oid": "abc", "size": 10 }],
    });

    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .and(body_json(&req_body))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "transfer": "basic",
            "objects": [{ "oid": "abc", "size": 10 }]
        })))
        .mount(&server)
        .await;

    let client = client(&server, Auth::None);
    let req = BatchRequest::new(Operation::Upload, vec![ObjectSpec::new("abc", 10)])
        .with_transfers(["basic".to_string()])
        .with_ref(Ref::new("refs/heads/main"));
    client.batch(&req).await.unwrap();
}

#[tokio::test]
async fn batch_per_object_error_is_decoded_not_an_apierror() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "objects": [{
                "oid": "abc", "size": 10,
                "error": { "code": 404, "message": "Object does not exist" }
            }]
        })))
        .mount(&server)
        .await;

    let client = client(&server, Auth::None);
    let resp = client
        .batch(&BatchRequest::new(
            Operation::Download,
            vec![ObjectSpec::new("abc", 10)],
        ))
        .await
        .unwrap();

    let err = resp.objects[0].error.as_ref().unwrap();
    assert_eq!(err.code, 404);
}

#[tokio::test]
async fn batch_unauthorized_carries_lfs_authenticate_header() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(
            ResponseTemplate::new(401)
                .insert_header("LFS-Authenticate", "Basic realm=\"Git LFS\"")
                .set_body_json(json!({ "message": "Credentials needed" })),
        )
        .mount(&server)
        .await;

    let client = client(&server, Auth::None);
    let err = client
        .batch(&BatchRequest::new(Operation::Download, vec![]))
        .await
        .unwrap_err();

    assert!(err.is_unauthorized());
    match err {
        git_lfs_api::ApiError::Status {
            lfs_authenticate,
            body,
            ..
        } => {
            assert_eq!(lfs_authenticate.as_deref(), Some("Basic realm=\"Git LFS\""));
            assert_eq!(body.unwrap().message, "Credentials needed");
        }
        other => panic!("expected Status, got {other:?}"),
    }
}

#[tokio::test]
async fn batch_404_without_body_is_still_typed() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(404).set_body_string(""))
        .mount(&server)
        .await;

    let client = client(&server, Auth::None);
    let err = client
        .batch(&BatchRequest::new(Operation::Download, vec![]))
        .await
        .unwrap_err();
    assert!(err.is_not_found());
}

#[tokio::test]
async fn batch_with_an_unparsable_body_names_the_request() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(200).set_body_string("{"))
        .mount(&server)
        .await;

    let err = client(&server, Auth::None)
        .batch(&BatchRequest::new(Operation::Download, vec![]))
        .await
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        format!(
            "Unable to parse HTTP response for POST {}/objects/batch",
            server.uri()
        )
    );
    let source = std::error::Error::source(&err).unwrap();
    assert_eq!(source.to_string(), "the body isn't the expected JSON");
    assert!(!err.is_retryable());
}

/// The status of a failed batch request answered with `status`.
async fn batch_error(status: u16) -> ApiError {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(status))
        .mount(&server)
        .await;
    client(&server, Auth::None)
        .batch(&BatchRequest::new(Operation::Download, vec![]))
        .await
        .unwrap_err()
}

#[tokio::test]
async fn busy_and_server_errors_are_retryable() {
    for status in [408, 429, 500, 503] {
        assert!(batch_error(status).await.is_retryable(), "{status}");
    }
    for status in [400, 404, 422] {
        assert!(!batch_error(status).await.is_retryable(), "{status}");
    }
}

#[tokio::test]
async fn batch_that_fails_to_connect_is_sent_again() {
    // Accept and drop connections, counting them.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    let accepted = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = accepted.clone();
    tokio::spawn(async move {
        loop {
            let (sock, _) = listener.accept().await.unwrap();
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            drop(sock);
        }
    });

    let err = Client::new(endpoint, Auth::None)
        .with_batch_retries(2)
        .batch(&BatchRequest::new(Operation::Download, vec![]))
        .await
        .unwrap_err();
    assert!(matches!(err, ApiError::Transport(_)), "{err}");
    // Retried by the client, so not again by the caller.
    assert!(!err.is_retryable());
    assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 3);
}

#[tokio::test]
async fn auth_basic_is_sent_on_the_wire() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        // base64("alice:secret") = "YWxpY2U6c2VjcmV0"
        .and(header("Authorization", "Basic YWxpY2U6c2VjcmV0"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"objects": []})))
        .mount(&server)
        .await;

    let client = client(
        &server,
        Auth::Basic {
            username: "alice".into(),
            password: "secret".into(),
        },
    );
    client
        .batch(&BatchRequest::new(Operation::Download, vec![]))
        .await
        .unwrap();
}

#[tokio::test]
async fn auth_bearer_is_sent_on_the_wire() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .and(header("Authorization", "Bearer abc.def.ghi"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"objects": []})))
        .mount(&server)
        .await;

    let client = client(&server, Auth::Bearer("abc.def.ghi".into()));
    client
        .batch(&BatchRequest::new(Operation::Download, vec![]))
        .await
        .unwrap();
}

#[tokio::test]
async fn endpoint_with_subpath_preserves_prefix() {
    // Endpoint = http://host/foo/bar.git/info/lfs (typical real-world shape).
    // Per RFC 3986 join semantics, a relative subpath only joins cleanly
    // when the base ends with a slash; the client adds one if needed.
    let server = MockServer::start().await;
    let endpoint = Url::parse(&format!("{}/foo/bar.git/info/lfs", server.uri())).unwrap();
    let client = Client::new(endpoint, Auth::None);

    Mock::given(method("POST"))
        .and(path("/foo/bar.git/info/lfs/objects/batch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"objects": []})))
        .mount(&server)
        .await;

    client
        .batch(&BatchRequest::new(Operation::Download, vec![]))
        .await
        .unwrap();
}

// ---- locks ---------------------------------------------------------------

#[tokio::test]
async fn create_lock_happy_path() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/locks"))
        .and(body_json(json!({
            "path": "foo/bar.zip",
            "ref": { "name": "refs/heads/feat" }
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({
            "lock": {
                "id": "uuid-1", "path": "foo/bar.zip",
                "locked_at": "2016-05-17T15:49:06+00:00",
                "owner": { "name": "Jane Doe" }
            }
        })))
        .mount(&server)
        .await;

    let client = client(&server, Auth::None);
    let req = CreateLockRequest::new("foo/bar.zip").with_ref(Ref::new("refs/heads/feat"));
    let lock = client.create_lock(&req).await.unwrap();
    assert_eq!(lock.id, "uuid-1");
    assert_eq!(lock.owner.unwrap().name, "Jane Doe");
}

/// A successful create-lock response with neither a lock nor a message is
/// an error, not a lock.
#[tokio::test]
async fn create_lock_without_lock_or_message_is_an_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/locks"))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({})))
        .mount(&server)
        .await;

    let client = client(&server, Auth::None);
    let err = client
        .create_lock(&CreateLockRequest::new("a.bin"))
        .await
        .unwrap_err();
    let chain = std::iter::successors(Some(&err as &dyn std::error::Error), |e| e.source())
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(" -> ");
    assert!(chain.contains("lock or message"), "{chain}");
}

/// A gzipped response is decompressed, as for every other request.
#[tokio::test]
async fn create_lock_reads_a_gzipped_response() {
    use std::io::Write;

    let body = json!({
        "lock": {
            "id": "uuid-1", "path": "foo/bar.zip",
            "locked_at": "2016-05-17T15:49:06+00:00"
        }
    });
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(body.to_string().as_bytes()).unwrap();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/locks"))
        .respond_with(
            ResponseTemplate::new(201)
                .insert_header("Content-Encoding", "gzip")
                .set_body_raw(gz.finish().unwrap(), "application/vnd.git-lfs+json"),
        )
        .mount(&server)
        .await;

    let client = client(&server, Auth::None);
    let lock = client
        .create_lock(&CreateLockRequest::new("foo/bar.zip"))
        .await
        .unwrap();
    assert_eq!(lock.id, "uuid-1");
}

#[tokio::test]
async fn create_lock_conflict_returns_existing_lock() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/locks"))
        .respond_with(ResponseTemplate::new(409).set_body_json(json!({
            "lock": {
                "id": "existing", "path": "foo/bar.zip",
                "locked_at": "2016-01-01T00:00:00Z",
                "owner": { "name": "Other Person" }
            },
            "message": "already created lock",
            "request_id": "abc"
        })))
        .mount(&server)
        .await;

    let client = client(&server, Auth::None);
    let req = CreateLockRequest::new("foo/bar.zip");
    let err = client.create_lock(&req).await.unwrap_err();

    match err {
        CreateLockError::Conflict { existing, message } => {
            let existing = existing.expect("existing lock attached to 409");
            assert_eq!(existing.id, "existing");
            assert_eq!(existing.owner.unwrap().name, "Other Person");
            assert_eq!(message, "already created lock");
        }
        other => panic!("expected Conflict, got {other:?}"),
    }
}

/// A rate-limited or failed lock creation keeps the server's `Retry-After`
/// and error message, like every other API call.
#[tokio::test]
async fn create_lock_error_keeps_retry_after() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/locks"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("Retry-After", "7")
                .set_body_json(json!({ "message": "slow down" })),
        )
        .mount(&server)
        .await;

    let client = client(&server, Auth::None);
    let err = client
        .create_lock(&CreateLockRequest::new("foo/bar.zip"))
        .await
        .unwrap_err();
    let CreateLockError::Api(err) = err else {
        panic!("expected an API error, got {err:?}");
    };
    assert_eq!(err.retry_after(), Some(std::time::Duration::from_secs(7)));
    assert!(err.to_string().contains("slow down"), "{err}");
}

#[tokio::test]
async fn create_lock_403_falls_through_to_apierror() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/locks"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({
            "message": "You must have push access"
        })))
        .mount(&server)
        .await;

    let client = client(&server, Auth::None);
    let err = client
        .create_lock(&CreateLockRequest::new("a"))
        .await
        .unwrap_err();
    match err {
        CreateLockError::Api(api) => assert!(api.is_forbidden()),
        other => panic!("expected Api, got {other:?}"),
    }
}

#[tokio::test]
async fn list_locks_sends_only_set_filters() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/locks"))
        .and(query_param("path", "foo.bin"))
        .and(query_param("limit", "50"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "locks": [{
                "id": "u1", "path": "foo.bin",
                "locked_at": "2016-05-17T15:49:06+00:00"
            }],
            "next_cursor": "next"
        })))
        .mount(&server)
        .await;

    let client = client(&server, Auth::None);
    let mut filter = ListLocksFilter::default();
    filter.path = Some("foo.bin".into());
    filter.limit = Some(50);
    let list = client.list_locks(&filter).await.unwrap();
    assert_eq!(list.locks.len(), 1);
    assert_eq!(list.next_cursor.as_deref(), Some("next"));
}

#[tokio::test]
async fn verify_locks_partitions_ours_and_theirs() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/locks/verify"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ours": [{
                "id": "u1", "path": "a", "locked_at": "2020-01-01T00:00:00Z",
                "owner": { "name": "me" }
            }],
            "theirs": [{
                "id": "u2", "path": "b", "locked_at": "2020-01-02T00:00:00Z",
                "owner": { "name": "them" }
            }]
        })))
        .mount(&server)
        .await;

    let client = client(&server, Auth::None);
    let resp = client
        .verify_locks(&VerifyLocksRequest::default())
        .await
        .unwrap();
    assert_eq!(resp.ours.len(), 1);
    assert_eq!(resp.theirs.len(), 1);
    assert_eq!(resp.ours[0].owner.as_ref().unwrap().name, "me");
}

#[tokio::test]
async fn verify_locks_404_signals_locking_unsupported() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/locks/verify"))
        .respond_with(ResponseTemplate::new(404).set_body_json(json!({"message": "Not found"})))
        .mount(&server)
        .await;

    let client = client(&server, Auth::None);
    let err = client
        .verify_locks(&VerifyLocksRequest::default())
        .await
        .unwrap_err();
    assert!(err.is_not_found());
}

#[tokio::test]
async fn delete_lock_path_includes_id() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/locks/some-uuid/unlock"))
        .and(body_json(json!({ "force": true })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "lock": { "id": "some-uuid", "path": "x", "locked_at": "2020-01-01T00:00:00Z" }
        })))
        .mount(&server)
        .await;

    let client = client(&server, Auth::None);
    let mut req = DeleteLockRequest::default();
    req.force = true;
    let lock = client.delete_lock("some-uuid", &req).await.unwrap();
    assert_eq!(lock.id, "some-uuid");
}

#[tokio::test]
async fn delete_lock_id_is_url_encoded() {
    let server = MockServer::start().await;
    // id "weird/id" must reach the server as %2F so it doesn't become a
    // separate path segment.
    Mock::given(method("POST"))
        .and(path("/locks/weird%2Fid/unlock"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "lock": { "id": "weird/id", "path": "x", "locked_at": "2020-01-01T00:00:00Z" }
        })))
        .mount(&server)
        .await;

    let client = client(&server, Auth::None);
    client
        .delete_lock("weird/id", &DeleteLockRequest::default())
        .await
        .unwrap();
}

// ---- credential helper retry loop -----------------------------------------

/// Stub `Helper` that hands out a static set of credentials and records
/// every approve/reject call. Used by the tests below to verify the
/// retry/approve/reject lifecycle without actually shelling out.
#[derive(Default)]
struct StubHelper {
    answer: std::sync::Mutex<Option<Credentials>>,
    approves: std::sync::Mutex<Vec<(Query, Credentials)>>,
    rejects: std::sync::Mutex<Vec<(Query, Credentials)>>,
}

impl StubHelper {
    fn with(answer: Credentials) -> Arc<Self> {
        Arc::new(Self {
            answer: std::sync::Mutex::new(Some(answer)),
            ..Default::default()
        })
    }
    fn empty() -> Arc<Self> {
        Arc::new(Self::default())
    }
    fn approve_count(&self) -> usize {
        self.approves.lock().unwrap().len()
    }
    fn reject_count(&self) -> usize {
        self.rejects.lock().unwrap().len()
    }
}

impl Helper for StubHelper {
    fn fill(&self, _q: &Query) -> Result<Option<Credentials>, HelperError> {
        Ok(self.answer.lock().unwrap().clone())
    }
    fn approve(
        &self,
        q: &Query,
        c: &Credentials,
    ) -> Result<git_lfs_creds::HelperOutcome, HelperError> {
        self.approves.lock().unwrap().push((q.clone(), c.clone()));
        Ok(git_lfs_creds::HelperOutcome::Handled)
    }
    fn reject(
        &self,
        q: &Query,
        c: &Credentials,
    ) -> Result<git_lfs_creds::HelperOutcome, HelperError> {
        self.rejects.lock().unwrap().push((q.clone(), c.clone()));
        Ok(git_lfs_creds::HelperOutcome::Handled)
    }
}

/// State machine for a server that 401s the first call (no auth) then
/// 200s the second call when it sees the Basic header. Pure
/// `respond_with` mocks can't differentiate by header content easily, so
/// we hand-roll a `Respond`.
struct AuthGate {
    expected_basic: String,
    body_when_authed: serde_json::Value,
}

impl Respond for AuthGate {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let auth = request
            .headers
            .get("Authorization")
            .map(|v| v.to_str().unwrap_or(""));
        if auth == Some(self.expected_basic.as_str()) {
            ResponseTemplate::new(200).set_body_json(&self.body_when_authed)
        } else {
            ResponseTemplate::new(401)
                .insert_header("LFS-Authenticate", "Basic realm=\"GitHub\"")
                .set_body_json(json!({"message": "auth required"}))
        }
    }
}

fn basic_value(user: &str, pass: &str) -> String {
    use base64::Engine;
    let raw = format!("{user}:{pass}");
    let encoded = base64::engine::general_purpose::STANDARD.encode(raw);
    format!("Basic {encoded}")
}

#[tokio::test]
async fn batch_unauthorized_triggers_helper_fill_and_retry() {
    let server = MockServer::start().await;
    let basic = basic_value("alice", "hunter2");
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(AuthGate {
            expected_basic: basic.clone(),
            body_when_authed: json!({
                "transfer": "basic",
                "objects": [{ "oid": "abc", "size": 10 }]
            }),
        })
        .mount(&server)
        .await;

    let helper = StubHelper::with(Credentials::new("alice", "hunter2"));
    let endpoint = Url::parse(&server.uri()).unwrap();
    let client = Client::new(endpoint, Auth::None).with_credential_helper(helper.clone());

    let req = BatchRequest::new(Operation::Download, vec![ObjectSpec::new("abc", 10)]);
    let resp = client.batch(&req).await.expect("retry should succeed");
    assert_eq!(resp.objects.len(), 1);

    assert_eq!(helper.approve_count(), 1, "successful retry should approve");
    assert_eq!(helper.reject_count(), 0);
}

/// A 401 for a request with its own `Authorization`, from
/// `http.extraHeader`, is the answer: the helpers aren't asked.
#[tokio::test]
async fn batch_unauthorized_with_its_own_authorization_is_not_retried() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(401))
        .expect(1)
        .mount(&server)
        .await;

    let helper = StubHelper::with(Credentials::new("alice", "hunter2"));
    let endpoint = Url::parse(&server.uri()).unwrap();
    let client = Client::new(endpoint, Auth::None)
        .with_credential_helper(helper.clone())
        .with_extra_headers(std::sync::Arc::new(|_| {
            vec![("Authorization".to_owned(), "Bearer mine".to_owned())]
        }));

    let req = BatchRequest::new(Operation::Download, vec![ObjectSpec::new("abc", 10)]);
    let err = client.batch(&req).await.unwrap_err();
    assert!(
        matches!(err, ApiError::Status { status: 401, .. }),
        "{err:?}"
    );
    assert_eq!(helper.reject_count(), 0);
}

#[tokio::test]
async fn batch_unauthorized_with_no_creds_returns_credentials_not_found() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({"message": "no auth"})))
        .mount(&server)
        .await;

    let helper = StubHelper::empty(); // fill returns None
    let endpoint = Url::parse(&server.uri()).unwrap();
    let client = Client::new(endpoint, Auth::None).with_credential_helper(helper.clone());

    let req = BatchRequest::new(Operation::Download, vec![ObjectSpec::new("abc", 10)]);
    let err = client.batch(&req).await.unwrap_err();
    // Helper returned nothing for a 401 → surface upstream's
    // "Git credentials for X not found" wording so callers don't see
    // a bare 401 (which would render as "server returned status 401"
    // and lose the "no helper had anything" signal).
    assert!(
        matches!(err, ApiError::CredentialsNotFound { source: None, .. }),
        "expected CredentialsNotFound, got {err:?}"
    );
    // Helper had nothing to give → no approve, no reject.
    assert_eq!(helper.approve_count(), 0);
    assert_eq!(helper.reject_count(), 0);
}

/// Batch through `first`, which redirects to `target`, with Basic auth.
async fn batch_via_redirect(first: &MockServer, target: &str) -> BatchResponse {
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(307).insert_header("Location", target))
        .mount(first)
        .await;
    let endpoint = Url::parse(&first.uri()).unwrap();
    let auth = Auth::Basic {
        username: "u".into(),
        password: "p".into(),
    };
    let req = BatchRequest::new(Operation::Download, vec![ObjectSpec::new("abc", 10)]);
    Client::new(endpoint, auth).batch(&req).await.unwrap()
}

fn batch_ok() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({"objects": []}))
}

#[tokio::test]
async fn redirect_to_another_origin_drops_credentials() {
    let first = MockServer::start().await;
    let other = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(batch_ok())
        .mount(&other)
        .await;

    let target = format!("{}/objects/batch", other.uri());
    batch_via_redirect(&first, &target).await;
    let received = other.received_requests().await.unwrap();
    assert_eq!(received.len(), 1, "redirect wasn't followed as a POST");
    assert!(!received[0].headers.contains_key("authorization"));
}

#[tokio::test]
async fn redirect_on_the_same_origin_keeps_credentials() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/moved/objects/batch"))
        .and(header_exists("authorization"))
        .respond_with(batch_ok())
        .mount(&server)
        .await;

    let target = format!("{}/moved/objects/batch", server.uri());
    batch_via_redirect(&server, &target).await;
}

#[tokio::test]
async fn credentials_not_found_hides_the_url_password() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;

    let mut cred_url = Url::parse(&server.uri()).unwrap();
    cred_url.set_username("alice").unwrap();
    cred_url.set_password(Some("s3cret")).unwrap();
    let endpoint = Url::parse(&server.uri()).unwrap();
    let client = Client::new(endpoint, Auth::None)
        .with_credential_helper(StubHelper::empty())
        .with_cred_url(cred_url);

    let req = BatchRequest::new(Operation::Download, vec![ObjectSpec::new("abc", 10)]);
    let message = client.batch(&req).await.unwrap_err().to_string();
    assert!(message.contains("alice@"), "{message}");
    assert!(!message.contains("s3cret"), "{message}");
}

#[tokio::test]
async fn batch_persistent_unauthorized_rejects_filled_creds() {
    // Server always 401s, even with the right header. Helper hands out
    // creds that the server doesn't accept → multi-attempt loop tries
    // up to `MAX_AUTH_ATTEMPTS` more times after the anonymous send
    // (each cycle rejects the just-filled creds), then surfaces
    // `AuthAttemptsExceeded`. Reject count should match the number of
    // filled-then-rejected cycles.
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .and(header_exists("Authorization"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({"message": "nope"})))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(401).set_body_json(json!({"message": "no auth"})))
        .mount(&server)
        .await;

    let helper = StubHelper::with(Credentials::new("alice", "wrong"));
    let endpoint = Url::parse(&server.uri()).unwrap();
    let client = Client::new(endpoint, Auth::None).with_credential_helper(helper.clone());

    let req = BatchRequest::new(Operation::Download, vec![ObjectSpec::new("abc", 10)]);
    let err = client.batch(&req).await.unwrap_err();
    // Wrapped by TransferError::BatchResponse on the caller side, but
    // at the api layer we surface the upstream-shaped "too many
    // authentication attempts" variant.
    let err_str = err.to_string();
    assert!(
        err_str.contains("too many authentication attempts"),
        "expected too-many error, got: {err_str}"
    );
    // Helper hands creds 3 times (one per non-final attempt after the
    // anonymous probe); each cycle rejects them before re-filling,
    // plus a final reject on overrun.
    assert_eq!(
        helper.reject_count(),
        3,
        "every filled set should be rejected"
    );
    assert_eq!(helper.approve_count(), 0);
}

#[tokio::test]
async fn second_request_reuses_filled_credentials_no_extra_fill() {
    // After a successful 401→fill→200 round-trip, the next request should
    // go straight out with the cached Basic header — proven here because
    // the server's 200 path requires the header on the FIRST hit, with no
    // 401 fallback configured.
    let server = MockServer::start().await;
    let basic = basic_value("alice", "hunter2");
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(AuthGate {
            expected_basic: basic.clone(),
            body_when_authed: json!({
                "transfer": "basic",
                "objects": [{ "oid": "abc", "size": 10 }]
            }),
        })
        .mount(&server)
        .await;

    let helper = StubHelper::with(Credentials::new("alice", "hunter2"));
    let endpoint = Url::parse(&server.uri()).unwrap();
    let client = Client::new(endpoint, Auth::None).with_credential_helper(helper.clone());

    let req = BatchRequest::new(Operation::Download, vec![ObjectSpec::new("abc", 10)]);
    client.batch(&req).await.unwrap();
    client.batch(&req).await.unwrap();

    // approve fires twice: once after the first retry succeeds, once on
    // the second request which goes straight through with cached creds.
    assert_eq!(helper.approve_count(), 2);
    assert_eq!(helper.reject_count(), 0);
}

/// Answers every `git-lfs-authenticate` request with a fixed href.
struct FixedHref(String);

impl git_lfs_api::SshResolver for FixedHref {
    fn resolve(&self, _op: git_lfs_api::Operation) -> Result<git_lfs_api::SshAuth, ApiError> {
        let mut auth = git_lfs_api::SshAuth::default();
        auth.href = self.0.clone();
        Ok(auth)
    }
}

#[tokio::test]
async fn href_with_control_character_is_rejected() {
    let server = MockServer::start().await;
    let href = format!("{}/repo\n-newline", server.uri());
    let err = Client::new(Url::parse(&server.uri()).unwrap(), Auth::None)
        .with_ssh_resolver(std::sync::Arc::new(FixedHref(href)))
        .batch(&BatchRequest::new(Operation::Upload, vec![]))
        .await
        .unwrap_err();
    assert!(
        matches!(err, ApiError::ControlCharacterInHref { .. }),
        "{err}"
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}

/// Answers every `git-lfs-authenticate` request with an `Authorization`
/// header.
struct SshToken(String);

impl git_lfs_api::SshResolver for SshToken {
    fn resolve(&self, _op: git_lfs_api::Operation) -> Result<git_lfs_api::SshAuth, ApiError> {
        let mut auth = git_lfs_api::SshAuth::default();
        auth.href = self.0.clone();
        auth.header = [("Authorization".to_owned(), "Bearer ssh-token".to_owned())].into();
        Ok(auth)
    }
}

/// An `Authorization` header from `git-lfs-authenticate` is the request's
/// only credential, as in upstream: other auth isn't added, and a 401
/// isn't retried with the helpers' credentials.
#[tokio::test]
async fn ssh_authorization_is_the_only_credential_sent() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(401).insert_header("LFS-Authenticate", "Basic"))
        .mount(&server)
        .await;

    let helper = StubHelper::with(Credentials::new("alice", "hunter2"));
    let endpoint = Url::parse(&server.uri()).unwrap();
    let initial = Auth::Basic {
        username: "url-user".into(),
        password: "url-pass".into(),
    };
    let err = Client::new(endpoint, initial)
        .with_credential_helper(helper.clone())
        .with_ssh_resolver(Arc::new(SshToken(server.uri())))
        .batch(&BatchRequest::new(Operation::Upload, vec![]))
        .await
        .unwrap_err();
    assert!(matches!(err, ApiError::Status { status: 401, .. }), "{err}");

    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1, "the 401 was retried");
    let values: Vec<_> = requests[0]
        .headers
        .get_all("Authorization")
        .iter()
        .map(|v| v.to_str().unwrap().to_owned())
        .collect();
    assert_eq!(values, ["Bearer ssh-token"]);
    assert_eq!(helper.approve_count() + helper.reject_count(), 0);
}

/// A resolver that takes a while, like one that runs `ssh`.
struct SlowResolver;

impl git_lfs_api::SshResolver for SlowResolver {
    fn resolve(&self, _op: git_lfs_api::Operation) -> Result<git_lfs_api::SshAuth, ApiError> {
        std::thread::sleep(std::time::Duration::from_millis(300));
        Ok(git_lfs_api::SshAuth::default())
    }
}

/// The SSH resolver runs off the runtime's thread, so other tasks go on
/// while it works. This runtime has the one thread, like the CLI's.
#[tokio::test]
async fn ssh_resolver_does_not_block_other_tasks() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "objects": [] })))
        .mount(&server)
        .await;
    let endpoint = Url::parse(&server.uri()).unwrap();
    let client = Client::new(endpoint, Auth::None).with_ssh_resolver(Arc::new(SlowResolver));

    let ticks = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let counter = ticks.clone();
    let ticker = tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    });

    let req = BatchRequest::new(Operation::Download, Vec::new());
    client.batch(&req).await.unwrap();
    ticker.abort();

    let ticks = ticks.load(std::sync::atomic::Ordering::Relaxed);
    assert!(ticks >= 10, "{ticks} ticks in about 300 ms");
}
