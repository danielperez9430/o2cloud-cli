//! The binary against a mock O2 Cloud: what each command asks for, what
//! it prints, and its exit code. See `common` for the harness.
//!
//! Debug builds only: a release build has no test switch, and would use
//! the real session (the harness checks it too).
#![cfg(debug_assertions)]

mod common;

use common::*;
use serde_json::json;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

const ROOT: u64 = 1;
const FOTOS: u64 = 2;

async fn account(o2: &O2) {
    o2.folders(&[(ROOT, "/", 0), (FOTOS, "Fotos", ROOT)]).await;
}

#[tokio::test]
async fn ls_folder_json() {
    let o2 = O2::start().await;
    account(&o2).await;
    o2.media(json!([
        {"id": "10", "name": "b.jpg", "folder": FOTOS, "size": 30,
         "date": 1_700_000_300_000u64, "uploaded": 1_700_000_100_000u64,
         "creationdate": 1_600_000_000_000u64},
        {"id": "11", "name": "a.jpg", "folder": FOTOS, "size": 10,
         "date": 1_700_000_200_000u64, "uploaded": 1_700_000_200_000u64},
        {"id": "12", "name": "root.txt", "folder": ROOT, "size": 1, "date": 1u64}
    ]))
    .await;

    let out = o2.cmd().args(["ls", "/Fotos", "--json"]).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v = json_out(&out);
    // Schema 2: one object, header first.
    let keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
    assert_eq!(keys, ["schema", "command", "run", "items", "summary"]);
    assert_eq!(
        (v["schema"].as_u64(), v["command"].as_str()),
        (Some(2), Some("ls"))
    );
    assert_eq!(v["summary"]["path"], "/Fotos");
    assert_eq!(
        (
            v["summary"]["files"].as_u64(),
            v["summary"]["bytes"].as_u64()
        ),
        (Some(2), Some(40))
    );
    let names: Vec<_> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["name"].clone())
        .collect();
    assert_eq!(names, [json!("a.jpg"), json!("b.jpg")]);
    let b = &v["items"][1];
    assert_eq!(b["kind"], "file");
    assert_eq!(b["ids"], json!([10]));
    assert_eq!(b["path"], "/Fotos/b.jpg");
    assert_eq!(b["folderid"], FOTOS);
    assert_eq!(b["size"], 30);
    assert_eq!(b["date"], "2020-09-13T12:26:40Z");
    assert_eq!(b["added"], "2023-11-14T22:15:00Z");

    // Every request carries the session's key, and only goes to the mock.
    let requests = o2.requests().await;
    assert!(!requests.is_empty());
    for r in requests {
        assert!(r.contains("validationkey=KEY"), "{r}");
    }
}

#[tokio::test]
async fn ls_sorted_by_added_newest_first() {
    let o2 = O2::start().await;
    account(&o2).await;
    o2.media(json!([
        {"id": "10", "name": "renamed-later.jpg", "folder": FOTOS, "size": 1,
         "date": 1_700_000_900_000u64, "uploaded": 1_700_000_000_000u64},
        {"id": "11", "name": "newest.jpg", "folder": FOTOS, "size": 1,
         "date": 1_700_000_500_000u64, "uploaded": 1_700_000_500_000u64},
        {"id": "12", "name": "middle.jpg", "folder": ROOT, "size": 1,
         "date": 1_700_000_300_000u64, "uploaded": 1_700_000_300_000u64}
    ]))
    .await;
    let out = o2
        .cmd()
        .args(["ls", "-a", "-s", "added", "-r", "--limit", "2", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v = json_out(&out);
    assert_eq!(v["summary"]["total"], 3);
    let paths: Vec<_> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].clone())
        .collect();
    assert_eq!(paths, [json!("/Fotos/newest.jpg"), json!("/middle.jpg")]);
}

#[tokio::test]
async fn quota_json() {
    let o2 = O2::start().await;
    account(&o2).await;
    Mock::given(method("GET"))
        .and(path("/sapi/media"))
        .and(query_param("action", "get-storage-space"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {"quota": 1000, "used": 400, "free": 600, "softdeleted": 50}
        })))
        .expect(1)
        .mount(&o2.server)
        .await;
    let out = o2.cmd().args(["quota", "--json"]).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v = json_out(&out);
    assert_eq!(v["items"], json!([]));
    let q = &v["summary"];
    assert_eq!(
        (
            q["quota"].as_u64(),
            q["used"].as_u64(),
            q["free"].as_u64(),
            q["trash"].as_u64()
        ),
        (Some(1000), Some(400), Some(600), Some(50))
    );
}

#[tokio::test]
async fn a_read_whose_connection_drops_is_tried_again() {
    let o2 = O2::start().await;
    account(&o2).await;
    Mock::given(method("GET"))
        .and(path("/sapi/media"))
        .and(query_param("action", "get-storage-space"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {"quota": 1000, "used": 400, "free": 600, "softdeleted": 50}
        })))
        .mount(&o2.server)
        .await;
    let quota = |proxy: &str| {
        o2.cmd()
            .env("O2CLOUD_TEST_SERVER", proxy)
            .env("O2CLOUD_TRACE", "1")
            .args(["quota", "--json"])
            .output()
            .unwrap()
    };
    let dropped = |out: &std::process::Output| {
        stderr(out)
            .lines()
            .filter(|l| l.contains("get-storage-space → error after"))
            .count()
    };
    // Two dropped: answered on the third try.
    let out = quota(&dropping(&o2, "get-storage-space", 2));
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(dropped(&out), 2, "{}", stderr(&out));
    assert_eq!(json_out(&out)["summary"]["used"], 400);

    // Dropped every time: the error, after three retries.
    let out = quota(&dropping(&o2, "get-storage-space", usize::MAX));
    assert_eq!(out.status.code(), Some(7), "{}", stderr(&out));
    assert_eq!(dropped(&out), 4, "{}", stderr(&out));
}

