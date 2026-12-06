//! End-to-end tests for the transfer queue. Wiremock impersonates both
//! the LFS server (`/objects/batch`) and the storage backend
//! (`/storage/{oid}`), so we exercise the full pipeline:
//! batch → action URL → byte movement → store / verify.

use std::sync::Arc;
use std::time::Duration;

use git_lfs_api::{Auth, Client as ApiClient, ObjectSpec};
use git_lfs_pointer::Oid;
use git_lfs_store::Store;
use git_lfs_transfer::{Event, Transfer, TransferConfig};
use serde_json::json;
use tempfile::TempDir;
use tokio::sync::Mutex;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use url::Url;
use wiremock::matchers::{body_bytes, body_json, method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

// ---------- helpers --------------------------------------------------------

/// Pre-known fixture: SHA-256("abc") = ba78... ; content = b"abc".
const ABC_OID: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
const ABC_BYTES: &[u8] = b"abc";

fn fast_config() -> TransferConfig {
    // Tiny backoff so retry tests don't sleep hundreds of ms in CI.
    let mut config = TransferConfig::default();
    config.concurrency = 4;
    config.max_attempts = 3;
    config.initial_backoff = Duration::from_millis(1);
    config.backoff_max = Duration::from_millis(5);
    config
}

fn make_transfer(server: &MockServer) -> (TempDir, Store, Transfer) {
    let tmp = TempDir::new().unwrap();
    let store = Store::new(tmp.path().join("lfs"));
    let api = ApiClient::new(Url::parse(&server.uri()).unwrap(), Auth::None);
    let transfer = Transfer::new(api, store.clone(), fast_config());
    (tmp, store, transfer)
}

fn drain(rx: &mut UnboundedReceiver<Event>) -> Vec<Event> {
    let mut out = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        out.push(ev);
    }
    out
}

// ---------- downloads ------------------------------------------------------

#[tokio::test]
async fn download_happy_path_writes_verified_bytes_to_store() {
    let server = MockServer::start().await;
    let download_url = format!("{}/storage/{ABC_OID}", server.uri());

    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "transfer": "basic",
            "objects": [{
                "oid": ABC_OID, "size": 3,
                "actions": { "download": { "href": download_url } }
            }]
        })))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path(format!("/storage/{ABC_OID}")))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(ABC_BYTES))
        .mount(&server)
        .await;

    let (_tmp, store, transfer) = make_transfer(&server);
    let (tx, mut rx) = unbounded_channel();
    let report = transfer
        .download(vec![ObjectSpec::new(ABC_OID, 3)], None, Some(tx))
        .await
        .unwrap();

    assert!(report.is_complete_success(), "{:?}", report.failed);
    assert_eq!(report.succeeded, vec![ABC_OID.to_string()]);

    // Bytes are in the store and match the expected OID.
    let oid = Oid::from_hex(ABC_OID).unwrap();
    assert!(store.contains_with_size(oid, 3));

    let events = drain(&mut rx);
    assert!(matches!(
        events.first(),
        Some(Event::Started { size: 3, .. })
    ));
    assert!(matches!(events.last(), Some(Event::Completed { .. })));
}

/// A 206 that doesn't start where the partial file ends isn't appended
/// to it: the download starts again.
#[tokio::test]
async fn download_restarts_when_a_resumed_range_is_wrong() {
    for content_range in [Some("bytes 0-2/3"), Some("nonsense"), None] {
        let server = MockServer::start().await;
        let download_url = format!("{}/storage/{ABC_OID}", server.uri());
        Mock::given(method("POST"))
            .and(path("/objects/batch"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "transfer": "basic",
                "objects": [{
                    "oid": ABC_OID, "size": 3,
                    "actions": { "download": { "href": download_url } }
                }]
            })))
            .mount(&server)
            .await;
        // Asked for bytes 1 to 2, the server sends all three.
        let mut partial = ResponseTemplate::new(206).set_body_bytes(ABC_BYTES);
        if let Some(value) = content_range {
            partial = partial.insert_header("Content-Range", value);
        }
        Mock::given(method("GET"))
            .and(path(format!("/storage/{ABC_OID}")))
            .and(wiremock::matchers::header_exists("range"))
            .respond_with(partial)
            .with_priority(1)
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/storage/{ABC_OID}")))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(ABC_BYTES))
            .expect(1)
            .mount(&server)
            .await;

        let (_tmp, store, transfer) = make_transfer(&server);
        let oid = Oid::from_hex(ABC_OID).unwrap();
        store.prepare_incomplete_dir().unwrap();
        std::fs::write(store.incomplete_path(oid), b"a").unwrap();
        let report = transfer
            .download(vec![ObjectSpec::new(ABC_OID, 3)], None, None)
            .await
            .unwrap();

        assert!(report.is_complete_success(), "{:?}", report.failed);
        assert!(store.contains_with_size(oid, 3), "{content_range:?}");
    }
}

/// `max_attempts: 0` still makes the one attempt.
#[tokio::test]
async fn download_with_no_attempts_allowed_makes_one() {
    let server = MockServer::start().await;
    let download_url = format!("{}/storage/{ABC_OID}", server.uri());
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "transfer": "basic",
            "objects": [{
                "oid": ABC_OID, "size": 3,
                "actions": { "download": { "href": download_url } }
            }]
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/storage/{ABC_OID}")))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(ABC_BYTES))
        .mount(&server)
        .await;

    let tmp = TempDir::new().unwrap();
    let store = Store::new(tmp.path().join("lfs"));
    let api = ApiClient::new(Url::parse(&server.uri()).unwrap(), Auth::None);
    let mut config = fast_config();
    config.max_attempts = 0;
    let transfer = Transfer::new(api, store.clone(), config);
    let report = transfer
        .download(vec![ObjectSpec::new(ABC_OID, 3)], None, None)
        .await
        .unwrap();

    assert!(report.is_complete_success(), "{:?}", report.failed);
    assert!(store.contains_with_size(Oid::from_hex(ABC_OID).unwrap(), 3));
}

