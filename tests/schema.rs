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
    // In the order they end (several go at once): found by name.
    let named = |n: &str| items.iter().find(|i| i["name"] == n).unwrap();
    assert_eq!(named("a.txt")["action"], "uploaded");
    assert_eq!(named("a.txt")["ids"], json!([555]));
    // The failed file's error: an object, with what the server said.
    let failed = named("b.txt");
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
    // Into a folder that is there: in it, under its name.
    std::fs::create_dir_all(o2.local().join("into")).unwrap();
    let out = o2
        .cmd()
        .args(["download", "/Fotos/a.txt", "-o", "into", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(
        std::fs::read(o2.local().join("into/a.txt")).unwrap(),
        b"hey"
    );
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
    // A small account: listed whole (one page), not folder by folder.
    let by_folder = o2
        .requests()
        .await
        .into_iter()
        .filter(|r| r.contains("folderid="))
        .count();
    assert_eq!(by_folder, 0);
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

#[tokio::test]
async fn upload_sends_several_at_once() {
    let o2 = O2::start().await;
    account(&o2).await;
    o2.media(json!([])).await;
    o2.changes().await;
    Mock::given(method("POST"))
        .and(path("/sapi/upload"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"id": "555"}))
                .set_delay(std::time::Duration::from_millis(800)),
        )
        .mount(&o2.server)
        .await;
    for name in ["a.txt", "b.txt", "c.txt"] {
        write(&o2.local(), name, b"abc");
    }
    let run = |jobs: &str| {
        let t = std::time::Instant::now();
        let out = o2
            .cmd()
            .args([
                "upload", "a.txt", "b.txt", "c.txt", "/Fotos", "-j", jobs, "--json",
            ])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", stderr(&out));
        let v = json_out(&out);
        let mut names: Vec<String> = v["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| {
                assert_eq!(i["action"], "uploaded", "{i}");
                i["name"].as_str().unwrap().to_string()
            })
            .collect();
        names.sort();
        assert_eq!(names, ["a.txt", "b.txt", "c.txt"]);
        assert_eq!(v["summary"]["uploaded"], 3);
        t.elapsed()
    };
    // Three at once: about one upload's time, not three.
    let together = run("3");
    assert!(
        together < std::time::Duration::from_millis(2000),
        "{together:?}"
    );
    // The first run's uploads are known as just sent, and would be
    // skipped: forgotten, as for files new to the folder.
    let _ = std::fs::remove_file(o2.cache_file("recent-uploads.json"));
    let one_by_one = run("1");
    assert!(
        one_by_one >= std::time::Duration::from_millis(2400),
        "{one_by_one:?}"
    );
}

#[tokio::test]
async fn upload_dir_creates_a_level_of_folders_at_once() {
    let o2 = O2::start().await;
    account(&o2).await;
    o2.media(json!([])).await;
    o2.changes().await;
    // Each folder its own ID, each creation half a second.
    // Each inside the one before it: x inside a, the rest inside top.
    for (name, id, parent) in [
        ("top", 100, FOTOS),
        ("a", 101, 100),
        ("b", 102, 100),
        ("c", 103, 100),
        ("x", 104, 101),
    ] {
        Mock::given(method("POST"))
            .and(path("/sapi/media/folder"))
            .and(query_param("action", "save"))
            .and(body_string_contains(format!("\"name\":\"{name}\"")))
            .and(body_string_contains(format!("\"parentid\":{parent}")))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"id": id}))
                    .set_delay(std::time::Duration::from_millis(500)),
            )
            .expect(1)
            .mount(&o2.server)
            .await;
    }
    Mock::given(method("POST"))
        .and(path("/sapi/upload"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "555"})))
        .mount(&o2.server)
        .await;
    let top = o2.local().join("top");
    for d in ["a/x", "b", "c"] {
        std::fs::create_dir_all(top.join(d)).unwrap();
    }
    write(&top.join("a/x"), "deep.txt", b"abc");
    write(&top.join("c"), "c.txt", b"c");
    let t = std::time::Instant::now();
    let out = o2
        .cmd()
        .args(["upload-dir", "top", "-f", "/Fotos", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    // Three levels: top, then a, b and c together, then x.
    let took = t.elapsed();
    assert!(took < std::time::Duration::from_millis(2300), "{took:?}");
    let v = json_out(&out);
    let folder_of = |rel: &str| {
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["rel"] == rel)
            .unwrap_or_else(|| panic!("{v}"))["folderid"]
            .clone()
    };
    assert_eq!(folder_of("a/x/deep.txt"), 104);
    assert_eq!(folder_of("c/c.txt"), 103);
    assert_eq!(v["summary"]["new_folders"], 5);
}

