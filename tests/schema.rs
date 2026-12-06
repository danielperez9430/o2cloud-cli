//! Schema 2 (`docs/SCHEMA.md`): the one object of `--format json`, the
//! events of `--format jsonl`, and how a run that fails, is cancelled or
//! is given a wrong command line ends in them.
#![cfg(debug_assertions)]

mod common;

use common::*;
use serde_json::{json, Value};
use wiremock::matchers::{body_string_contains, method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

const ROOT: u64 = 1;
const FOTOS: u64 = 2;

async fn account(o2: &O2) {
    o2.folders(&[(ROOT, "/", 0), (FOTOS, "Fotos", ROOT)]).await;
}

/// The lines of `--format jsonl`, each parsed.
fn events(out: &std::process::Output) -> Vec<Value> {
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("not JSON ({e}): {l}")))
        .collect()
}

/// Two files to upload: `a.txt` is taken, `b.txt` refused with a SAPI
/// error.
async fn one_of_two_refused(o2: &O2) {
    account(o2).await;
    o2.media(json!([])).await;
    o2.changes().await;
    Mock::given(method("POST"))
        .and(path("/sapi/upload"))
        .and(body_string_contains("a.txt"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "555"})))
        .mount(&o2.server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sapi/upload"))
        .and(body_string_contains("b.txt"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "error": {"code": "COM-1001", "message": "bad request"}
        })))
        .mount(&o2.server)
        .await;
    write(&o2.local(), "a.txt", b"aaa");
    write(&o2.local(), "b.txt", b"bb");
}