/// An object the server lists twice is downloaded once.
#[tokio::test]
async fn download_object_listed_twice_is_transferred_once() {
    let server = MockServer::start().await;
    let download_url = format!("{}/storage/{ABC_OID}", server.uri());
    let object = json!({
        "oid": ABC_OID, "size": 3,
        "actions": { "download": { "href": download_url } }
    });
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "transfer": "basic",
            "objects": [object.clone(), object]
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/storage/{ABC_OID}")))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(ABC_BYTES))
        .expect(1)
        .mount(&server)
        .await;

    let (_tmp, store, transfer) = make_transfer(&server);
    let report = transfer
        .download(vec![ObjectSpec::new(ABC_OID, 3)], None, None)
        .await
        .unwrap();

    assert!(report.is_complete_success(), "{:?}", report.failed);
    assert_eq!(report.succeeded, vec![ABC_OID.to_string()]);
    assert!(store.contains_with_size(Oid::from_hex(ABC_OID).unwrap(), 3));
}

#[tokio::test]
async fn download_hash_mismatch_is_failed_and_not_retried() {
    let server = MockServer::start().await;
    // Server returns wrong content — won't hash to ABC_OID.
    let download_url = format!("{}/storage/{ABC_OID}", server.uri());

    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "transfer": "basic",
            "objects": [{
                "oid": ABC_OID, "size": 3,
                "actions": { "download": { "href": download_url } }
            }]
        })))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path(format!("/storage/{ABC_OID}")))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"xyz"))
        .expect(1) // critical: hash mismatch is not retryable
        .mount(&server)
        .await;

    let (_tmp, store, transfer) = make_transfer(&server);
    let report = transfer
        .download(vec![ObjectSpec::new(ABC_OID, 3)], None, None)
        .await
        .unwrap();

    assert_eq!(report.failed.len(), 1);
    let msg = report.failed[0].1.to_string();
    assert!(msg.ends_with("after 3 bytes written"), "{msg}");
    let oid = Oid::from_hex(ABC_OID).unwrap();
    assert!(!store.contains(oid));
}

#[tokio::test]
async fn download_5xx_retries_then_succeeds() {
    let server = MockServer::start().await;
    let download_url = format!("{}/storage/{ABC_OID}", server.uri());

    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "transfer": "basic",
            "objects": [{
                "oid": ABC_OID, "size": 3,
                "actions": { "download": { "href": download_url } }
            }]
        })))
        .mount(&server)
        .await;

    // First GET returns 503; subsequent attempts return the body. Wiremock's
    // first-match-wins semantics make this work without ordering tricks.
    Mock::given(method("GET"))
        .and(path(format!("/storage/{ABC_OID}")))
        .respond_with(FlakyResponder::new(vec![
            ResponseTemplate::new(503),
            ResponseTemplate::new(200).set_body_bytes(ABC_BYTES),
        ]))
        .mount(&server)
        .await;

    let (_tmp, store, transfer) = make_transfer(&server);
    let report = transfer
        .download(vec![ObjectSpec::new(ABC_OID, 3)], None, None)
        .await
        .unwrap();

    assert!(report.is_complete_success(), "{:?}", report.failed);
    assert!(store.contains(Oid::from_hex(ABC_OID).unwrap()));
}

/// A batch response with a download action for `abc` at `href`.
fn download_batch(href: &str, expires_in: Option<i64>) -> ResponseTemplate {
    let mut action = json!({ "href": href });
    if let Some(secs) = expires_in {
        action["expires_in"] = json!(secs);
    }
    ResponseTemplate::new(200).set_body_json(json!({
        "transfer": "basic",
        "objects": [{
            "oid": ABC_OID, "size": 3,
            "actions": { "download": action }
        }]
    }))
}

#[tokio::test]
async fn retry_uses_the_action_from_a_new_batch() {
    let server = MockServer::start().await;
    let first = format!("{}/first/{ABC_OID}", server.uri());
    let second = format!("{}/second/{ABC_OID}", server.uri());

    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(FlakyResponder::new(vec![
            download_batch(&first, None),
            download_batch(&second, None),
        ]))
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/first/{ABC_OID}")))
        .respond_with(ResponseTemplate::new(503))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/second/{ABC_OID}")))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(ABC_BYTES))
        .expect(1)
        .mount(&server)
        .await;

    let (_tmp, store, transfer) = make_transfer(&server);
    let (tx, mut rx) = unbounded_channel();
    let report = transfer
        .download(vec![ObjectSpec::new(ABC_OID, 3)], None, Some(tx))
        .await
        .unwrap();

    assert!(report.is_complete_success(), "{:?}", report.failed);
    assert!(store.contains(Oid::from_hex(ABC_OID).unwrap()));
    let started = drain(&mut rx)
        .into_iter()
        .filter(|e| matches!(e, Event::Started { .. }))
        .count();
    assert_eq!(started, 1);
}

#[tokio::test]
async fn expired_action_is_renewed_with_a_new_batch() {
    let server = MockServer::start().await;
    let href = format!("{}/storage/{ABC_OID}", server.uri());

    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(FlakyResponder::new(vec![
            download_batch(&href, Some(-5)),
            download_batch(&href, None),
        ]))
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/storage/{ABC_OID}")))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(ABC_BYTES))
        .expect(1)
        .mount(&server)
        .await;

    let (_tmp, store, transfer) = make_transfer(&server);
    let report = transfer
        .download(vec![ObjectSpec::new(ABC_OID, 3)], None, None)
        .await
        .unwrap();

    assert!(report.is_complete_success(), "{:?}", report.failed);
    assert!(store.contains(Oid::from_hex(ABC_OID).unwrap()));
}

#[tokio::test]
async fn download_per_object_error_surfaces_in_report() {
    let server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "transfer": "basic",
            "objects": [{
                "oid": ABC_OID, "size": 3,
                "error": { "code": 404, "message": "Object does not exist" }
            }]
        })))
        .mount(&server)
        .await;

    let (_tmp, _store, transfer) = make_transfer(&server);
    let report = transfer
        .download(vec![ObjectSpec::new(ABC_OID, 3)], None, None)
        .await
        .unwrap();

    assert_eq!(report.failed.len(), 1);
    let (oid, err) = &report.failed[0];
    assert_eq!(oid, ABC_OID);
    assert!(err.to_string().contains("Object does not exist"));
}