#[tokio::test]
async fn delete_lists_only_the_mirrored_folders_of_a_big_account() {
    let o2 = O2::start().await;
    o2.folders(&[
        (ROOT, "/", 0),
        (FOTOS, "Fotos", ROOT),
        (3, "pics", FOTOS),
        (5, "sub", 3),
        (4, "other", ROOT),
    ])
    .await;
    // Each of the mirrored folders listed by itself (two requests, where
    // the account takes three pages): only that listing has old.txt.
    for (folder, media) in [
        (
            3,
            json!([
                {"id": "20", "name": "b.txt", "folder": 3, "size": 2, "date": 1u64},
                {"id": "21", "name": "old.txt", "folder": 3, "size": 5, "date": 1u64}
            ]),
        ),
        (
            5,
            json!([{"id": "22", "name": "c.txt", "folder": 5, "size": 1, "date": 1u64}]),
        ),
    ] {
        Mock::given(method("POST"))
            .and(path("/sapi/media"))
            .and(query_param("action", "get"))
            .and(query_param("folderid", folder.to_string()))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"data": {"media": media}})),
            )
            .expect(1)
            .mount(&o2.server)
            .await;
    }
    let mut all: Vec<Value> = (0..2500)
        .map(|i| json!({"id": (1000 + i).to_string(), "name": format!("f{i}.txt"), "folder": 4, "size": 1, "date": 1u64}))
        .collect();
    all.push(json!({"id": "20", "name": "b.txt", "folder": 3, "size": 2, "date": 1u64}));
    all.push(json!({"id": "22", "name": "c.txt", "folder": 5, "size": 1, "date": 1u64}));
    o2.media(Value::Array(all)).await;
    o2.changes().await;
    let dir = o2.local().join("pics");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    write(&dir, "b.txt", b"bb");
    write(&dir.join("sub"), "c.txt", b"c");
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
    let gone: Vec<&Value> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["action"] == "deleted")
        .map(|i| &i["path"])
        .collect();
    assert_eq!(gone, [&json!("/Fotos/pics/old.txt")], "{v}");
}

/// A real `upload-dir --delete` of `pics` on an account of 2,500 files,
/// where `changed` changed a moment before the plan, and with `lagging`
/// a file of `gone` not yet in that folder's own listing; its output.
async fn mirror_with_a_change(changed: u64, lagging: bool) -> Value {
    let o2 = O2::start().await;
    o2.folders(&[
        (ROOT, "/", 0),
        (FOTOS, "Fotos", ROOT),
        (3, "pics", FOTOS),
        (6, "gone", 3),
        (4, "other", ROOT),
    ])
    .await;
    for (folder, media) in [
        (
            3,
            json!([
                {"id": "20", "name": "b.txt", "folder": 3, "size": 2, "date": 1u64},
                {"id": "21", "name": "old.txt", "folder": 3, "size": 5, "date": 1u64}
            ]),
        ),
        (
            6,
            json!([{"id": "23", "name": "g.txt", "folder": 6, "size": 1, "date": 1u64}]),
        ),
    ] {
        Mock::given(method("POST"))
            .and(path("/sapi/media"))
            .and(query_param("action", "get"))
            .and(query_param("folderid", folder.to_string()))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"data": {"media": media}})),
            )
            .mount(&o2.server)
            .await;
    }
    let mut all: Vec<Value> = (0..2500)
        .map(|i| json!({"id": (1000 + i).to_string(), "name": format!("f{i}.txt"), "folder": 4, "size": 1, "date": 1u64}))
        .collect();
    all.push(json!({"id": "20", "name": "b.txt", "folder": 3, "size": 2, "date": 1u64}));
    all.push(json!({"id": "21", "name": "old.txt", "folder": 3, "size": 5, "date": 1u64}));
    all.push(json!({"id": "23", "name": "g.txt", "folder": 6, "size": 1, "date": 1u64}));
    if lagging {
        all.push(json!({"id": "24", "name": "new.txt", "folder": 6, "size": 1, "date": 1u64}));
    }
    o2.media(Value::Array(all)).await;
    // A file of another folder changed a moment before the plan: it isn't
    // in the mirrored folders' listing, but the cache knows where it is,
    // so it's no reason to keep `gone`.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    Mock::given(method("GET"))
        .and(path("/sapi/profile/changes"))
        .respond_with(move |req: &wiremock::Request| {
            let from: u64 = req
                .url
                .query_pairs()
                .find(|(k, _)| k == "from")
                .and_then(|(_, v)| v.parse().ok())
                .unwrap_or(0);
            let data = if from > 0 && from < now - 1000 {
                json!({"picture": {"U": [changed]}})
            } else {
                json!({})
            };
            ResponseTemplate::new(200)
                .set_body_json(json!({"requesttime": now, "responsetime": now, "data": data}))
        })
        .mount(&o2.server)
        .await;
    for (p, action) in [
        ("/sapi/media/file", "delete"),
        ("/sapi/media/folder", "softdelete"),
    ] {
        Mock::given(method("POST"))
            .and(path(p))
            .and(query_param("action", action))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"success": "ok"})))
            .mount(&o2.server)
            .await;
    }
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
            "--json",
        ])
        .output()
        .unwrap();
    let v = json_out(&out);
    assert!(
        out.status.code() == Some(0) || out.status.code() == Some(6),
        "{}\n{v}",
        stderr(&out)
    );
    let by_folder = o2
        .requests()
        .await
        .into_iter()
        .filter(|r| r.contains("folderid="))
        .count();
    // The first plan on the mirrored folders' listings, the one that
    // deletes on the whole account's.
    assert_eq!(by_folder, 2);
    v
}