#[tokio::test]
async fn a_write_whose_connection_drops_is_not_sent_again() {
    let o2 = O2::start().await;
    account(&o2).await;
    o2.media(json!([])).await;
    // The folder list (a read) gets through; the folder's creation is
    // dropped, and not sent again: it may have been made.
    let out = o2
        .cmd()
        .env(
            "O2CLOUD_TEST_SERVER",
            dropping(&o2, "action=save", usize::MAX),
        )
        .env("O2CLOUD_TRACE", "1")
        .args(["mkdir", "Nueva"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(7), "{}", stderr(&out));
    let saves = stderr(&out)
        .lines()
        .filter(|l| l.contains("action=save"))
        .count();
    assert_eq!(saves, 1, "{}", stderr(&out));
}

#[tokio::test]
async fn offline_is_said_after_one_retry() {
    let o2 = O2::start().await;
    // Nothing listens there.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let out = o2
        .cmd()
        .env("O2CLOUD_TEST_SERVER", format!("http://127.0.0.1:{port}"))
        .env("O2CLOUD_TRACE", "1")
        .args(["quota", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(7), "{}", stderr(&out));
    // The session check, tried twice, and nothing after it.
    assert_eq!(
        stderr(&out).matches("→ error after").count(),
        2,
        "{}",
        stderr(&out)
    );
}

#[tokio::test]
async fn errors_are_told_by_their_status_and_code() {
    let quota = |o2: &O2| o2.cmd().args(["quota", "--json"]).output().unwrap();
    // A server error, still there after the retries: worth trying again.
    let o2 = O2::start().await;
    account(&o2).await;
    Mock::given(method("GET"))
        .and(path("/sapi/media"))
        .and(query_param("action", "get-storage-space"))
        .respond_with(ResponseTemplate::new(502).set_body_string("bad gateway"))
        .mount(&o2.server)
        .await;
    let out = quota(&o2);
    assert_eq!(out.status.code(), Some(7), "{}", stderr(&out));
    let v = json_out(&out);
    assert_eq!(v["error"]["code"], "server_error");
    assert_eq!(v["error"]["retryable"], true);
    assert_eq!(v["error"]["status"], 502);
    assert_eq!(v["error"]["sapi_code"], json!(null));

    // Refused, with SAPI's error envelope: not the server's fault, even
    // if its message mentions a status 5xx.
    let o2 = O2::start().await;
    account(&o2).await;
    Mock::given(method("GET"))
        .and(path("/sapi/media"))
        .and(query_param("action", "get-storage-space"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "error": {"code": "COM-1001", "message": "bad request (status 500)"}
        })))
        .mount(&o2.server)
        .await;
    let out = quota(&o2);
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let v = json_out(&out);
    assert_eq!(v["error"]["code"], "api_error");
    assert_eq!(v["error"]["retryable"], false);
    assert_eq!(v["error"]["status"], 400);
    assert_eq!(v["error"]["sapi_code"], "COM-1001");
}