#[tokio::test]
async fn a_run_that_fails_halfway_gives_its_items_and_the_error() {
    let o2 = O2::start().await;
    one_of_two_refused(&o2).await;
    let out = o2
        .cmd()
        .args(["upload", "a.txt", "b.txt", "/Fotos", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(6), "{}", stderr(&out));
    let v = json_out(&out);
    let keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
    assert_eq!(
        keys,
        ["schema", "command", "run", "items", "summary", "error"]
    );
    let items = v["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(
        (items[0]["name"].as_str(), items[0]["action"].as_str()),
        (Some("a.txt"), Some("uploaded"))
    );
    assert_eq!(items[0]["ids"], json!([555]));
    // The failed file's error: an object, with what the server said.
    let failed = &items[1];
    assert_eq!(failed["action"], "failed");
    assert_eq!(failed["error"]["status"], 400);
    assert_eq!(failed["error"]["sapi_code"], "COM-1001");
    assert!(failed["error"].get("exit_code").is_none());
    assert_eq!(
        (
            v["summary"]["uploaded"].as_u64(),
            v["summary"]["failed"].as_u64()
        ),
        (Some(1), Some(1))
    );
    assert_eq!(v["error"]["code"], "partial_failure");
    assert_eq!(v["error"]["exit_code"], 6);
    assert_eq!(v["error"]["run"], v["run"]);

    // The same as events: start, an item each, the end with the error.
    let o2 = O2::start().await;
    one_of_two_refused(&o2).await;
    let out = o2
        .cmd()
        .args(["upload", "a.txt", "b.txt", "/Fotos", "--format", "jsonl"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(6), "{}", stderr(&out));
    let ev = events(&out);
    let kinds: Vec<_> = ev
        .iter()
        .map(|e| e["event"].as_str().unwrap())
        .filter(|e| *e != "progress")
        .collect();
    assert_eq!(kinds, ["start", "item", "item", "end"]);
    assert_eq!(
        (ev[0]["schema"].as_u64(), ev[0]["files"].as_u64()),
        (Some(2), Some(2))
    );
    let end = ev.last().unwrap();
    assert_eq!(end["summary"]["failed"], 1);
    assert_eq!(end["error"]["code"], "partial_failure");
}

#[tokio::test]
async fn a_single_file_that_fails_has_an_item_too() {
    let o2 = O2::start().await;
    one_of_two_refused(&o2).await;
    let out = o2
        .cmd()
        .args(["upload", "b.txt", "-f", "Fotos", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let v = json_out(&out);
    assert_eq!(v["items"][0]["action"], "failed");
    assert_eq!(v["items"][0]["error"]["sapi_code"], "COM-1001");
    assert_eq!(v["error"]["sapi_code"], "COM-1001");
    assert_eq!(v["error"]["status"], 400);
}

#[test]
fn a_mistake_in_the_command_line_is_json_too() {
    for (format, last) in [("json", false), ("jsonl", true)] {
        let out = bare_cmd()
            .args(["ls", "--no-such-option", "--format", format])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        let text = String::from_utf8_lossy(&out.stdout);
        let v: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
        if last {
            assert_eq!(v["event"], "end");
        }
        assert_eq!(v["error"]["code"], "invalid");
        assert_eq!(v["error"]["exit_code"], 2);
        assert!(v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--no-such-option"));
        // Said for people too.
        assert!(stderr(&out).contains("--no-such-option"));
    }
    // Without a format asked for, as clap says it, on stderr only.
    let out = bare_cmd()
        .args(["ls", "--no-such-option"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    // Help is help, not an error.
    let out = bare_cmd()
        .args(["ls", "--help", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out.stdout).contains("Usage"));
}

#[test]
fn capabilities_says_the_schema_and_the_commands() {
    let out = bare_cmd()
        .args(["capabilities", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v = json_out(&out);
    assert_eq!(v["command"], "capabilities");
    let caps = &v["summary"];
    assert_eq!(caps["schema"], 2);
    assert_eq!(caps["version"], env!("CARGO_PKG_VERSION"));
    let commands: Vec<&str> = caps["commands"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    for c in ["ls", "upload-dir", "trash empty", "capabilities"] {
        assert!(commands.contains(&c), "{c} in {commands:?}");
    }
    assert!(!commands.contains(&"fix-jpeg"));
    assert_eq!(caps["formats"], json!(["human", "json", "jsonl"]));
}

#[test]
fn what_2_0_dropped_is_refused() {
    for args in [
        &["ls", "-s", "uploaded"][..],
        &["fix-jpeg", "."],
        &["login", "--phone", "600000000"],
        &["upload", "a.txt", "--skip-existing"],
        &["download-dir", "/", "--skip-existing"],
    ] {
        let out = bare_cmd().args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
}

#[tokio::test]
async fn rm_says_each_target() {
    let o2 = O2::start().await;
    account(&o2).await;
    o2.media(json!([{"id": "10", "name": "a.jpg", "folder": FOTOS, "size": 3, "date": 1u64}]))
        .await;
    o2.changes().await;
    Mock::given(method("POST"))
        .and(path("/sapi/media/file"))
        .and(query_param("action", "delete"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"data": {}})))
        .mount(&o2.server)
        .await;
    let out = o2
        .cmd()
        .args(["rm", "/Fotos/a.jpg", "/Fotos/missing.jpg", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(6), "{}", stderr(&out));
    let v = json_out(&out);
    let items = v["items"].as_array().unwrap();
    assert_eq!(items[0]["action"], "deleted");
    assert_eq!(items[0]["ids"], json!([10]));
    assert_eq!(items[0]["path"], "/Fotos/a.jpg");
    assert_eq!(items[1]["action"], "failed");
    assert_eq!(items[1]["target"], "/Fotos/missing.jpg");
    assert_eq!(items[1]["error"]["code"], "not_found");
    assert_eq!(
        (
            v["summary"]["deleted"].as_u64(),
            v["summary"]["failed"].as_u64()
        ),
        (Some(1), Some(1))
    );
}

#[tokio::test]
async fn download_says_where_it_is_here_and_there() {
    let o2 = O2::start().await;
    account(&o2).await;
    o2.media(
        json!([{"id": "10", "name": "a.txt", "folder": FOTOS, "size": 3, "date": 1u64,
                     "url": format!("{}/dl/a.txt", o2.server.uri())}]),
    )
    .await;
    o2.changes().await;
    Mock::given(method("GET"))
        .and(path("/dl/a.txt"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"hey".to_vec()))
        .mount(&o2.server)
        .await;
    let out = o2
        .cmd()
        .args(["download", "/Fotos/a.txt", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v = json_out(&out);
    let item = &v["items"][0];
    assert_eq!(item["action"], "downloaded");
    assert_eq!(item["ids"], json!([10]));
    assert_eq!(item["path"], "/Fotos/a.txt");
    let local = item["local"].as_str().unwrap();
    assert!(std::path::Path::new(local).is_absolute(), "{local}");
    assert_eq!(std::fs::read(local).unwrap(), b"hey");
    assert_eq!(v["summary"]["bytes"], 3);
}

/// Ctrl-C or SIGTERM: the output ends, `cancelled`, exit 130.
#[cfg(unix)]
#[tokio::test]
async fn a_cancelled_run_ends_its_output() {
    let o2 = O2::start().await;
    account(&o2).await;
    o2.media(json!([])).await;
    o2.changes().await;
    // An upload never answered in time.
    Mock::given(method("POST"))
        .and(path("/sapi/upload"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"id": "1"}))
                .set_delay(std::time::Duration::from_secs(60)),
        )
        .mount(&o2.server)
        .await;
    write(&o2.local(), "a.txt", b"aaa");
    for (format, signal) in [("json", libc_sig::TERM), ("jsonl", libc_sig::INT)] {
        let child = o2.spawn(&["upload", "a.txt", "-f", "Fotos", "--format", format]);
        // Until the upload is sent.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !o2
            .requests()
            .await
            .iter()
            .any(|r| r.contains("/sapi/upload"))
        {
            assert!(
                std::time::Instant::now() < deadline,
                "the upload never started"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let status = std::process::Command::new("kill")
            .args([&format!("-{signal}"), &child.id().to_string()])
            .status()
            .unwrap();
        assert!(status.success());
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(130), "{}", stderr(&out));
        let text = String::from_utf8_lossy(&out.stdout);
        let last: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
        if format == "jsonl" {
            assert_eq!(last["event"], "end");
        } else {
            assert_eq!(last["schema"], 2);
        }
        assert_eq!(last["error"]["code"], "cancelled");
        assert_eq!(last["error"]["exit_code"], 130);
        o2.server.reset().await;
        account(&o2).await;
        o2.media(json!([])).await;
        o2.changes().await;
        Mock::given(method("POST"))
            .and(path("/sapi/upload"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"id": "1"}))
                    .set_delay(std::time::Duration::from_secs(60)),
            )
            .mount(&o2.server)
            .await;
    }
}

#[cfg(unix)]
mod libc_sig {
    pub const TERM: &str = "TERM";
    pub const INT: &str = "INT";
}

/// `pics/` here, `/Fotos/pics` there with `b.txt` already in it.
async fn a_folder_half_there(o2: &O2) {
    o2.folders(&[(ROOT, "/", 0), (FOTOS, "Fotos", ROOT), (3, "pics", FOTOS)])
        .await;
    o2.media(json!([{"id": "20", "name": "b.txt", "folder": 3, "size": 2, "date": 1u64}]))
        .await;
    o2.changes().await;
    Mock::given(method("POST"))
        .and(path("/sapi/upload"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "555"})))
        .mount(&o2.server)
        .await;
    let dir = o2.local().join("pics");
    std::fs::create_dir_all(&dir).unwrap();
    write(&dir, "a.txt", b"aaa");
    write(&dir, "b.txt", b"bb");
}

#[tokio::test]
async fn upload_dir_items_say_where_and_why() {
    for dry_run in [false, true] {
        let o2 = O2::start().await;
        a_folder_half_there(&o2).await;
        // An empty image isn't sent: skipped, with its reason.
        write(&o2.local().join("pics"), "c.jpg", b"");
        let mut args = vec!["upload-dir", "pics", "-f", "/Fotos", "--json"];
        if dry_run {
            args.push("--dry-run");
        }
        let out = o2.cmd().args(&args).output().unwrap();
        assert!(out.status.success(), "{}", stderr(&out));
        let v = json_out(&out);
        assert_eq!(v["command"], "upload-dir");
        assert_eq!(v["dry_run"], dry_run);
        let mut items: Vec<&Value> = v["items"].as_array().unwrap().iter().collect();
        items.sort_by_key(|i| i["rel"].as_str().unwrap().to_string());
        let a = items[0];
        assert_eq!(a["rel"], "a.txt");
        // A dry run says what it would do, in the same words.
        assert_eq!(a["action"], "uploaded");
        assert_eq!(a["path"], "/Fotos/pics/a.txt");
        assert!(a["local"].as_str().unwrap().ends_with("a.txt"));
        assert!(std::path::Path::new(a["local"].as_str().unwrap()).is_absolute());
        let b = items[1];
        assert_eq!(
            (b["action"].as_str(), b["reason"].as_str()),
            (Some("skipped"), Some("same"))
        );
        // A dry run doesn't look up what it leaves alone.
        let ids = if dry_run { json!([]) } else { json!([20]) };
        assert_eq!(b["ids"], ids, "dry run {dry_run}: {b}");
        let c = items[2];
        assert_eq!(
            (
                c["rel"].as_str(),
                c["action"].as_str(),
                c["reason"].as_str()
            ),
            (Some("c.jpg"), Some("skipped"), Some("empty")),
            "dry run {dry_run}: {c}"
        );
        for i in &items {
            assert!(
                i.get("id").is_none() && i.get("parts").is_none() && i.get("skipped").is_none()
            );
        }
        let s = &v["summary"];
        assert_eq!(
            (
                s["files"].as_u64(),
                s["uploaded"].as_u64(),
                s["skipped"].as_u64()
            ),
            (Some(3), Some(1), Some(2)),
            "dry run {dry_run}: {s}"
        );
    }
}

#[tokio::test]
async fn mkdir_says_each_folder_of_the_path() {
    let o2 = O2::start().await;
    account(&o2).await;
    Mock::given(method("POST"))
        .and(path("/sapi/media/folder"))
        .and(query_param("action", "save"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": 7})))
        .mount(&o2.server)
        .await;
    let out = o2
        .cmd()
        .args(["mkdir", "-p", "/Fotos/Nueva", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v = json_out(&out);
    let said: Vec<_> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["action"].as_str().unwrap(),
                i["path"].as_str().unwrap(),
                i["ids"].clone(),
            )
        })
        .collect();
    assert_eq!(
        said,
        [
            ("exists", "/Fotos", json!([FOTOS])),
            ("created", "/Fotos/Nueva", json!([7]))
        ]
    );
    assert_eq!(v["summary"]["created"], 1);
}

#[tokio::test]
async fn upload_dir_events_stream_from_start_to_end() {
    let o2 = O2::start().await;
    a_folder_half_there(&o2).await;
    let out = o2
        .cmd()
        .args(["upload-dir", "pics", "-f", "/Fotos", "--json-lines"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let ev = events(&out);
    assert_eq!(ev[0]["event"], "start");
    assert_eq!(
        (ev[0]["files"].as_u64(), ev[0]["bytes"].as_u64()),
        (Some(2), Some(5))
    );
    assert_eq!(ev.iter().filter(|e| e["event"] == "item").count(), 2);
    let end = ev.last().unwrap();
    assert_eq!(end["event"], "end");
    assert!(end.get("error").is_none());
    assert_eq!(end["summary"]["uploaded"], 1);
    // Nothing of schema 1.
    for e in &ev {
        assert!(!["file", "summary", "error"].contains(&e["event"].as_str().unwrap()));
    }
}

#[tokio::test]
async fn download_dir_items_say_where_and_why() {
    let o2 = O2::start().await;
    account(&o2).await;
    o2.media(json!([
        {"id": "10", "name": "a.txt", "folder": FOTOS, "size": 3, "date": 1u64,
         "url": format!("{}/dl/a.txt", o2.server.uri())},
        {"id": "11", "name": "b.txt", "folder": FOTOS, "size": 2, "date": 1u64,
         "url": format!("{}/dl/b.txt", o2.server.uri())}
    ]))
    .await;
    o2.changes().await;
    Mock::given(method("GET"))
        .and(path("/dl/a.txt"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(b"hey".to_vec()))
        .mount(&o2.server)
        .await;
    // b.txt is here already.
    let into = o2.local().join("out");
    write(&into.join("Fotos"), "b.txt", b"bb");
    let out = o2
        .cmd()
        .args(["download-dir", "/Fotos", "-o", "out", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v = json_out(&out);
    let mut items: Vec<&Value> = v["items"].as_array().unwrap().iter().collect();
    items.sort_by_key(|i| i["name"].as_str().unwrap().to_string());
    assert_eq!(items[0]["action"], "downloaded");
    assert_eq!(items[0]["path"], "/Fotos/a.txt");
    assert_eq!(items[0]["rel"], "Fotos/a.txt");
    assert_eq!(items[0]["ids"], json!([10]));
    assert_eq!(
        (items[1]["action"].as_str(), items[1]["reason"].as_str()),
        (Some("skipped"), Some("same"))
    );
    assert_eq!(
        (
            v["summary"]["downloaded"].as_u64(),
            v["summary"]["skipped"].as_u64()
        ),
        (Some(1), Some(1))
    );
}

#[tokio::test]
async fn rm_that_fails_at_a_terminal_says_so() {
    // Human text: no summary arithmetic on items it doesn't count.
    let o2 = O2::start().await;
    account(&o2).await;
    o2.media(json!([])).await;
    o2.changes().await;
    let out = o2
        .cmd()
        .args(["rm", "/Fotos/missing.jpg"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    assert!(!stderr(&out).contains("panicked"), "{}", stderr(&out));
    assert!(out.stdout.is_empty());
}

#[tokio::test]
async fn start_comes_first_with_its_totals_even_after_a_retry() {
    let o2 = O2::start().await;
    a_folder_half_there(&o2).await;
    // The folder list's first answer is lost: retried before the run
    // knows its totals.
    let proxy = dropping(&o2, "action=get", 1);
    let out = o2
        .cmd()
        .env("O2CLOUD_TEST_SERVER", proxy)
        .args([
            "upload-dir",
            "pics",
            "-f",
            "/Fotos",
            "--dry-run",
            "--format",
            "jsonl",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let ev = events(&out);
    let names: Vec<&str> = ev.iter().map(|e| e["event"].as_str().unwrap()).collect();
    assert_eq!(names[0], "start", "{names:?}");
    assert!(names.contains(&"retry"), "{names:?}");
    assert_eq!(ev[0]["files"], 2);
    assert_eq!(ev[0]["dry_run"], true);
    assert_eq!(names.last(), Some(&"end"));
}

#[test]
fn a_dry_run_that_fails_early_says_it_was_one() {
    let out = bare_cmd()
        .args(["upload-dir", "/no/such/dir", "--dry-run", "--json"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let v = json_out(&out);
    assert_eq!(v["dry_run"], true, "{v}");
    assert!(v["error"].is_object());
}

#[tokio::test]
async fn progress_names_a_file_as_its_item_does() {
    let o2 = O2::start().await;
    o2.folders(&[(ROOT, "/", 0), (FOTOS, "Fotos", ROOT), (3, "pics", FOTOS)])
        .await;
    o2.media(json!([])).await;
    o2.changes().await;
    Mock::given(method("POST"))
        .and(path("/sapi/upload"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "555"})))
        .mount(&o2.server)
        .await;
    let dir = o2.local().join("pics");
    std::fs::create_dir_all(&dir).unwrap();
    write(&dir, "big.bin", &vec![7u8; 400_000]);
    for (args, key) in [
        (vec!["upload-dir", "pics", "-f", "/Fotos"], "rel"),
        (vec!["upload", "pics/big.bin", "-f", "Fotos"], "local"),
    ] {
        let out = o2
            .cmd()
            .args(&args)
            .args(["--bwlimit", "500K", "--format", "jsonl"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", stderr(&out));
        let ev = events(&out);
        let item = ev.iter().find(|e| e["event"] == "item").unwrap();
        let progress: Vec<&Value> = ev.iter().filter(|e| e["event"] == "progress").collect();
        assert!(!progress.is_empty(), "{args:?}");
        for p in progress {
            assert_eq!(p[key], item[key], "{args:?}: {p}");
            assert!(p.get(if key == "rel" { "local" } else { "rel" }).is_none());
        }
    }
}

#[tokio::test]
async fn what_delete_would_trash_has_its_cloud_path() {
    let o2 = O2::start().await;
    o2.folders(&[(ROOT, "/", 0), (FOTOS, "Fotos", ROOT), (3, "pics", FOTOS)])
        .await;
    o2.media(json!([
        {"id": "20", "name": "b.txt", "folder": 3, "size": 2, "date": 1u64},
        {"id": "21", "name": "old.txt", "folder": 3, "size": 5, "date": 1u64}
    ]))
    .await;
    o2.changes().await;
    let dir = o2.local().join("pics");
    std::fs::create_dir_all(&dir).unwrap();
    write(&dir, "b.txt", b"bb");
    let out = o2
        .cmd()
        .args([
            "upload-dir",
            "pics",
            "-f",
            "/Fotos",
            "--update",
            "--delete",
            "--dry-run",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v = json_out(&out);
    let gone = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["action"] == "deleted")
        .unwrap_or_else(|| panic!("{v}"));
    assert_eq!(gone["path"], "/Fotos/pics/old.txt");
    assert_eq!(gone["name"], "old.txt");
    assert_eq!(gone["ids"], json!([21]));
    assert_eq!(v["summary"]["deleted"], 1);
}

#[tokio::test]
async fn renaming_a_file_to_its_name_sends_nothing() {
    let o2 = O2::start().await;
    account(&o2).await;
    o2.media(json!([{"id": "10", "name": "a.jpg", "folder": FOTOS, "size": 3, "date": 1u64}]))
        .await;
    o2.changes().await;
    Mock::given(method("POST"))
        .and(query_param("action", "save-metadata"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(0)
        .mount(&o2.server)
        .await;
    let out = o2
        .cmd()
        .args(["rename", "/Fotos/a.jpg", "a.jpg", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let item = &json_out(&out)["items"][0];
    assert_eq!(
        (item["action"].as_str(), item["reason"].as_str()),
        (Some("skipped"), Some("same"))
    );
    assert_eq!(item["path"], "/Fotos/a.jpg");
}

#[cfg(unix)]
#[tokio::test]
async fn a_cancel_exits_even_when_stdout_is_not_read() {
    let o2 = O2::start().await;
    account(&o2).await;
    let media: Vec<Value> = (0..20_000)
        .map(|i| json!({"id": format!("{}", 1000 + i), "name": format!("f{i}.jpg"), "folder": FOTOS, "size": 1, "date": 1u64}))
        .collect();
    o2.media(Value::Array(media)).await;
    o2.changes().await;
    // A program that stops reading: stdout fills, and the run blocks on it.
    let mut child = o2.spawn(&["ls", "-a", "--format", "jsonl"]);
    tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
    assert!(
        child.try_wait().unwrap().is_none(),
        "it ended before the pipe filled"
    );
    let status = std::process::Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(status.success());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let code = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status.code();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "SIGTERM didn't end it"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    };
    assert_eq!(code, Some(130));
}

#[tokio::test]
async fn a_file_beyond_the_limits_is_one_of_the_files() {
    let o2 = O2::start().await;
    a_folder_half_there(&o2).await;
    // Nothing but an emoji before its extension: O2 Cloud would leave it
    // with no name.
    write(&o2.local().join("pics"), "😀.txt", b"x");
    let out = o2
        .cmd()
        .args(["upload-dir", "pics", "-f", "/Fotos", "--dry-run", "--json"])
        .output()
        .unwrap();
    let v = json_out(&out);
    let s = &v["summary"];
    assert_eq!(
        (
            s["files"].as_u64(),
            s["failed"].as_u64(),
            s["beyond_limits"].as_u64()
        ),
        (Some(3), Some(1), Some(1)),
        "{v}"
    );
    let bad = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["action"] == "failed")
        .unwrap();
    assert_eq!(bad["rel"], "😀.txt");
    assert_eq!(bad["error"]["code"], "invalid");
    assert_eq!(v["items"].as_array().unwrap().len(), 3);
}