fn deleted_paths(v: &Value) -> Vec<String> {
    let mut gone: Vec<String> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["action"] == "deleted")
        .map(|i| i["path"].as_str().unwrap().to_string())
        .collect();
    gone.sort();
    gone
}

#[tokio::test]
async fn delete_for_real_on_the_mirrored_folders_of_a_big_account() {
    // A file of another folder changed: no reason to keep `gone`.
    let v = mirror_with_a_change(1000, false).await;
    assert_eq!(
        deleted_paths(&v),
        ["/Fotos/pics/gone", "/Fotos/pics/old.txt"],
        "{v}"
    );
    assert_eq!(v["summary"]["delete_withheld"], json!([]), "{v}");
}

#[tokio::test]
async fn delete_keeps_a_folder_its_own_listing_shows_short() {
    // `gone` has a file its own listing doesn't show yet: the plan that
    // deletes (on the whole account) sees it, and the folder stays.
    let v = mirror_with_a_change(1000, true).await;
    assert_eq!(deleted_paths(&v), ["/Fotos/pics/old.txt"], "{v}");
    assert_ne!(v["summary"]["delete_withheld"], json!([]), "{v}");
}

#[tokio::test]
async fn upload_of_two_files_of_one_name_goes_one_by_one() {
    let o2 = O2::start().await;
    account(&o2).await;
    o2.media(json!([])).await;
    o2.changes().await;
    Mock::given(method("POST"))
        .and(path("/sapi/upload"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "555"})))
        .expect(1)
        .mount(&o2.server)
        .await;
    for d in ["d1", "d2"] {
        std::fs::create_dir_all(o2.local().join(d)).unwrap();
        write(&o2.local().join(d), "x.txt", b"abc");
    }
    let out = o2
        .cmd()
        .args([
            "upload", "d1/x.txt", "d2/x.txt", "/Fotos", "-j", "4", "--json",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    let v = json_out(&out);
    // The second sees the first, just uploaded: the same, so skipped.
    assert_eq!(v["summary"]["uploaded"], 1, "{v}");
    assert_eq!(v["summary"]["skipped"], 1, "{v}");
}

#[tokio::test]
async fn upload_at_once_stops_starting_files_when_the_session_expires() {
    let o2 = O2::start().await;
    account(&o2).await;
    o2.media(json!([])).await;
    o2.changes().await;
    Mock::given(method("POST"))
        .and(path("/sapi/upload"))
        .respond_with(ResponseTemplate::new(401).set_delay(std::time::Duration::from_millis(300)))
        .mount(&o2.server)
        .await;
    let names = ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt", "f.txt"];
    for name in names {
        write(&o2.local(), name, b"abc");
    }
    let mut args = vec!["upload"];
    args.extend(names);
    args.extend(["/Fotos", "-j", "2", "--json"]);
    let out = o2.cmd().args(&args).output().unwrap();
    assert_eq!(out.status.code(), Some(4), "{}", stderr(&out));
    let v = json_out(&out);
    assert_eq!(v["items"].as_array().unwrap().len(), 6, "{v}");
    // The first two went; the others weren't started.
    let sent = o2
        .requests()
        .await
        .into_iter()
        .filter(|r| r.contains("/sapi/upload"))
        .count();
    assert!(sent <= 3, "{sent}");
}

#[tokio::test]
async fn upload_of_names_that_meet_in_the_cloud_goes_one_by_one() {
    let o2 = O2::start().await;
    account(&o2).await;
    o2.media(json!([])).await;
    o2.changes().await;
    Mock::given(method("POST"))
        .and(path("/sapi/upload"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"id": "555"}))
                .set_delay(std::time::Duration::from_millis(600)),
        )
        .mount(&o2.server)
        .await;
    // A part of a file and the file: one name to the cloud. (Quotes,
    // which O2 Cloud takes off, can't be in a name on Windows.)
    write(&o2.local(), "a.txt", b"abc");
    write(&o2.local(), "a.txt.001", b"abcd");
    let t = std::time::Instant::now();
    let out = o2
        .cmd()
        .args([
            "upload",
            "a.txt",
            "a.txt.001",
            "/Fotos",
            "-j",
            "4",
            "--json",
        ])
        .output()
        .unwrap();
    let took = t.elapsed();
    assert!(out.status.code().is_some(), "{}", stderr(&out));
    assert!(took >= std::time::Duration::from_millis(1200), "{took:?}");
}