/// An object the server leaves out of its response counts as failed.
#[tokio::test]
async fn object_missing_from_the_batch_response_is_failed() {
    const OTHER_OID: &str = "0000000000000000000000000000000000000000000000000000000000000001";
    let server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "transfer": "basic",
            "objects": [{ "oid": ABC_OID, "size": 3 }]
        })))
        .mount(&server)
        .await;

    let (_tmp, store, transfer) = make_transfer(&server);
    store.insert(&mut &ABC_BYTES[..]).unwrap();
    let report = transfer
        .upload(
            vec![ObjectSpec::new(ABC_OID, 3), ObjectSpec::new(OTHER_OID, 5)],
            None,
            None,
        )
        .await
        .unwrap();

    assert_eq!(report.succeeded, [ABC_OID]);
    assert_eq!(report.failed.len(), 1, "{report:?}");
    let (oid, err) = &report.failed[0];
    assert_eq!(oid, OTHER_OID);
    assert!(err.to_string().contains("did not answer"), "{err}");
}

#[tokio::test]
async fn download_action_4xx_is_failed_without_retry() {
    let server = MockServer::start().await;
    let download_url = format!("{}/storage/{ABC_OID}", server.uri());

    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "transfer": "basic",
            "objects": [{
                "oid": ABC_OID, "size": 3,
                "actions": { "download": { "href": download_url } }
            }]
        })))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path(format!("/storage/{ABC_OID}")))
        .respond_with(ResponseTemplate::new(403))
        .expect(1) // 403 is not retryable
        .mount(&server)
        .await;

    let (_tmp, _store, transfer) = make_transfer(&server);
    let report = transfer
        .download(vec![ObjectSpec::new(ABC_OID, 3)], None, None)
        .await
        .unwrap();

    assert_eq!(report.failed.len(), 1);
}

#[tokio::test]
async fn download_action_header_is_forwarded() {
    let server = MockServer::start().await;
    let download_url = format!("{}/storage/{ABC_OID}", server.uri());

    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "transfer": "basic",
            "objects": [{
                "oid": ABC_OID, "size": 3,
                "actions": {
                    "download": {
                        "href": download_url,
                        "header": { "X-Cdn-Token": "abc123" }
                    }
                }
            }]
        })))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path(format!("/storage/{ABC_OID}")))
        .and(wiremock::matchers::header("X-Cdn-Token", "abc123"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(ABC_BYTES))
        .mount(&server)
        .await;

    let (_tmp, _store, transfer) = make_transfer(&server);
    let report = transfer
        .download(vec![ObjectSpec::new(ABC_OID, 3)], None, None)
        .await
        .unwrap();
    assert!(report.is_complete_success(), "{:?}", report.failed);
}

// ---------- uploads --------------------------------------------------------

#[tokio::test]
async fn upload_happy_path_streams_object_bytes() {
    let server = MockServer::start().await;
    let upload_url = format!("{}/storage/{ABC_OID}", server.uri());

    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "transfer": "basic",
            "objects": [{
                "oid": ABC_OID, "size": 3,
                "actions": { "upload": { "href": upload_url } }
            }]
        })))
        .mount(&server)
        .await;

    Mock::given(method("PUT"))
        .and(path(format!("/storage/{ABC_OID}")))
        .and(body_bytes(ABC_BYTES))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;

    let (_tmp, store, transfer) = make_transfer(&server);
    // Stage the bytes locally first — uploads stream from the store.
    let (oid, _) = store.insert(&mut ABC_BYTES.to_vec().as_slice()).unwrap();
    assert_eq!(oid.to_string(), ABC_OID);

    let report = transfer
        .upload(vec![ObjectSpec::new(ABC_OID, 3)], None, None)
        .await
        .unwrap();
    assert!(report.is_complete_success(), "{:?}", report.failed);
}

#[tokio::test]
async fn tus_upload_resumes_from_the_server_offset() {
    let server = MockServer::start().await;
    let upload_url = format!("{}/storage/{ABC_OID}", server.uri());

    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .and(body_json(json!({
            "operation": "upload",
            "objects": [{ "oid": ABC_OID, "size": 3 }],
            "transfers": ["basic", "tus"],
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "transfer": "tus",
            "objects": [{
                "oid": ABC_OID, "size": 3,
                "actions": { "upload": { "href": upload_url } }
            }]
        })))
        .mount(&server)
        .await;
    // The server already has the first byte.
    Mock::given(method("HEAD"))
        .and(path(format!("/storage/{ABC_OID}")))
        .and(wiremock::matchers::header("Tus-Resumable", "1.0.0"))
        .respond_with(ResponseTemplate::new(200).insert_header("Upload-Offset", "1"))
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path(format!("/storage/{ABC_OID}")))
        .and(wiremock::matchers::header("Upload-Offset", "1"))
        .and(body_bytes(&ABC_BYTES[1..]))
        .respond_with(ResponseTemplate::new(204).insert_header("Upload-Offset", "3"))
        .expect(1)
        .mount(&server)
        .await;

    let tmp = TempDir::new().unwrap();
    let store = Store::new(tmp.path().join("lfs"));
    store.insert(&mut ABC_BYTES.to_vec().as_slice()).unwrap();
    let api = ApiClient::new(Url::parse(&server.uri()).unwrap(), Auth::None);
    let mut config = fast_config();
    config.tus = true;
    let transfer = Transfer::new(api, store, config);

    let report = transfer
        .upload(vec![ObjectSpec::new(ABC_OID, 3)], None, None)
        .await
        .unwrap();
    assert!(report.is_complete_success(), "{:?}", report.failed);
}

/// Accept one HTTP request on a raw socket, answer 200, and return the
/// request head as sent, before any HTTP parsing.
async fn capture_request_head(listener: tokio::net::TcpListener) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mut sock, _) = listener.accept().await.unwrap();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = sock.read(&mut chunk).await.unwrap();
        assert!(n > 0, "connection closed before the request head");
        buf.extend_from_slice(&chunk[..n]);
    }
    // Let the body arrive, then answer without reading it all.
    let _ =
        tokio::time::timeout(std::time::Duration::from_millis(100), sock.read(&mut chunk)).await;
    sock.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
        .await
        .unwrap();
    let end = buf.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    String::from_utf8_lossy(&buf[..end]).to_lowercase()
}