#[tokio::test]
async fn mkdir_creates_under_root() {
    let o2 = O2::start().await;
    account(&o2).await;
    Mock::given(method("POST"))
        .and(path("/sapi/media/folder"))
        .and(query_param("action", "save"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": 77})))
        .expect(1)
        .mount(&o2.server)
        .await;
    let out = o2.cmd().args(["mkdir", "Nueva"]).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let reqs = o2.server.received_requests().await.unwrap();
    let save = reqs
        .iter()
        .find(|r| r.url.query().unwrap_or("").contains("action=save"))
        .unwrap();
    let body: serde_json::Value = serde_json::from_slice(&save.body).unwrap();
    assert_eq!(body["data"]["name"], "Nueva");
    assert_eq!(body["data"]["parentid"], ROOT);
}

#[tokio::test]
async fn mkdir_takes_an_id_given_as_text() {
    // The new folder's ID as a string: taken, not a failure (a retry
    // would make the folder twice).
    let o2 = O2::start().await;
    account(&o2).await;
    Mock::given(method("POST"))
        .and(path("/sapi/media/folder"))
        .and(query_param("action", "save"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "78"})))
        .expect(1)
        .mount(&o2.server)
        .await;
    let out = o2
        .cmd()
        .args(["mkdir", "Nueva", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v = json_out(&out);
    let created = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["action"] == "created")
        .unwrap();
    assert_eq!(created["ids"], json!([78]));
}

#[tokio::test]
async fn mkdir_over_the_folder_limit() {
    let o2 = O2::start().await;
    account(&o2).await;
    Mock::given(method("POST"))
        .and(path("/sapi/media/folder"))
        .and(query_param("action", "save"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "error": {"code": "FOL-1035", "message": "Max number of folders reached"}
        })))
        .expect(1)
        .mount(&o2.server)
        .await;
    let out = o2
        .cmd()
        .args(["mkdir", "Nueva", "--json"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = stderr(&out) + &String::from_utf8_lossy(&out.stdout);
    assert!(err.contains("FOL-1035"), "{err}");
    assert!(err.contains("10,000") || err.contains("10000"), "{err}");
}

#[tokio::test]
async fn upload_small_file() {
    let o2 = O2::start().await;
    account(&o2).await;
    o2.media(json!([])).await;
    Mock::given(method("POST"))
        .and(path("/sapi/upload"))
        .and(query_param("action", "save"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "555"})))
        .expect(1)
        .mount(&o2.server)
        .await;
    write(&o2.local(), "a.txt", b"hey");
    let out = o2
        .cmd()
        .args(["upload", "a.txt", "-f", "Fotos", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v = json_out(&out);
    assert_eq!(v["command"], "upload");
    let item = &v["items"][0];
    assert_eq!(item["kind"], "file");
    assert_eq!(item["action"], "uploaded");
    assert_eq!(item["ids"], json!([555]));
    assert_eq!(item["folderid"], FOTOS);
    assert_eq!(item["path"], "/Fotos/a.txt");
    assert!(item["local"].as_str().unwrap().ends_with("a.txt"));
    assert!(std::path::Path::new(item["local"].as_str().unwrap()).is_absolute());
    assert_eq!(v["summary"]["uploaded"], 1);
    assert_eq!(v["summary"]["bytes"], 3);

    // Sent as multipart, with the file's bytes and its name and folder.
    let reqs = o2.server.received_requests().await.unwrap();
    let up = reqs
        .iter()
        .find(|r| r.url.path() == "/sapi/upload")
        .unwrap();
    let body = String::from_utf8_lossy(&up.body);
    assert!(body.contains("hey"), "{body}");
    assert!(body.contains("\"name\":\"a.txt\""), "{body}");
    assert!(body.contains(&format!("\"folderid\":{FOTOS}")), "{body}");
}

#[tokio::test]
async fn upload_answered_504_then_listed_is_found() {
    let o2 = O2::start().await;
    account(&o2).await;
    // Before the upload the folder is empty; once the 504 came, the file
    // shows up (stored all the same), uploaded after the run started.
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    Mock::given(method("POST"))
        .and(path("/sapi/media"))
        .and(query_param("action", "get"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"media": []}})))
        .up_to_n_times(1)
        .expect(1)
        .mount(&o2.server)
        .await;
    o2.changes().await;
    Mock::given(method("POST"))
        .and(path("/sapi/upload"))
        .respond_with(ResponseTemplate::new(504).set_body_string("Gateway Timeout"))
        .expect(1)
        .mount(&o2.server)
        .await;
    let local = o2.local();
    let file = write(&local, "big.bin", &[7u8; 2048]);
    let mtime = std::fs::metadata(&file)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    o2.media(json!([
        {"id": "900", "name": "big.bin", "folder": FOTOS, "size": 2048,
         "date": now_ms + 5_000, "uploaded": now_ms + 5_000,
         "modificationdate": mtime, "creationdate": mtime}
    ]))
    .await;

    let out = o2
        .cmd()
        .env("O2CLOUD_LANDED_WAIT", "60")
        .args(["upload", "big.bin", "-f", "Fotos", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v = json_out(&out);
    assert_eq!(v["items"][0]["action"], "uploaded");
    assert_eq!(v["items"][0]["ids"], json!([900]));
}

#[tokio::test]
async fn upload_answered_503_after_sending_it_all_is_not_sent_again() {
    let o2 = O2::start().await;
    account(&o2).await;
    // A 503 once the whole file was sent may come from a gateway after the
    // server stored it: not sent again (a duplicate), but looked for, as
    // after a 504. Before the upload the folder is empty; then it is there.
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    Mock::given(method("POST"))
        .and(path("/sapi/media"))
        .and(query_param("action", "get"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"media": []}})))
        .up_to_n_times(1)
        .expect(1)
        .mount(&o2.server)
        .await;
    o2.changes().await;
    Mock::given(method("POST"))
        .and(path("/sapi/upload"))
        .respond_with(ResponseTemplate::new(503).set_body_string("Service Unavailable"))
        .expect(1)
        .mount(&o2.server)
        .await;
    let local = o2.local();
    let file = write(&local, "big.bin", &[7u8; 2048]);
    let mtime = std::fs::metadata(&file)
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    o2.media(json!([
        {"id": "900", "name": "big.bin", "folder": FOTOS, "size": 2048,
         "date": now_ms + 5_000, "uploaded": now_ms + 5_000,
         "modificationdate": mtime, "creationdate": mtime}
    ]))
    .await;

    let out = o2
        .cmd()
        .env("O2CLOUD_LANDED_WAIT", "60")
        .args(["upload", "big.bin", "-f", "Fotos", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v = json_out(&out);
    assert_eq!(v["items"][0]["action"], "uploaded");
    assert_eq!(v["items"][0]["ids"], json!([900]));
}

#[tokio::test]
async fn expired_session_without_renewal() {
    let o2 = O2::start().await;
    Mock::given(method("POST"))
        .and(path("/sapi/media/folder"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&o2.server)
        .await;
    let out = o2.cmd().args(["ls", "--json"]).output().unwrap();
    assert_eq!(out.status.code(), Some(4), "{}", stderr(&out));
    let v = json_out(&out);
    assert_eq!(v["error"]["exit_code"], 4);
}

#[tokio::test]
async fn rm_waits_while_validating() {
    let o2 = O2::start().await;
    account(&o2).await;
    o2.media(json!([{"id": "10", "name": "a.jpg", "folder": FOTOS, "size": 3, "date": 1u64}]))
        .await;
    // The file was just uploaded: SAPI says MED-1017 twice, then deletes.
    Mock::given(method("POST"))
        .and(path("/sapi/media/file"))
        .and(query_param("action", "delete"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "error": {"code": "MED-1017", "message": "Media not validated"}
        })))
        .up_to_n_times(2)
        .expect(2)
        .mount(&o2.server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sapi/media/file"))
        .and(query_param("action", "delete"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"success": "ok"})))
        .expect(1)
        .mount(&o2.server)
        .await;
    let out = o2
        .cmd()
        .args(["rm", "/Fotos/a.jpg", "-y"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let deletes = o2
        .requests()
        .await
        .into_iter()
        .filter(|r| r.contains("action=delete"))
        .count();
    assert_eq!(deletes, 3);
}

#[tokio::test]
async fn rmdir_waits_while_validating_even_with_an_error_status() {
    let o2 = O2::start().await;
    o2.folders(&[(ROOT, "/", 0), (FOTOS, "Fotos", ROOT)]).await;
    o2.media(json!([])).await;
    // Just made: SAPI says MED-1017, with a 400, then deletes.
    Mock::given(method("POST"))
        .and(path("/sapi/media/folder"))
        .and(query_param("action", "softdelete"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "error": {"code": "MED-1017", "message": "Media not validated"}
        })))
        .up_to_n_times(1)
        .expect(1)
        .mount(&o2.server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sapi/media/folder"))
        .and(query_param("action", "softdelete"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"success": "ok"})))
        .expect(1)
        .mount(&o2.server)
        .await;
    let out = o2
        .cmd()
        .args(["rm", "-r", "/Fotos", "-y"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
}

#[tokio::test]
async fn an_outage_answer_to_the_folder_list_is_the_servers_failure() {
    let o2 = O2::start().await;
    Mock::given(method("POST"))
        .and(path("/sapi/media/folder"))
        .and(query_param("action", "get"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "error": {"code": "FOL-1000", "message": "Unknown error"}
        })))
        .mount(&o2.server)
        .await;
    let out = o2.cmd().args(["ls", "--json"]).output().unwrap();
    assert_eq!(out.status.code(), Some(7), "{}", stderr(&out));
    assert_eq!(json_out(&out)["error"]["code"], "server_error");
}