#[tokio::test]
async fn a_level_of_folders_stops_at_its_first_error() {
    let o2 = O2::start().await;
    account(&o2).await;
    o2.media(json!([])).await;
    o2.changes().await;
    Mock::given(method("POST"))
        .and(path("/sapi/media/folder"))
        .and(query_param("action", "save"))
        .and(body_string_contains("\"name\":\"top\""))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": 100})))
        .mount(&o2.server)
        .await;
    Mock::given(method("POST"))
        .and(path("/sapi/media/folder"))
        .and(query_param("action", "save"))
        .respond_with(ResponseTemplate::new(401).set_delay(std::time::Duration::from_millis(200)))
        .mount(&o2.server)
        .await;
    let top = o2.local().join("top");
    for i in 0..10 {
        std::fs::create_dir_all(top.join(format!("d{i}"))).unwrap();
        write(&top.join(format!("d{i}")), "f.txt", b"f");
    }
    let out = o2
        .cmd()
        .args(["upload-dir", "top", "-f", "/Fotos", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(4), "{}", stderr(&out));
    // `top`, then at most the 4 of the first go: the other 6 never sent.
    let made = o2
        .requests()
        .await
        .into_iter()
        .filter(|r| r.contains("action=save") && r.contains("/sapi/media/folder"))
        .count();
    assert!(made <= 5, "{made}");
}

/// `/Fotos` in the cloud (with `sub/c.txt`) and, in `out/Fotos`, a stale
/// `a.txt`, a `b.txt` newer here, files and a folder the cloud doesn't
/// have, and a `.git` that's never touched.
async fn a_local_mirror(o2: &O2) -> std::path::PathBuf {
    a_local_mirror_with(o2, None).await
}

/// `a_local_mirror`, with `late` in the cloud from the second listing on.
async fn a_local_mirror_with(o2: &O2, late: Option<Value>) -> std::path::PathBuf {
    const T: u64 = 1_700_000_000_000;
    o2.folders(&[(ROOT, "/", 0), (FOTOS, "Fotos", ROOT), (3, "sub", FOTOS)])
        .await;
    let url = |n: &str| format!("{}/dl/{n}", o2.server.uri());
    let media = json!([
        {"id": "10", "name": "a.txt", "folder": FOTOS, "size": 3, "modificationdate": T, "url": url("a.txt")},
        {"id": "11", "name": "b.txt", "folder": FOTOS, "size": 2, "modificationdate": T, "url": url("b.txt")},
        {"id": "12", "name": "c.txt", "folder": 3, "size": 1, "modificationdate": T, "url": url("c.txt")}
    ]);
    if let Some(late) = late {
        Mock::given(method("POST"))
            .and(path("/sapi/media"))
            .and(query_param("action", "get"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"data": {"media": media.clone()}})),
            )
            .up_to_n_times(1)
            .mount(&o2.server)
            .await;
        let mut later = media.as_array().unwrap().clone();
        later.push(late);
        o2.media(Value::Array(later)).await;
    } else {
        o2.media(media).await;
    }
    o2.changes().await;
    for (name, body) in [("a.txt", &b"new"[..]), ("b.txt", b"bb"), ("c.txt", b"c")] {
        Mock::given(method("GET"))
            .and(path(format!("/dl/{name}")))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body.to_vec()))
            .mount(&o2.server)
            .await;
    }
    let m = o2.local().join("out").join("Fotos");
    let at = |ms: u64| std::time::UNIX_EPOCH + std::time::Duration::from_millis(ms);
    let file = |rel: &str, body: &[u8], ms: u64| {
        let p = m.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, body).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&p)
            .unwrap()
            .set_modified(at(ms))
            .unwrap();
    };
    file("a.txt", b"ol", T - 100_000);
    file("b.txt", b"bbbb", T + 100_000);
    file("extra.txt", b"x", T);
    file("old/x.txt", b"xx", T);
    file(".git/config", b"git", T);
    m
}