#[tokio::test]
async fn chunked_upload_has_no_content_length() {
    let server = MockServer::start().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upload_url = format!(
        "http://{}/storage/{ABC_OID}",
        listener.local_addr().unwrap()
    );
    let head = tokio::spawn(capture_request_head(listener));
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "transfer": "basic",
            "objects": [{
                "oid": ABC_OID, "size": 3,
                "actions": { "upload": {
                    "href": upload_url,
                    "header": { "Transfer-Encoding": "chunked" }
                } }
            }]
        })))
        .mount(&server)
        .await;

    let (_tmp, store, transfer) = make_transfer(&server);
    store.insert(&mut ABC_BYTES.to_vec().as_slice()).unwrap();
    let spec = ObjectSpec::new(ABC_OID, 3);
    transfer.upload(vec![spec], None, None).await.unwrap();

    let head = head.await.unwrap();
    assert!(head.contains("\r\ntransfer-encoding: chunked"), "{head}");
    assert!(!head.contains("content-length"), "{head}");
}

/// Run an upload whose action sends `Authorization: Bearer SECRET` to
/// `upload_url` on `server`.
async fn upload_with_auth(server: &MockServer, upload_url: &str) -> bool {
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "transfer": "basic",
            "objects": [{
                "oid": ABC_OID, "size": 3,
                "actions": { "upload": {
                    "href": upload_url,
                    "header": { "Authorization": "Bearer SECRET" }
                } }
            }]
        })))
        .mount(server)
        .await;

    let (_tmp, store, transfer) = make_transfer(server);
    store.insert(&mut ABC_BYTES.to_vec().as_slice()).unwrap();
    let spec = ObjectSpec::new(ABC_OID, 3);
    let report = transfer.upload(vec![spec], None, None).await.unwrap();
    report.is_complete_success()
}

#[tokio::test]
async fn upload_redirect_to_another_host_drops_credentials() {
    let server = MockServer::start().await;
    let other = MockServer::start().await;
    let target = format!("{}/storage/{ABC_OID}", other.uri());

    Mock::given(method("PUT"))
        .and(path(format!("/storage/{ABC_OID}")))
        .respond_with(ResponseTemplate::new(307).insert_header("Location", target.as_str()))
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path(format!("/storage/{ABC_OID}")))
        .respond_with(ResponseTemplate::new(200))
        .mount(&other)
        .await;

    let upload_url = format!("{}/storage/{ABC_OID}", server.uri());
    assert!(upload_with_auth(&server, &upload_url).await);

    let received = other.received_requests().await.unwrap();
    assert_eq!(received.len(), 1);
    assert!(
        !received[0].headers.contains_key("authorization"),
        "credentials sent to the redirect target"
    );
}

#[tokio::test]
async fn upload_redirect_on_the_same_host_keeps_credentials() {
    let server = MockServer::start().await;
    let target = format!("{}/moved/{ABC_OID}", server.uri());

    Mock::given(method("PUT"))
        .and(path(format!("/storage/{ABC_OID}")))
        .respond_with(ResponseTemplate::new(307).insert_header("Location", target.as_str()))
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path(format!("/moved/{ABC_OID}")))
        .and(wiremock::matchers::header("Authorization", "Bearer SECRET"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;

    let upload_url = format!("{}/storage/{ABC_OID}", server.uri());
    assert!(upload_with_auth(&server, &upload_url).await);
}

/// A transfer against the LFS server `server` whose extra headers give
/// `name: value` only for URLs on `scope`.
fn transfer_with_extra_header(
    server: &MockServer,
    scope: &MockServer,
    name: &'static str,
    value: &'static str,
) -> (TempDir, Store, Transfer) {
    let tmp = TempDir::new().unwrap();
    let store = Store::new(tmp.path().join("lfs"));
    let api = ApiClient::new(Url::parse(&server.uri()).unwrap(), Auth::None);
    let prefix = scope.uri();
    let source: git_lfs_transfer::HeaderSource = Arc::new(move |url: &str| {
        if url.starts_with(&prefix) {
            vec![(name.to_owned(), value.to_owned())]
        } else {
            Vec::new()
        }
    });
    let mut config = fast_config();
    config.extra_headers = Some(source);
    let transfer = Transfer::new(api, store.clone(), config);
    (tmp, store, transfer)
}

#[tokio::test]
async fn extra_headers_are_looked_up_for_each_action_url() {
    let server = MockServer::start().await;
    let storage = MockServer::start().await;
    let href = format!("{}/storage/{ABC_OID}", storage.uri());

    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "transfer": "basic",
            "objects": [{
                "oid": ABC_OID, "size": 3,
                "actions": { "download": { "href": href } }
            }]
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(ABC_BYTES))
        .mount(&storage)
        .await;

    // Scoped to the LFS server, so it must not reach the storage host.
    let (_tmp, _store, transfer) =
        transfer_with_extra_header(&server, &server, "X-Token", "secret");
    let spec = ObjectSpec::new(ABC_OID, 3);
    let report = transfer.download(vec![spec], None, None).await.unwrap();
    assert!(report.is_complete_success(), "{:?}", report.failed);
    let received = storage.received_requests().await.unwrap();
    assert!(!received[0].headers.contains_key("x-token"));

    // Scoped to the storage host, so it must be sent there.
    let (_tmp, _store, transfer) =
        transfer_with_extra_header(&server, &storage, "X-Token", "secret");
    let spec = ObjectSpec::new(ABC_OID, 3);
    transfer.download(vec![spec], None, None).await.unwrap();
    let received = storage.received_requests().await.unwrap();
    assert_eq!(received.last().unwrap().headers["x-token"], "secret");
}

#[tokio::test]
async fn upload_redirect_drops_extra_header_credentials() {
    let server = MockServer::start().await;
    let other = MockServer::start().await;
    let target = format!("{}/storage/{ABC_OID}", other.uri());
    let href = format!("{}/storage/{ABC_OID}", server.uri());

    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "transfer": "basic",
            "objects": [{
                "oid": ABC_OID, "size": 3,
                "actions": { "upload": { "href": href } }
            }]
        })))
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path(format!("/storage/{ABC_OID}")))
        .respond_with(ResponseTemplate::new(307).insert_header("Location", target.as_str()))
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&other)
        .await;

    let (_tmp, store, transfer) =
        transfer_with_extra_header(&server, &server, "Authorization", "Bearer EXTRA");
    store.insert(&mut ABC_BYTES.to_vec().as_slice()).unwrap();
    let spec = ObjectSpec::new(ABC_OID, 3);
    let report = transfer.upload(vec![spec], None, None).await.unwrap();
    assert!(report.is_complete_success(), "{:?}", report.failed);
    let received = other.received_requests().await.unwrap();
    assert!(!received[0].headers.contains_key("authorization"));
}