#[test]
fn test_variables_go_together() {
    let dir = tempfile::tempdir().unwrap();
    // A test server without a test folder would use the real session; a
    // test folder without a test server, the real service.
    for (server, folder) in [(true, false), (false, true)] {
        let mut cmd = bare_cmd();
        if server {
            cmd.env("O2CLOUD_TEST_SERVER", "http://127.0.0.1:9");
        }
        if folder {
            cmd.env("O2CLOUD_TEST_DIR", dir.path());
        }
        let out = cmd.args(["ls"]).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
        assert!(stderr(&out).contains("go together"));
    }

    // Nor a server that isn't this machine.
    let out = bare_cmd()
        .env("O2CLOUD_TEST_SERVER", "http://example.com:8080")
        .env("O2CLOUD_TEST_DIR", dir.path())
        .args(["ls"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    // Nothing was written in the folder: it stopped before anything.
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

/// The token the mobile-app login keeps: it carries a refresh token, so
/// the session renews itself.
fn app_token() -> String {
    use base64::Engine;
    let token = json!({"data": {"refreshtoken": "test-refresh", "pat": "x"}});
    base64::engine::general_purpose::STANDARD.encode(token.to_string())
}

async fn app_session() -> O2 {
    O2::start_with(Some(json!({
        "validationkey": KEY,
        "jsessionid": "test-jsessionid",
        "access_token": app_token(),
        "platform": "app",
        "msisdn": "600000000",
        "device_id": "test-device",
        "logged_in_at": 1_700_000_000u64,
    })))
    .await
}

#[tokio::test]
async fn app_session_renews_itself() {
    let o2 = app_session().await;
    // The old key is refused; the renewal gives a new one, which works.
    Mock::given(method("POST"))
        .and(path("/sapi/media/folder"))
        .and(query_param("validationkey", KEY))
        .respond_with(ResponseTemplate::new(401))
        .mount(&o2.server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sapi/login/oauth"))
        .and(query_param("action", "login"))
        .and(wiremock::matchers::header(
            "authorization",
            format!("oauth {}", app_token()).as_str(),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {"jsessionid": "renewed-jsessionid", "validationkey": "renewed-key"}
        })))
        .expect(1)
        .mount(&o2.server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sapi/media/folder"))
        .and(query_param("validationkey", "renewed-key"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": {"folders": [{"id": ROOT, "name": "/", "parentid": 0}]}
        })))
        .expect(1..)
        .mount(&o2.server)
        .await;
    o2.media(json!([])).await;

    let out = o2.cmd().args(["ls", "--json"]).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let saved = o2.saved_session().unwrap();
    assert_eq!(saved["validationkey"], "renewed-key");
    assert_eq!(saved["jsessionid"], "renewed-jsessionid");
    // The refresh token is kept, for the next renewal.
    assert_eq!(saved["access_token"], app_token());
}

#[tokio::test]
async fn app_session_renewal_refused() {
    let o2 = app_session().await;
    Mock::given(method("POST"))
        .and(path("/sapi/media/folder"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&o2.server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sapi/login/oauth"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&o2.server)
        .await;
    let out = o2.cmd().args(["ls", "--json"]).output().unwrap();
    assert_eq!(out.status.code(), Some(4), "{}", stderr(&out));
    assert_eq!(json_out(&out)["error"]["exit_code"], 4);
    // The stored session isn't replaced by anything.
    assert_eq!(o2.saved_session().unwrap()["validationkey"], KEY);
}

#[tokio::test]
async fn login_with_session_cookies() {
    let o2 = O2::start_with(None).await;
    // The login checks the cookies against the profile.
    Mock::given(method("GET"))
        .and(path("/sapi/profile/role"))
        .and(query_param("validationkey", "pasted-key"))
        .and(wiremock::matchers::header(
            "cookie",
            "JSESSIONID=pasted-jsessionid",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {}})))
        .expect(1)
        .mount(&o2.server)
        .await;
    let out = o2
        .cmd()
        .args([
            "login",
            "--jsessionid",
            "pasted-jsessionid",
            "--validationkey",
            "pasted-key",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let saved = o2.saved_session().unwrap();
    assert_eq!(saved["jsessionid"], "pasted-jsessionid");
    assert_eq!(saved["validationkey"], "pasted-key");
    assert_eq!(saved["platform"], "web");
}

#[tokio::test]
async fn login_with_rejected_cookies() {
    let o2 = O2::start_with(None).await;
    Mock::given(method("GET"))
        .and(path("/sapi/profile/role"))
        .respond_with(ResponseTemplate::new(401))
        .expect(1)
        .mount(&o2.server)
        .await;
    let out = o2
        .cmd()
        .args(["login", "--jsessionid", "old", "--validationkey", "old"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(4), "{}", stderr(&out));
    assert!(o2.saved_session().is_none());
}

#[tokio::test]
async fn app_login_never_opens_a_window_in_a_test() {
    // The mobile-app login opens Telefónica's page in a window first
    // thing: a test run must stop there, at the guard.
    let o2 = O2::start_with(None).await;
    let out = o2
        .cmd()
        .env("O2CLOUD_LOGIN_WINDOW", "1")
        .args([
            "login",
            "--oauth-client-id",
            "test-id",
            "--oauth-client-secret",
            "test-secret",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = stderr(&out);
    // A build without the window says so instead (and how to log in).
    let why = if cfg!(feature = "login-window") {
        "no login window in a test run"
    } else {
        "this build of o2cloud has no login window"
    };
    assert!(err.contains(why), "{err}");
    if !cfg!(feature = "login-window") {
        assert!(err.contains("--jsessionid"), "{err}");
    }
    assert!(o2.saved_session().is_none());
    assert!(o2.requests().await.is_empty());
}

#[tokio::test]
async fn a_redirect_elsewhere_is_refused() {
    // A link on the mock that redirects to the real download host.
    let o2 = O2::start().await;
    account(&o2).await;
    o2.media(
        json!([{"id": "10", "name": "a.txt", "folder": FOTOS, "size": 3, "date": 1u64,
                     "url": format!("{}/dl/a.txt", o2.server.uri())}]),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/dl/a.txt"))
        .respond_with(
            ResponseTemplate::new(302)
                .insert_header("location", "https://dl.o2online.es/secret/a.txt"),
        )
        .expect(1..)
        .mount(&o2.server)
        .await;
    let out = o2
        .cmd()
        .args(["download", "/Fotos/a.txt", "-o", "a.txt"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = stderr(&out);
    // reqwest says no more than this of the policy's refusal.
    assert!(err.contains("error following redirect"), "{err}");
    let got = std::fs::read(o2.local().join("a.txt")).unwrap_or_default();
    assert!(got.is_empty());
}

#[tokio::test]
async fn a_url_elsewhere_is_refused() {
    // The server hands out a download link on the real host: a test run
    // must not follow it.
    let o2 = O2::start().await;
    account(&o2).await;
    o2.media(
        json!([{"id": "10", "name": "a.txt", "folder": FOTOS, "size": 3, "date": 1u64,
                     "url": "https://dl.o2online.es/secret/a.txt"}]),
    )
    .await;
    let out = o2
        .cmd()
        .args(["download", "/Fotos/a.txt", "-o", "a.txt"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(
        err.contains("a test run tried to reach dl.o2online.es"),
        "{err}"
    );
    // Nothing came from it (the run stopped before sending).
    let got = std::fs::read(o2.local().join("a.txt")).unwrap_or_default();
    assert!(got.is_empty());
}

#[tokio::test]
async fn capabilities_say_whether_the_login_window_is_there() {
    let o2 = O2::start_with(None).await;
    let out = o2.cmd().args(["capabilities", "--json"]).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v = json_out(&out);
    let features: Vec<&str> = v["summary"]["features"]
        .as_array()
        .or_else(|| v["items"][0]["features"].as_array())
        .unwrap_or_else(|| panic!("{v}"))
        .iter()
        .map(|f| f.as_str().unwrap())
        .collect();
    assert!(features.contains(&"login_session"));
    assert!(features.contains(&"profiles") && features.contains(&"local_mirror"));
    assert_eq!(features.contains(&"keychain"), cfg!(feature = "keychain"));
    for f in ["login_app", "login_web"] {
        assert_eq!(features.contains(&f), cfg!(feature = "login-window"), "{f}");
    }
}

#[tokio::test]
async fn a_panic_off_the_main_thread_ends_the_run_with_101() {
    // A panic in a blocking task or a ticker: the run ends with exit code
    // 101 and its JSON says so, rather than waiting forever.
    let o2 = O2::start().await;
    for args in [&["--json", "quota"][..], &["quota"]] {
        let mut child = o2.spawn_with_env(args, &[("O2CLOUD_TEST_PANIC", "thread")]);
        let started = std::time::Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            assert!(
                started.elapsed() < std::time::Duration::from_secs(20),
                "{args:?}: still running after a panic"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        assert_eq!(status.code(), Some(101), "{args:?}");
        let out = child.wait_with_output().unwrap();
        if args[0] == "--json" {
            let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(v["error"]["code"], "crash");
            assert_eq!(v["error"]["exit_code"], 101);
        }
    }
}

#[tokio::test]
async fn login_with_cookies_it_couldnt_check_saves_nothing() {
    // A 5xx, a firewall's 403 or an HTML page: not a session, and not a
    // rejection either; the working session stays.
    for answer in [
        ResponseTemplate::new(500).set_body_string("oops"),
        ResponseTemplate::new(403).set_body_string("<html>blocked</html>"),
        ResponseTemplate::new(200).set_body_string("<html>login</html>"),
    ] {
        let o2 = O2::start().await;
        Mock::given(method("GET"))
            .and(path("/sapi/profile/role"))
            .respond_with(answer)
            .mount(&o2.server)
            .await;
        let out = o2
            .cmd()
            .args(["login", "--jsessionid", "typo", "--validationkey", "typo"])
            .output()
            .unwrap();
        assert!(!out.status.success(), "{}", stderr(&out));
        assert!(
            stderr(&out).contains("nothing was saved"),
            "{}",
            stderr(&out)
        );
        assert_eq!(o2.saved_session().unwrap()["validationkey"], KEY);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn an_argument_that_isnt_utf8_is_a_mistake_not_a_crash() {
    use std::os::unix::ffi::OsStrExt;
    let o2 = O2::start().await;
    // `café` in Latin-1, as a Linux file name may be.
    let name = std::ffi::OsStr::from_bytes(b"/caf\xe9");
    let out = o2
        .cmd()
        .arg("--json")
        .arg("mkdir")
        .arg(name)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    let v = json_out(&out);
    assert_eq!(v["error"]["code"], "invalid");
    assert!(o2.server.received_requests().await.unwrap().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn rm_r_with_stderr_in_a_file_doesnt_wait_for_an_answer() {
    // stdin is a terminal, but the question would go to a file: refused
    // (exit 2) rather than waiting for an answer no one is asked for.
    let o2 = O2::start().await;
    account(&o2).await;
    o2.media(json!([{"id": "700", "name": "a.jpg", "folder": FOTOS, "size": 3}]))
        .await;
    assert_eq!(o2.at_terminal("rm -r /Fotos", "2>err.txt", ""), Some(2));
    let err = std::fs::read_to_string(o2.local().join("err.txt")).unwrap();
    assert!(err.contains("--yes"), "{err}");
}

#[tokio::test]
async fn a_redirect_doesnt_send_the_session_key_as_referer() {
    // SAPI URLs carry the validationkey: followed to another URL, the
    // request must not name the one it came from.
    let o2 = O2::start().await;
    Mock::given(method("GET"))
        .and(path("/sapi/profile/role"))
        .respond_with(
            ResponseTemplate::new(307).insert_header("location", "/elsewhere/role?action=get"),
        )
        .mount(&o2.server)
        .await;
    Mock::given(method("GET"))
        .and(path("/elsewhere/role"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {}})))
        .mount(&o2.server)
        .await;
    let _ = o2.cmd().args(["status", "--json"]).output().unwrap();
    let reqs = o2.server.received_requests().await.unwrap();
    let followed = reqs
        .iter()
        .find(|r| r.url.path() == "/elsewhere/role")
        .expect("the redirect was followed");
    let referer = followed
        .headers
        .get("referer")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(!referer.contains(KEY), "{referer}");
    assert!(!referer.contains("validationkey"), "{referer}");
}

#[tokio::test]
async fn a_listing_follows_a_server_with_smaller_pages() {
    // A server that gives 200 files a page whatever is asked (another
    // service's page size): all 450 are listed, each once, not the first
    // page alone.
    let o2 = O2::start().await;
    o2.folders(&[(ROOT, "/", 0), (FOTOS, "Fotos", ROOT)]).await;
    o2.changes().await;
    let page = |from: u64, n: u64| -> Vec<serde_json::Value> {
        (from..from + n)
            .map(|i| {
                json!({"id": (1000 + i).to_string(), "name": format!("f{i}.jpg"),
                            "folder": FOTOS, "size": 1})
            })
            .collect()
    };
    // Beyond the end (pages are asked for several at a time): none.
    Mock::given(method("POST"))
        .and(path("/sapi/media"))
        .and(query_param("action", "get"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {"media": []}})))
        .with_priority(10)
        .mount(&o2.server)
        .await;
    for (offset, items) in [
        ("0", page(0, 200)),
        ("200", page(200, 200)),
        // A file that moved between pages comes twice (399): once.
        ("400", page(399, 51)),
    ] {
        Mock::given(method("POST"))
            .and(path("/sapi/media"))
            .and(query_param("action", "get"))
            .and(query_param("offset", offset))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"data": {"media": items}})),
            )
            .mount(&o2.server)
            .await;
    }
    let out = o2
        .cmd()
        .env("O2CLOUD_CACHE", "0")
        .args(["ls", "/Fotos", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(json_out(&out)["summary"]["files"], 450);
    // A short page of a size that isn't round is the last: one request.
    let o2 = O2::start().await;
    o2.folders(&[(ROOT, "/", 0), (FOTOS, "Fotos", ROOT)]).await;
    o2.changes().await;
    o2.media(json!(page(0, 37))).await;
    let out = o2
        .cmd()
        .env("O2CLOUD_CACHE", "0")
        .args(["ls", "/Fotos", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(json_out(&out)["summary"]["files"], 37);
    let pages = o2
        .server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == "/sapi/media")
        .count();
    assert_eq!(pages, 1);
}

#[cfg(unix)]
#[tokio::test]
async fn download_resumes_its_own_file_and_never_another_one() {
    use std::os::unix::fs::MetadataExt;
    let identity = |p: &std::path::Path| {
        let m = std::fs::metadata(p).unwrap();
        format!("{}:{}", m.dev(), m.ino())
    };
    let o2 = O2::start().await;
    account(&o2).await;
    o2.media(
        json!([{"id": "10", "name": "a.txt", "folder": FOTOS, "size": 3, "date": 1u64,
                "url": format!("{}/dl/a.txt", o2.server.uri())}]),
    )
    .await;
    Mock::given(method("GET"))
        .and(path("/dl/a.txt"))
        .respond_with(
            ResponseTemplate::new(206)
                .insert_header("content-range", "bytes 1-2/3")
                .set_body_string("bc"),
        )
        .mount(&o2.server)
        .await;
    let local = o2.local();
    let file = local.join("a.txt");
    let marker = local.join(".a.txt.o2dl");
    let mark = |file: &str| json!({"ids": [10], "size": 3, "file": file}).to_string();

    // Another file put where the partial one was, the marker left behind:
    // a conflict, and it is left as it is.
    std::fs::write(&file, "a").unwrap();
    std::fs::write(&marker, mark(&identity(&file))).unwrap();
    let other = local.join("other");
    std::fs::write(&other, "mine!").unwrap();
    std::fs::rename(&other, &file).unwrap();
    let out = o2
        .cmd()
        .args(["download", "/Fotos/a.txt", "-o", "a.txt"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(5), "{}", stderr(&out));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "mine!");

    // Its own partial file: resumed where it stopped.
    std::fs::write(&file, "a").unwrap();
    std::fs::write(&marker, mark(&identity(&file))).unwrap();
    let out = o2
        .cmd()
        .args(["download", "/Fotos/a.txt", "-o", "a.txt"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "abc");
    assert!(!marker.exists());
}

#[tokio::test]
async fn rm_r_that_fails_halfway_says_what_went_to_the_trash() {
    // /Big/Sub and its file go; then trashing /Big's own file fails: not
    // "nothing deleted", but what was, and a partial failure (exit 6).
    let o2 = O2::start().await;
    o2.folders(&[(ROOT, "/", 0), (40, "Big", ROOT), (41, "Sub", 40)])
        .await;
    o2.changes().await;
    o2.media(json!([
        {"id": "500", "name": "in-sub.txt", "folder": 41, "size": 1},
        {"id": "501", "name": "in-big.txt", "folder": 40, "size": 1}
    ]))
    .await;
    Mock::given(method("POST"))
        .and(path("/sapi/media/file"))
        .and(query_param("action", "delete"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {}})))
        .up_to_n_times(1)
        .mount(&o2.server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sapi/media/file"))
        .and(query_param("action", "delete"))
        .respond_with(ResponseTemplate::new(502).set_body_string("Bad Gateway"))
        .mount(&o2.server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sapi/media/folder"))
        .and(query_param("action", "softdelete"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {}})))
        .mount(&o2.server)
        .await;
    let out = o2
        .cmd()
        .args(["rm", "-r", "-y", "/Big", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(6), "{}", stderr(&out));
    let v = json_out(&out);
    let item = &v["items"][0];
    assert_eq!(item["kind"], "folder");
    assert_eq!(item["action"], "failed");
    assert_eq!(item["trashed"], json!({"files": 1, "folders": 1}));
    assert_eq!(item["error"]["code"], "server_error");
    assert_eq!(v["summary"]["failed"], 1);
    assert_eq!(v["error"]["code"], "partial_failure");
}

#[tokio::test]
async fn a_conflict_is_counted_once() {
    // The zip's name is taken in the cloud by a file of another size (a
    // conflict, without a terminal): one conflict, not a failure too.
    let o2 = O2::start().await;
    account(&o2).await;
    o2.media(json!([{"id": "600", "name": "docs.zip", "folder": FOTOS, "size": 99}]))
        .await;
    let dir = o2.local().join("docs");
    std::fs::create_dir_all(&dir).unwrap();
    write(&dir, "a.txt", b"hey");
    let out = o2
        .cmd()
        .args(["upload-zip", "docs", "-f", "Fotos", "--json"])
        .output()
        .unwrap();
    let v = json_out(&out);
    assert_eq!(v["summary"]["conflict"], 1, "{v}");
    assert_eq!(v["summary"]["failed"], 0, "{v}");
}

#[tokio::test]
async fn a_tmp_name_refused_is_said_so() {
    // MED-1000 for a `.tmp` name: the server refuses the name, it isn't
    // a damaged file.
    let o2 = O2::start().await;
    account(&o2).await;
    o2.media(json!([])).await;
    Mock::given(method("POST"))
        .and(path("/sapi/upload"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "error": {"code": "MED-1000", "message": "Invalid media"}
        })))
        .mount(&o2.server)
        .await;
    write(&o2.local(), "notes.tmp", b"draft");
    let out = o2
        .cmd()
        .args(["upload", "notes.tmp", "-f", "Fotos", "--json"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let all = stderr(&out) + &String::from_utf8_lossy(&out.stdout);
    assert!(all.contains("ends in .tmp"), "{all}");
    assert!(!all.contains("damaged"), "{all}");
    // Known before sending (checked live): nothing was sent.
    let sent = o2
        .server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == "/sapi/upload")
        .count();
    assert_eq!(sent, 0);
    // In a folder: left out, said why; the rest goes up.
    let dir = o2.local().join("work");
    std::fs::create_dir_all(&dir).unwrap();
    write(&dir, "draft.TMP", b"x");
    write(&dir, "a.txt", b"y");
    Mock::given(method("POST"))
        .and(path("/sapi/upload"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "700"})))
        .with_priority(1)
        .mount(&o2.server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sapi/media/folder"))
        .and(query_param("action", "save"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": 77})))
        .mount(&o2.server)
        .await;
    let out = o2
        .cmd()
        .args(["upload-dir", "work", "-f", "Fotos", "--json"])
        .output()
        .unwrap();
    let v = json_out(&out);
    assert_eq!(v["summary"]["beyond_limits"], 1, "{v}");
    assert_eq!(v["summary"]["uploaded"], 1, "{v}");
}

/// Three files that each fill a zip with `--part-size 1500`, in `docs`.
fn three_volumes(o2: &O2) -> std::path::PathBuf {
    let dir = o2.local().join("docs");
    for (name, byte) in [("a.jpg", b'a'), ("b.jpg", b'b'), ("c.jpg", b'c')] {
        write(&dir, name, &[byte; 1000]);
    }
    dir
}

/// Uploads of a file named `name` are answered with `answer`.
async fn upload_answer(o2: &O2, name: &'static str, answer: ResponseTemplate) {
    Mock::given(method("POST"))
        .and(path("/sapi/upload"))
        .and(move |r: &wiremock::Request| {
            String::from_utf8_lossy(&r.body).contains(&format!("\"name\":\"{name}\""))
        })
        .respond_with(answer)
        .mount(&o2.server)
        .await;
}

fn taken(id: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({ "id": id }))
}

/// The names of the zips the binary keeps.
fn kept_zips(o2: &O2) -> Vec<String> {
    let store = o2.dir.path().join("cache").join("o2cli").join("zips");
    let mut names: Vec<String> = std::fs::read_dir(store)
        .into_iter()
        .flatten()
        .flatten()
        .flat_map(|slot| std::fs::read_dir(slot.path()).unwrap().flatten())
        .map(|f| f.file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".zip"))
        .collect();
    names.sort();
    names
}

const IN_VOLUMES: [&str; 7] = [
    "upload-zip",
    "docs",
    "--dest",
    "/Fotos",
    "--part-size",
    "1500",
    "--json",
];

#[tokio::test]
async fn upload_zip_of_a_large_directory_goes_up_in_volumes() {
    let o2 = O2::start().await;
    account(&o2).await;
    o2.media(json!([])).await;
    o2.changes().await;
    three_volumes(&o2);
    for (name, id) in [
        ("docs.001.zip", "701"),
        ("docs.002.zip", "702"),
        ("docs.003.zip", "703"),
    ] {
        upload_answer(&o2, name, taken(id)).await;
    }
    let out = o2.cmd().args(IN_VOLUMES).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    // One run for the program reading it: an item each, one summary.
    let v = json_out(&out);
    let items = v["items"].as_array().unwrap();
    let paths: Vec<_> = items.iter().map(|i| i["path"].as_str().unwrap()).collect();
    assert_eq!(
        paths,
        [
            "/Fotos/docs.001.zip",
            "/Fotos/docs.002.zip",
            "/Fotos/docs.003.zip"
        ]
    );
    assert!(items.iter().all(|i| i["action"] == "uploaded"));
    assert_eq!(v["summary"]["files"], 3);
    assert_eq!(v["summary"]["uploaded"], 3);
    assert_eq!(v["summary"]["not_done"], 0);
    assert_eq!(v["summary"]["zip"]["volumes"], 3);
    assert_eq!(v["summary"]["zip"]["kept"], false);
    let sizes: u64 = items.iter().map(|i| i["size"].as_u64().unwrap()).sum();
    assert_eq!(v["summary"]["bytes"], sizes);
    // Each is a whole zip, with its own file.
    let reqs = o2.server.received_requests().await.unwrap();
    let ups: Vec<_> = reqs
        .iter()
        .filter(|r| r.url.path() == "/sapi/upload")
        .collect();
    assert_eq!(ups.len(), 3);
    for (up, name) in ups.iter().zip(["a.jpg", "b.jpg", "c.jpg"]) {
        let start = up.body.windows(4).position(|w| w == b"PK\x03\x04").unwrap();
        let end = up
            .body
            .windows(4)
            .rposition(|w| w == b"PK\x05\x06")
            .unwrap()
            + 22;
        let zip = std::io::Cursor::new(up.body[start..end].to_vec());
        let mut zip = zip::ZipArchive::new(zip).unwrap();
        assert_eq!(zip.len(), 1);
        let mut content = Vec::new();
        std::io::Read::read_to_end(&mut zip.by_name(name).unwrap(), &mut content).unwrap();
        assert_eq!(content, vec![name.as_bytes()[0]; 1000]);
    }
    assert!(kept_zips(&o2).is_empty());
}

#[tokio::test]
async fn upload_zip_in_volumes_carries_on_where_it_failed() {
    let o2 = O2::start().await;
    account(&o2).await;
    o2.media(json!([])).await;
    o2.changes().await;
    let dir = three_volumes(&o2);
    upload_answer(&o2, "docs.001.zip", taken("701")).await;
    let refused = ResponseTemplate::new(400)
        .set_body_json(json!({"error": {"code": "COM-1001", "message": "bad request"}}));
    upload_answer(&o2, "docs.002.zip", refused).await;
    let out = o2.cmd().args(IN_VOLUMES).output().unwrap();
    assert!(!out.status.success());
    let v = json_out(&out);
    assert_eq!(v["summary"]["uploaded"], 1, "{v}");
    assert_eq!(v["summary"]["failed"], 1, "{v}");
    assert_eq!(v["summary"]["not_done"], 2, "{v}");
    assert_eq!(v["summary"]["zip"]["kept"], true, "{v}");
    // Only the one that failed is on the disk: not the one up, nor the
    // one it didn't get to.
    assert_eq!(kept_zips(&o2), ["docs.002.zip"]);

    // A file of the last zip changes meanwhile: the first is still good.
    write(&dir, "c.jpg", &[b'x'; 1001]);
    let listed = json!([{"id": "701", "name": "docs.001.zip", "folder": FOTOS, "size": 1100}]);
    let again = |media: serde_json::Value| {
        let o2 = &o2;
        async move {
            o2.server.reset().await;
            account(o2).await;
            o2.media(media).await;
            o2.changes().await;
            for (name, id) in [
                ("docs.001.zip", "801"),
                ("docs.002.zip", "802"),
                ("docs.003.zip", "803"),
            ] {
                upload_answer(o2, name, taken(id)).await;
            }
        }
    };
    let slot_copy = o2.dir.path().join("slot-copy");
    let store = o2.dir.path().join("cache").join("o2cli").join("zips");
    let slot = std::fs::read_dir(&store)
        .unwrap()
        .flatten()
        .next()
        .unwrap()
        .path();
    std::fs::create_dir(&slot_copy).unwrap();
    std::fs::copy(slot.join("volumes.json"), slot_copy.join("volumes.json")).unwrap();
    again(listed).await;
    let out = o2.cmd().args(IN_VOLUMES).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v = json_out(&out);
    let did: Vec<_> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| (i["action"].as_str().unwrap(), i["ids"][0].as_u64().unwrap()))
        .collect();
    assert_eq!(
        did,
        [("skipped", 701), ("uploaded", 802), ("uploaded", 803)]
    );
    assert_eq!(v["items"][0]["path"], "/Fotos/docs.001.zip");
    assert_eq!(v["items"][0]["reason"], "same");
    assert!(kept_zips(&o2).is_empty() && !slot.exists());

    // Written down as up, but no longer in the cloud: it goes up again.
    std::fs::create_dir_all(&slot).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&slot, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    std::fs::copy(slot_copy.join("volumes.json"), slot.join("volumes.json")).unwrap();
    for e in std::fs::read_dir(o2.dir.path().join("cache").join("o2cli"))
        .unwrap()
        .flatten()
        .filter(|e| e.path().is_file())
    {
        std::fs::remove_file(e.path()).unwrap();
    }
    again(json!([])).await;
    let out = o2.cmd().args(IN_VOLUMES).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(json_out(&out)["summary"]["uploaded"], 3);
}

#[tokio::test]
async fn upload_zip_single_makes_one_zip() {
    let o2 = O2::start().await;
    account(&o2).await;
    o2.media(json!([])).await;
    o2.changes().await;
    three_volumes(&o2);
    // Over the size, in parts as any file.
    for (name, id) in [
        ("docs.zip.001", "701"),
        ("docs.zip.002", "702"),
        ("docs.zip.003", "703"),
    ] {
        upload_answer(&o2, name, taken(id)).await;
    }
    let out = o2.cmd().args(IN_VOLUMES).arg("--single").output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v = json_out(&out);
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    assert_eq!(v["items"][0]["name"], "docs.zip");
    assert_eq!(v["summary"]["zip"]["volumes"], serde_json::Value::Null);
}

#[tokio::test]
async fn too_many_folders_says_the_limit_is_the_accounts() {
    let o2 = O2::start().await;
    let names: Vec<String> = (0..10_000).map(|i| format!("d{i}")).collect();
    let mut folders = vec![(ROOT, "/", 0)];
    folders.extend(
        names
            .iter()
            .enumerate()
            .map(|(i, n)| (10_000 + i as u64, n.as_str(), ROOT)),
    );
    o2.folders(&folders).await;
    o2.media(json!([])).await;
    o2.changes().await;
    write(&o2.local(), "docs/a.txt", b"hey");
    let out = o2.cmd().args(["upload-dir", "docs"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains("whole account") && err.contains("upload-zip") && err.contains("FOL-1035"),
        "{err}"
    );
}