fn actions(v: &Value) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["rel"].as_str().unwrap_or("").to_string(),
                format!(
                    "{}{}",
                    i["action"].as_str().unwrap(),
                    i["reason"]
                        .as_str()
                        .map(|r| format!(" {r}"))
                        .unwrap_or_default()
                ),
            )
        })
        .collect();
    out.sort();
    out
}

#[tokio::test]
async fn download_dir_update_delete_mirrors_the_cloud_here() {
    let o2 = O2::start().await;
    let m = a_local_mirror(&o2).await;
    let out = o2
        .cmd()
        .args([
            "download-dir",
            "/Fotos",
            "-o",
            "out",
            "--update",
            "--delete",
            "--json",
        ])
        .output()
        .unwrap();
    let v = json_out(&out);
    assert!(out.status.success(), "{}\n{v}", stderr(&out));
    let pairs = |p: &[(&str, &str)]| -> Vec<(String, String)> {
        p.iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    };
    assert_eq!(
        actions(&v),
        pairs(&[
            ("Fotos/a.txt", "updated"),
            ("Fotos/b.txt", "skipped older"),
            ("Fotos/extra.txt", "deleted"),
            ("Fotos/old", "deleted"),
            ("Fotos/old/x.txt", "deleted"),
            ("Fotos/sub/c.txt", "downloaded"),
        ])
    );
    let s = &v["summary"];
    assert_eq!(
        (
            s["updated"].as_u64(),
            s["downloaded"].as_u64(),
            s["deleted"].as_u64(),
            s["deleted_folders"].as_u64()
        ),
        (Some(1), Some(1), Some(2), Some(1)),
        "{s}"
    );
    assert_eq!(std::fs::read(m.join("a.txt")).unwrap(), b"new");
    assert_eq!(std::fs::read(m.join("b.txt")).unwrap(), b"bbbb");
    assert!(!m.join("extra.txt").exists() && !m.join("old").exists());
    assert_eq!(std::fs::read(m.join(".git/config")).unwrap(), b"git");
    // Moved aside, not deleted: where the summary says.
    let trash = std::path::PathBuf::from(s["trash"].as_str().unwrap());
    assert!(
        trash.starts_with(std::fs::canonicalize(&m).unwrap_or(m.clone())) || trash.starts_with(&m)
    );
    assert_eq!(std::fs::read(trash.join("extra.txt")).unwrap(), b"x");
    assert_eq!(std::fs::read(trash.join("old/x.txt")).unwrap(), b"xx");
    // The copy `--update` replaced is kept there too.
    assert!(trash.join("a.txt").exists(), "{s}");
    // Run again: nothing to do.
    let out = o2
        .cmd()
        .args([
            "download-dir",
            "/Fotos",
            "-o",
            "out",
            "--update",
            "--delete",
            "--json",
        ])
        .output()
        .unwrap();
    let v = json_out(&out);
    assert!(out.status.success(), "{}\n{v}", stderr(&out));
    assert_eq!(v["summary"]["deleted"], 0, "{v}");
    assert_eq!(v["summary"]["updated"], 0, "{v}");
}