#[tokio::test]
async fn upload_with_verify_callback_posts_oid_and_size() {
    let server = MockServer::start().await;
    let upload_url = format!("{}/storage/{ABC_OID}", server.uri());
    let verify_url = format!("{}/verify", server.uri());

    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "transfer": "basic",
            "objects": [{
                "oid": ABC_OID, "size": 3,
                "actions": {
                    "upload": { "href": upload_url },
                    "verify": { "href": verify_url }
                }
            }]
        })))
        .mount(&server)
        .await;

    Mock::given(method("PUT"))
        .and(path(format!("/storage/{ABC_OID}")))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/verify"))
        .and(body_json(json!({ "oid": ABC_OID, "size": 3 })))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;

    let (_tmp, store, transfer) = make_transfer(&server);
    store.insert(&mut ABC_BYTES.to_vec().as_slice()).unwrap();

    let report = transfer
        .upload(vec![ObjectSpec::new(ABC_OID, 3)], None, None)
        .await
        .unwrap();
    assert!(report.is_complete_success(), "{:?}", report.failed);
}

#[tokio::test]
async fn upload_no_actions_means_server_already_has_it() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "transfer": "basic",
            "objects": [{ "oid": ABC_OID, "size": 3 }]
        })))
        .mount(&server)
        .await;

    let (_tmp, _store, transfer) = make_transfer(&server);
    let report = transfer
        .upload(vec![ObjectSpec::new(ABC_OID, 3)], None, None)
        .await
        .unwrap();
    assert!(report.is_complete_success());
    assert_eq!(report.succeeded, vec![ABC_OID.to_string()]);
}

#[tokio::test]
async fn upload_verify_failure_marks_transfer_failed() {
    let server = MockServer::start().await;
    let upload_url = format!("{}/storage/{ABC_OID}", server.uri());
    let verify_url = format!("{}/verify", server.uri());

    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "transfer": "basic",
            "objects": [{
                "oid": ABC_OID, "size": 3,
                "actions": {
                    "upload": { "href": upload_url },
                    "verify": { "href": verify_url }
                }
            }]
        })))
        .mount(&server)
        .await;

    Mock::given(method("PUT"))
        .and(path(format!("/storage/{ABC_OID}")))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;

    // Verify returns 422 — not retryable.
    Mock::given(method("POST"))
        .and(path("/verify"))
        .respond_with(ResponseTemplate::new(422))
        .mount(&server)
        .await;

    let (_tmp, store, transfer) = make_transfer(&server);
    store.insert(&mut ABC_BYTES.to_vec().as_slice()).unwrap();

    let report = transfer
        .upload(vec![ObjectSpec::new(ABC_OID, 3)], None, None)
        .await
        .unwrap();
    assert_eq!(report.failed.len(), 1);
}

// ---------- mixed batches --------------------------------------------------

#[tokio::test]
async fn mixed_success_and_failure_in_one_batch() {
    let server = MockServer::start().await;
    let other_oid = "0000000000000000000000000000000000000000000000000000000000000abc";
    let download_url = format!("{}/storage/{ABC_OID}", server.uri());

    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "transfer": "basic",
            "objects": [
                {
                    "oid": ABC_OID, "size": 3,
                    "actions": { "download": { "href": download_url } }
                },
                {
                    "oid": other_oid, "size": 99,
                    "error": { "code": 404, "message": "missing" }
                }
            ]
        })))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path(format!("/storage/{ABC_OID}")))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(ABC_BYTES))
        .mount(&server)
        .await;

    let (_tmp, _store, transfer) = make_transfer(&server);
    let report = transfer
        .download(
            vec![ObjectSpec::new(ABC_OID, 3), ObjectSpec::new(other_oid, 99)],
            None,
            None,
        )
        .await
        .unwrap();

    assert_eq!(report.succeeded, vec![ABC_OID.to_string()]);
    assert_eq!(report.failed.len(), 1);
    assert_eq!(report.failed[0].0, other_oid);
}

// ---------- empty batch ----------------------------------------------------

#[tokio::test]
async fn empty_batch_returns_empty_report_without_calling_api() {
    let server = MockServer::start().await;
    // No mocks registered: any HTTP call would 404. The point is to verify
    // we short-circuit before making one.
    let (_tmp, _store, transfer) = make_transfer(&server);
    let report = transfer.download(vec![], None, None).await.unwrap();
    assert!(report.is_complete_success());
    assert!(report.succeeded.is_empty());
}

// ---------- helpers: flaky responder for retry tests ----------------------

/// Returns each template in sequence, sticking on the last one for any
/// further requests. Used to simulate transient failures.
struct FlakyResponder {
    templates: Arc<Mutex<Vec<ResponseTemplate>>>,
    fallback: ResponseTemplate,
}

impl FlakyResponder {
    fn new(mut templates: Vec<ResponseTemplate>) -> Self {
        let fallback = templates.last().cloned().expect("at least one template");
        templates.reverse(); // we pop from the end
        Self {
            templates: Arc::new(Mutex::new(templates)),
            fallback,
        }
    }
}

impl Respond for FlakyResponder {
    fn respond(&self, _req: &Request) -> ResponseTemplate {
        // try_lock: this responder runs sync inside wiremock, so we can't
        // await here. The Mutex contention is negligible — wiremock
        // serializes responder invocations in practice.
        let mut guard = match self.templates.try_lock() {
            Ok(g) => g,
            Err(_) => return self.fallback.clone(),
        };
        guard.pop().unwrap_or_else(|| self.fallback.clone())
    }
}

// ---------- Retry-After limit ----------------------------------------------

#[tokio::test]
async fn retry_after_beyond_max_retry_time_fails_at_once() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "10"))
        .mount(&server)
        .await;
    let tmp = TempDir::new().unwrap();
    let store = Store::new(tmp.path().join("lfs"));
    let api = ApiClient::new(Url::parse(&server.uri()).unwrap(), Auth::None);
    let mut config = fast_config();
    config.max_retry_time = Duration::from_secs(5);
    let transfer = Transfer::new(api, store, config);
    let spec = ObjectSpec::new(ABC_OID, 3);

    let started = std::time::Instant::now();
    let result = transfer.download(vec![spec], None, None).await;
    assert!(result.is_err(), "{result:?}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "waited for Retry-After"
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

// ---------- unknown OIDs ---------------------------------------------------

#[tokio::test]
async fn object_the_batch_didnt_ask_for_is_not_uploaded() {
    let server = MockServer::start().await;
    let (_tmp, store, transfer) = make_transfer(&server);
    store.insert(&mut ABC_BYTES.to_vec().as_slice()).unwrap();
    // A second object in the store that the server shouldn't get.
    let (other, _) = store.insert(&mut b"secret".as_slice()).unwrap();
    let other_oid = other.to_string();
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "transfer": "basic",
            "objects": [{
                "oid": other_oid, "size": 6,
                "actions": { "upload": { "href": format!("{}/storage/x", server.uri()) } }
            }]
        })))
        .mount(&server)
        .await;

    let spec = ObjectSpec::new(ABC_OID, 3);
    let report = transfer.upload(vec![spec], None, None).await.unwrap();

    // The object it asked for wasn't answered, so that fails too.
    let mut failed: Vec<(String, String)> = report
        .failed
        .iter()
        .map(|(oid, err)| (oid.clone(), err.to_string()))
        .collect();
    failed.sort();
    let mut expected = vec![
        (
            ABC_OID.to_owned(),
            "The server did not answer for this object.".to_owned(),
        ),
        (
            other_oid.clone(),
            "The server returned an unknown OID.".to_owned(),
        ),
    ];
    expected.sort();
    assert_eq!(failed, expected);
    let puts = server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.method.as_str() == "PUT")
        .count();
    assert_eq!(puts, 0, "uploaded an object that wasn't requested");
}

/// When a later retry round's batch request fails, the objects that were
/// already transferred are still in the report.
#[tokio::test]
async fn failed_retry_round_keeps_what_succeeded() {
    const DEF_OID: &str = "cb8379ac2098aa165029e3938a51da0bcecfc008fd6795f401178647f96c5b34";
    let server = MockServer::start().await;
    let href = |oid: &str| format!("{}/storage/{oid}", server.uri());

    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(FlakyResponder::new(vec![
            ResponseTemplate::new(200).set_body_json(json!({
                "transfer": "basic",
                "objects": [
                    { "oid": ABC_OID, "size": 3,
                      "actions": { "download": { "href": href(ABC_OID) } } },
                    { "oid": DEF_OID, "size": 3,
                      "actions": { "download": { "href": href(DEF_OID) } } },
                ]
            })),
            ResponseTemplate::new(422),
        ]))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/storage/{ABC_OID}")))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(ABC_BYTES))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/storage/{DEF_OID}")))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;

    let (_tmp, store, transfer) = make_transfer(&server);
    let err = transfer
        .download(
            vec![ObjectSpec::new(ABC_OID, 3), ObjectSpec::new(DEF_OID, 3)],
            None,
            None,
        )
        .await
        .unwrap_err();

    let git_lfs_transfer::TransferError::Partial { report, .. } = err else {
        panic!("not partial: {err:?}");
    };
    assert_eq!(report.succeeded, vec![ABC_OID.to_owned()]);
    assert!(store.contains(Oid::from_hex(ABC_OID).unwrap()));
}

// ---------- response edge cases --------------------------------------------

/// Mount a batch endpoint on `server` that answers with `objects`.
async fn mount_batch(server: &MockServer, transfer: &str, objects: serde_json::Value) {
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "transfer": transfer, "objects": objects })),
        )
        .mount(server)
        .await;
}

/// Upload `abc` against `server` with `config`, and return the report.
async fn upload_abc(server: &MockServer, config: TransferConfig) -> git_lfs_transfer::Report {
    let tmp = TempDir::new().unwrap();
    let store = Store::new(tmp.path().join("lfs"));
    store.insert(&mut &ABC_BYTES[..]).unwrap();
    let api = ApiClient::new(Url::parse(&server.uri()).unwrap(), Auth::None);
    Transfer::new(api, store, config)
        .upload(vec![ObjectSpec::new(ABC_OID, 3)], None, None)
        .await
        .unwrap()
}

/// The one failure in `report`, as text.
fn only_failure(report: &git_lfs_transfer::Report) -> String {
    assert!(report.succeeded.is_empty(), "{report:?}");
    assert_eq!(report.failed.len(), 1, "{report:?}");
    report.failed[0].1.to_string()
}