#[tokio::test]
async fn download_dir_delete_dry_run_changes_nothing() {
    let o2 = O2::start().await;
    let m = a_local_mirror(&o2).await;
    let out = o2
        .cmd()
        .args([
            "download-dir",
            "/Fotos",
            "-o",
            "out",
            "--update",
            "--delete",
            "--dry-run",
            "--json",
        ])
        .output()
        .unwrap();
    let v = json_out(&out);
    assert!(out.status.success(), "{}\n{v}", stderr(&out));
    let got = actions(&v);
    assert!(
        got.contains(&("Fotos/a.txt".into(), "updated".into())),
        "{got:?}"
    );
    assert!(
        got.contains(&("Fotos/extra.txt".into(), "deleted".into())),
        "{got:?}"
    );
    assert_eq!(v["dry_run"], true, "{v}");
    assert_eq!(std::fs::read(m.join("a.txt")).unwrap(), b"ol");
    assert!(m.join("extra.txt").exists() && m.join("old/x.txt").exists());
    assert!(!m.join(".o2cloud-trash").exists());
}

#[tokio::test]
async fn download_dir_delete_refuses_more_than_half() {
    let o2 = O2::start().await;
    let m = a_local_mirror(&o2).await;
    for i in 0..30 {
        write(&m, &format!("mine{i}.txt"), b"m");
    }
    let out = o2
        .cmd()
        .args([
            "download-dir",
            "/Fotos",
            "-o",
            "out",
            "--update",
            "--delete",
            "--json",
        ])
        .output()
        .unwrap();
    let v = json_out(&out);
    assert_eq!(out.status.code(), Some(2), "{}\n{v}", stderr(&out));
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("more than half"),
        "{v}"
    );
    // Nothing changed: not even the downloads.
    assert_eq!(std::fs::read(m.join("a.txt")).unwrap(), b"ol");
    assert!(!m.join("sub").exists());
    assert!(m.join("mine0.txt").exists());
}

#[tokio::test]
async fn download_dir_delete_keeps_what_the_second_listing_has() {
    let o2 = O2::start().await;
    // `extra.txt` shows up in the cloud after the first listing: the plan
    // that moves things aside doesn't agree, and it stays.
    let late = json!({"id": "13", "name": "extra.txt", "folder": FOTOS, "size": 1,
                      "modificationdate": 1_700_000_000_000u64});
    let m = a_local_mirror_with(&o2, Some(late)).await;
    let out = o2
        .cmd()
        .args([
            "download-dir",
            "/Fotos",
            "-o",
            "out",
            "--update",
            "--delete",
            "--json",
        ])
        .output()
        .unwrap();
    let v = json_out(&out);
    assert_eq!(out.status.code(), Some(6), "{}\n{v}", stderr(&out));
    assert!(m.join("extra.txt").exists());
    // The rest went as planned.
    assert!(!m.join("old/x.txt").exists());
    assert_eq!(v["summary"]["deleted"], 1, "{v}");
    let withheld = v["summary"]["delete_withheld"].to_string();
    assert!(withheld.contains("changed meanwhile"), "{v}");
}