/// A response with `size: 0` takes the size from the request, which the
/// verify request then carries.
#[tokio::test]
async fn response_without_a_size_uses_the_requested_one() {
    let server = MockServer::start().await;
    mount_batch(
        &server,
        "basic",
        json!([{ "oid": ABC_OID, "size": 0, "actions": {
            "upload": { "href": format!("{}/storage", server.uri()) },
            "verify": { "href": format!("{}/verify", server.uri()) },
        } }]),
    )
    .await;
    Mock::given(method("PUT"))
        .and(path("/storage"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/verify"))
        .and(body_json(json!({ "oid": ABC_OID, "size": 3 })))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;

    let report = upload_abc(&server, fast_config()).await;
    assert!(report.is_complete_success(), "{:?}", report.failed);
}

/// A download object with neither actions nor an error fails.
#[tokio::test]
async fn download_without_actions_or_error_fails() {
    let server = MockServer::start().await;
    mount_batch(&server, "basic", json!([{ "oid": ABC_OID, "size": 3 }])).await;

    let (_tmp, _store, transfer) = make_transfer(&server);
    let report = transfer
        .download(vec![ObjectSpec::new(ABC_OID, 3)], None, None)
        .await
        .unwrap();
    assert_eq!(
        only_failure(&report),
        "server returned no download action for object"
    );
}

/// The URL rewriter applies to the verify action too.
#[tokio::test]
async fn verify_href_is_rewritten() {
    let server = MockServer::start().await;
    mount_batch(
        &server,
        "basic",
        json!([{ "oid": ABC_OID, "size": 3, "actions": {
            "upload": { "href": format!("{}/storage", server.uri()) },
            "verify": { "href": "rewrite://verify" },
        } }]),
    )
    .await;
    Mock::given(method("PUT"))
        .and(path("/storage"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/verify"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;

    let mut config = fast_config();
    let base = server.uri();
    config.url_rewriter = Some(Arc::new(move |href: &str| {
        href.replace("rewrite://", &format!("{base}/"))
    }));
    let report = upload_abc(&server, config).await;
    assert!(report.is_complete_success(), "{:?}", report.failed);
}

/// A `Content-Type` in the upload action wins over the detected type.
#[tokio::test]
async fn upload_action_content_type_wins() {
    let server = MockServer::start().await;
    mount_batch(
        &server,
        "basic",
        json!([{ "oid": ABC_OID, "size": 3, "actions": { "upload": {
            "href": format!("{}/storage", server.uri()),
            "header": { "Content-Type": "application/x-test" },
        } } }]),
    )
    .await;
    Mock::given(method("PUT"))
        .and(path("/storage"))
        .and(wiremock::matchers::header(
            "Content-Type",
            "application/x-test",
        ))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;

    let mut config = fast_config();
    config.detect_content_type = true;
    let report = upload_abc(&server, config).await;
    assert!(report.is_complete_success(), "{:?}", report.failed);
    let put = &server.received_requests().await.unwrap()[1];
    assert_eq!(put.headers.get_all("content-type").iter().count(), 1);
}

/// A failing verify request is sent `max_verifies` times, then the
/// upload fails.
#[tokio::test]
async fn verify_is_tried_max_verifies_times() {
    let server = MockServer::start().await;
    mount_batch(
        &server,
        "basic",
        json!([{ "oid": ABC_OID, "size": 3, "actions": {
            "upload": { "href": format!("{}/storage", server.uri()) },
            "verify": { "href": format!("{}/verify", server.uri()) },
        } }]),
    )
    .await;
    Mock::given(method("PUT"))
        .and(path("/storage"))
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/verify"))
        .respond_with(ResponseTemplate::new(500))
        .expect(5)
        .mount(&server)
        .await;

    let mut config = fast_config();
    config.max_verifies = 5;
    let report = upload_abc(&server, config).await;
    only_failure(&report);
}

/// An upload follows ten redirects, and fails on an eleventh.
#[tokio::test]
async fn upload_follows_at_most_ten_redirects() {
    for (hops, ok) in [(10, true), (11, false)] {
        let server = MockServer::start().await;
        mount_batch(
            &server,
            "basic",
            json!([{ "oid": ABC_OID, "size": 3, "actions": { "upload": {
                "href": format!("{}/hop/0", server.uri()),
            } } }]),
        )
        .await;
        for hop in 0..hops {
            Mock::given(method("PUT"))
                .and(path(format!("/hop/{hop}")))
                .respond_with(
                    ResponseTemplate::new(307)
                        .insert_header("Location", format!("/hop/{}", hop + 1)),
                )
                .mount(&server)
                .await;
        }
        Mock::given(method("PUT"))
            .and(path(format!("/hop/{hops}")))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;

        let report = upload_abc(&server, fast_config()).await;
        if ok {
            assert!(report.is_complete_success(), "{:?}", report.failed);
        } else {
            assert_eq!(only_failure(&report), "too many redirects");
        }
    }
}

/// Upload `abc` with tus, against a server whose HEAD answers with
/// `upload_offset`, and return the report. No `PATCH` is expected.
async fn tus_upload_with_offset(upload_offset: Option<&str>) -> git_lfs_transfer::Report {
    let server = MockServer::start().await;
    mount_batch(
        &server,
        "tus",
        json!([{ "oid": ABC_OID, "size": 3, "actions": { "upload": {
            "href": format!("{}/storage", server.uri()),
        } } }]),
    )
    .await;
    let mut head = ResponseTemplate::new(200);
    if let Some(offset) = upload_offset {
        head = head.insert_header("Upload-Offset", offset);
    }
    Mock::given(method("HEAD"))
        .and(path("/storage"))
        .respond_with(head)
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .respond_with(ResponseTemplate::new(204))
        .expect(0)
        .mount(&server)
        .await;

    let mut config = fast_config();
    config.tus = true;
    upload_abc(&server, config).await
}

/// A tus.io server that has every byte, or more, gets no `PATCH`. A
/// missing or invalid `Upload-Offset` fails the upload.
#[tokio::test]
async fn tus_upload_offsets() {
    for offset in ["3", "4"] {
        let report = tus_upload_with_offset(Some(offset)).await;
        assert!(
            report.is_complete_success(),
            "{offset}: {:?}",
            report.failed
        );
    }
    let err = only_failure(&tus_upload_with_offset(None).await);
    assert!(err.starts_with("missing Upload-Offset header"), "{err}");
    let err = only_failure(&tus_upload_with_offset(Some("x")).await);
    assert!(err.contains("\"x\""), "{err}");
}

// ---------- custom adapters ------------------------------------------------

/// Download `abc` through a custom adapter, a shell script that answers
/// `init` with `init` and the download request with the lines of `replies`,
/// and return the failure. `{dir}` in a reply is the script's directory.
#[cfg(unix)]
async fn custom_download_failure(init: &str, replies: &[&str]) -> String {
    use std::os::unix::fs::PermissionsExt;

    let server = MockServer::start().await;
    mount_batch(
        &server,
        "sh",
        json!([{ "oid": ABC_OID, "size": 3, "actions": { "download": {
            "href": format!("{}/storage", server.uri()),
        } } }]),
    )
    .await;

    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("wrong"), "xyz").unwrap();
    let mut script = format!("#!/bin/sh\nread line\necho '{init}'\nread line\n");
    for reply in replies {
        let reply = reply.replace("{dir}", dir.path().to_str().unwrap());
        script.push_str(&format!("echo '{reply}'\n"));
    }
    script.push_str("read line\n");
    let adapter = dir.path().join("adapter");
    std::fs::write(&adapter, script).unwrap();
    std::fs::set_permissions(&adapter, std::fs::Permissions::from_mode(0o755)).unwrap();

    let (_tmp, store, _) = make_transfer(&server);
    let api = ApiClient::new(Url::parse(&server.uri()).unwrap(), Auth::None);
    let mut config = fast_config();
    config.custom_adapters = vec![git_lfs_transfer::CustomAdapter::new(
        "sh",
        adapter.to_str().unwrap(),
    )];
    let report = Transfer::new(api, store.clone(), config)
        .download(vec![ObjectSpec::new(ABC_OID, 3)], None, None)
        .await
        .unwrap();
    assert!(!store.contains(Oid::from_hex(ABC_OID).unwrap()));
    only_failure(&report)
}

/// Each way a custom adapter can break the protocol fails the download
/// with its own message.
#[cfg(unix)]
#[tokio::test]
async fn custom_adapter_protocol_errors() {
    let complete = |rest: &str| format!(r#"{{"event":"complete","oid":"{ABC_OID}"{rest}}}"#);
    let cases: Vec<(&str, Vec<String>, String)> = vec![
        (
            r#"{"error":{"code":32,"message":"no init"}}"#,
            vec![],
            "error initializing custom adapter \"sh\" worker 0".into(),
        ),
        (
            "{}",
            vec![complete("")],
            format!("sent no path for {ABC_OID}"),
        ),
        (
            "{}",
            vec![complete(r#","path":"{dir}/wrong""#)],
            "downloaded file failed checks".into(),
        ),
        (
            "{}",
            vec![complete(r#","error":{"code":2,"message":"boom"}"#)],
            format!("error transferring \"{ABC_OID}\""),
        ),
        (
            "{}",
            vec![r#"{"event":"progress","oid":"abc","bytesSoFar":1}"#.into()],
            format!("unexpected OID \"abc\" in response, expecting \"{ABC_OID}\""),
        ),
        (
            "{}",
            vec![format!(r#"{{"event":"bogus","oid":"{ABC_OID}"}}"#)],
            "invalid message \"bogus\" from custom adapter \"sh\"".into(),
        ),
        (
            "{}",
            vec!["not json".into()],
            "the custom adapter sent a message that isn't valid JSON".into(),
        ),
    ];
    for (init, replies, expected) in cases {
        let replies: Vec<&str> = replies.iter().map(String::as_str).collect();
        let err = custom_download_failure(init, &replies).await;
        assert!(err.contains(&expected), "{replies:?}: {err}");
    }
}

// ---------- cancelling -----------------------------------------------------

/// Wait up to ten seconds for `rx` to yield an event that `matches`.
async fn wait_for(rx: &mut UnboundedReceiver<Event>, matches: impl Fn(&Event) -> bool) {
    let wait = async {
        while let Some(event) = rx.recv().await {
            if matches(&event) {
                return;
            }
        }
        panic!("the transfer ended first");
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .expect("no such event");
}

/// A download cancelled while its body is arriving stops at once,
/// returns `Cancelled`, and keeps what it got in the partial file, for a
/// later download to resume from.
#[tokio::test]
async fn cancelled_download_stops_and_keeps_the_partial_file() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let server = MockServer::start().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let href = format!("http://{}/storage", listener.local_addr().unwrap());
    // Send one byte of the three, then nothing.
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = sock.read(&mut buf).await.unwrap();
        sock.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 3\r\n\r\na")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_secs(60)).await;
        drop(sock);
    });
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "objects": [{ "oid": ABC_OID, "size": 3,
                "actions": { "download": { "href": href } } }]
        })))
        .mount(&server)
        .await;

    let (_tmp, store, transfer) = make_transfer(&server);
    let cancel = transfer.cancel_handle();
    let (tx, mut rx) = unbounded_channel();
    let download = tokio::spawn(async move {
        transfer
            .download(vec![ObjectSpec::new(ABC_OID, 3)], None, Some(tx))
            .await
    });
    wait_for(&mut rx, |e| {
        matches!(e, Event::Progress { bytes_done: 1, .. })
    })
    .await;
    cancel.cancel();

    let result = tokio::time::timeout(Duration::from_secs(10), download)
        .await
        .expect("the download didn't stop")
        .unwrap();
    assert!(
        matches!(result, Err(git_lfs_transfer::TransferError::Cancelled)),
        "{result:?}"
    );
    let oid = Oid::from_hex(ABC_OID).unwrap();
    assert!(!store.contains(oid));
    assert_eq!(std::fs::read(store.incomplete_path(oid)).unwrap(), b"a");
}

/// A queue that was cancelled sends no batch request.
#[tokio::test]
async fn cancelled_queue_sends_no_batch_request() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/objects/batch"))
        .respond_with(ResponseTemplate::new(500))
        .expect(0)
        .mount(&server)
        .await;
    let (_tmp, _store, transfer) = make_transfer(&server);
    transfer.cancel_handle().cancel();
    let result = transfer
        .download(vec![ObjectSpec::new(ABC_OID, 3)], None, None)
        .await;
    assert!(
        matches!(result, Err(git_lfs_transfer::TransferError::Cancelled)),
        "{result:?}"
    );
}

/// A custom adapter in the middle of a download gets `terminate` when the
/// transfer is cancelled, so it can clean up, and isn't killed.
#[cfg(unix)]
#[tokio::test]
async fn cancelled_custom_adapter_gets_terminate() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new().unwrap();
    let marks = dir.path().to_str().unwrap();
    // Answer `init`, take the download and never answer it, and record
    // `terminate`.
    let script = format!(
        "#!/bin/sh\n\
         while IFS= read -r line; do\n\
         case \"$line\" in\n\
         *'\"init\"'*) echo '{{}}' ;;\n\
         *'\"download\"'*) touch '{marks}/download' ;;\n\
         *'\"terminate\"'*) touch '{marks}/terminate'; exit 0 ;;\n\
         esac\n\
         done\n"
    );
    let adapter = dir.path().join("adapter");
    std::fs::write(&adapter, script).unwrap();
    std::fs::set_permissions(&adapter, std::fs::Permissions::from_mode(0o755)).unwrap();

    let server = MockServer::start().await;
    let (_tmp, store, _) = make_transfer(&server);
    let api = ApiClient::new(Url::parse(&server.uri()).unwrap(), Auth::None);
    let mut config = fast_config();
    // A standalone adapter needs no batch request.
    config.standalone = Some(git_lfs_transfer::CustomAdapter::new(
        "sh",
        adapter.to_str().unwrap(),
    ));
    let transfer = Transfer::new(api, store, config);
    let cancel = transfer.cancel_handle();
    let download = tokio::spawn(async move {
        transfer
            .download(vec![ObjectSpec::new(ABC_OID, 3)], None, None)
            .await
    });
    let wait = async {
        while !dir.path().join("download").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .expect("the adapter got no download");
    cancel.cancel();

    let result = tokio::time::timeout(Duration::from_secs(10), download)
        .await
        .expect("the download didn't stop")
        .unwrap();
    assert!(
        matches!(result, Err(git_lfs_transfer::TransferError::Cancelled)),
        "{result:?}"
    );
    assert!(dir.path().join("terminate").exists());
}