#[tokio::test]
async fn download_dir_delete_moves_nothing_if_a_download_failed() {
    let o2 = O2::start().await;
    // c.txt fails (mounted first, so it answers).
    Mock::given(method("GET"))
        .and(path("/dl/c.txt"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&o2.server)
        .await;
    let m = a_local_mirror(&o2).await;
    let out = o2
        .cmd()
        .args([
            "download-dir",
            "/Fotos",
            "-o",
            "out",
            "--update",
            "--delete",
            "--json",
        ])
        .output()
        .unwrap();
    let v = json_out(&out);
    assert_eq!(out.status.code().map(|c| c != 0), Some(true), "{v}");
    assert!(m.join("extra.txt").exists() && m.join("old/x.txt").exists());
    assert_eq!(v["summary"]["deleted"], 0, "{v}");
    assert!(
        v["summary"]["delete_withheld"]
            .to_string()
            .contains("weren't downloaded"),
        "{v}"
    );
}

#[tokio::test]
async fn download_dir_update_keeps_a_file_changed_while_downloading() {
    let o2 = O2::start().await;
    // a.txt comes slowly: meanwhile it changes here.
    Mock::given(method("GET"))
        .and(path("/dl/a.txt"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_bytes(b"new".to_vec())
                .set_delay(std::time::Duration::from_millis(1500)),
        )
        .mount(&o2.server)
        .await;
    let m = a_local_mirror(&o2).await;
    let mut cmd = o2.cmd();
    cmd.args(["download-dir", "/Fotos", "-o", "out", "--update", "--json"])
        .timeout(std::time::Duration::from_secs(30));
    let run = std::thread::spawn(move || cmd.output().unwrap());
    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    std::fs::write(m.join("a.txt"), b"mine now").unwrap();
    let out = run.join().unwrap();
    let v = json_out(&out);
    assert_eq!(std::fs::read(m.join("a.txt")).unwrap(), b"mine now", "{v}");
    let a = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["rel"] == "Fotos/a.txt")
        .unwrap();
    assert_eq!(a["action"], "failed", "{v}");
    assert!(
        a["error"]["message"]
            .as_str()
            .unwrap()
            .contains("changed here meanwhile"),
        "{v}"
    );
}

#[tokio::test]
async fn download_dir_delete_waits_for_uploads_not_listed_yet() {
    let o2 = O2::start().await;
    let m = a_local_mirror(&o2).await;
    // A file the change log knows was just added, that no listing shows
    // yet (and won't, in this test).
    let ls = o2.cmd().args(["ls", "/Fotos"]).output().unwrap();
    assert!(ls.status.success(), "{}", stderr(&ls));
    let file = o2.cache_file("media-cache.json");
    let mut state: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    state["pending"] = json!([[99, now]]);
    std::fs::write(&file, state.to_string()).unwrap();
    let out = o2
        .cmd()
        .args([
            "download-dir",
            "/Fotos",
            "-o",
            "out",
            "--update",
            "--delete",
            "--json",
        ])
        .output()
        .unwrap();
    let v = json_out(&out);
    assert_eq!(out.status.code(), Some(2), "{}\n{v}", stderr(&out));
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("still aren't listed"),
        "{v}"
    );
    assert!(m.join("extra.txt").exists());
}

#[tokio::test]
async fn download_dir_update_alone_keeps_the_replaced_copy() {
    let o2 = O2::start().await;
    let m = a_local_mirror(&o2).await;
    let old = std::fs::read(m.join("a.txt")).unwrap();
    let out = o2
        .cmd()
        .args(["download-dir", "/Fotos", "-o", "out", "--update", "--json"])
        .output()
        .unwrap();
    let v = json_out(&out);
    assert!(out.status.success(), "{}\n{v}", stderr(&out));
    assert_eq!(std::fs::read(m.join("a.txt")).unwrap(), b"new");
    // Nothing else is touched without --delete.
    assert!(m.join("extra.txt").exists());
    assert!(v["summary"].get("deleted").is_none(), "{v}");
    let trash = std::path::PathBuf::from(v["summary"]["trash"].as_str().unwrap());
    assert_eq!(std::fs::read(trash.join("a.txt")).unwrap(), old);
}

#[tokio::test]
async fn download_dir_delete_mirrors_a_folder_named_here_with_emoji() {
    let o2 = O2::start().await;
    // Uploaded as "Viaje 🌍": O2 Cloud keeps it as "Viaje ".
    o2.folders(&[(ROOT, "/", 0), (FOTOS, "Viaje ", ROOT)]).await;
    let url = format!("{}/dl/a.txt", o2.server.uri());
    o2.media(
        json!([{"id": "10", "name": "a.txt", "folder": FOTOS, "size": 3,
                     "modificationdate": 1_700_000_000_000u64, "url": url}]),
    )
    .await;
    o2.changes().await;
    let m = o2.local().join("out").join("Viaje 🌍");
    std::fs::create_dir_all(&m).unwrap();
    std::fs::write(m.join("a.txt"), b"abc").unwrap();
    std::fs::File::options()
        .write(true)
        .open(m.join("a.txt"))
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_millis(1_700_000_000_000))
        .unwrap();
    std::fs::write(m.join("extra.txt"), b"x").unwrap();
    let out = o2
        .cmd()
        .args([
            "download-dir",
            "/Viaje ",
            "-o",
            "out",
            "--update",
            "--delete",
            "--json",
        ])
        .output()
        .unwrap();
    let v = json_out(&out);
    assert!(out.status.success(), "{}\n{v}", stderr(&out));
    assert_eq!(v["summary"]["deleted"], 1, "{v}");
    assert!(!m.join("extra.txt").exists());
    let trash = std::path::PathBuf::from(v["summary"]["trash"].as_str().unwrap());
    assert!(trash.to_string_lossy().contains("Viaje 🌍"), "{v}");
    assert_eq!(std::fs::read(trash.join("extra.txt")).unwrap(), b"x");
}
