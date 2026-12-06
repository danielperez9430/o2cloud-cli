//! config.toml and --profile.

mod common;

use common::*;
use serde_json::json;

const ROOT: u64 = 1;
const FOTOS: u64 = 2;

/// An account whose /Fotos has a.txt (5 bytes), and a.txt here of 3.
async fn a_name_taken(o2: &O2) {
    o2.folders(&[(ROOT, "/", 0), (FOTOS, "Fotos", ROOT)]).await;
    o2.media(json!([{"id": "10", "name": "a.txt", "folder": FOTOS, "size": 5}]))
        .await;
    o2.changes().await;
    write(&o2.local(), "a.txt", b"aaa");
}

fn config_toml(o2: &O2, text: &str) {
    std::fs::create_dir_all(o2.config_dir()).unwrap();
    std::fs::write(o2.config_dir().join("config.toml"), text).unwrap();
}

#[tokio::test]
async fn config_toml_gives_the_default_on_conflict() {
    let o2 = O2::start().await;
    a_name_taken(&o2).await;
    let upload = |o2: &O2| {
        o2.cmd()
            .args(["upload", "a.txt", "/Fotos", "--json"])
            .output()
            .unwrap()
    };
    // Without it, and no terminal: fail.
    let out = upload(&o2);
    assert_eq!(out.status.code(), Some(5), "{}", stderr(&out));
    // With it: skipped.
    config_toml(&o2, "on_conflict = \"skip\"\n");
    let out = upload(&o2);
    let v = json_out(&out);
    assert!(out.status.success(), "{}\n{v}", stderr(&out));
    assert_eq!(v["items"][0]["action"], "skipped", "{v}");
    // The command line wins.
    let out = o2
        .cmd()
        .args([
            "upload",
            "a.txt",
            "/Fotos",
            "--on-conflict",
            "fail",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(5), "{}", stderr(&out));
    // A profile's own wins over the top's.
    config_toml(
        &o2,
        "on_conflict = \"skip\"\n[profiles.p]\non_conflict = \"fail\"\n",
    );
    let dir = o2.config_dir().join("profiles").join("p");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(o2.config_dir().join("auth.json"), dir.join("auth.json")).unwrap();
    let out = o2
        .cmd()
        .args(["--profile", "p", "upload", "a.txt", "/Fotos", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(5), "{}", stderr(&out));
}

#[tokio::test]
async fn a_mistake_in_config_toml_says_where() {
    let o2 = O2::start().await;
    config_toml(&o2, "jobs = 3\nbwlimt = \"1M\"\n");
    let out = o2.cmd().args(["ls", "--json"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    let v = json_out(&out);
    let msg = v["error"]["message"].as_str().unwrap();
    assert!(
        msg.contains("config.toml") && msg.contains("bwlimt"),
        "{msg}"
    );
}

#[tokio::test]
async fn a_profile_has_its_own_session_and_cache() {
    let o2 = O2::start().await;
    o2.folders(&[(ROOT, "/", 0), (FOTOS, "Fotos", ROOT)]).await;
    o2.media(json!([])).await;
    o2.changes().await;
    // The default account is logged in; "work" isn't.
    let out = o2.cmd().args(["--profile", "work", "ls"]).output().unwrap();
    assert_eq!(out.status.code(), Some(4), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("o2cloud --profile work login"),
        "{}",
        stderr(&out)
    );
    let out = o2
        .cmd()
        .env("O2CLOUD_PROFILE", "work")
        .args(["ls"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(4), "{}", stderr(&out));
    // Its session where a login would put it: then it works.
    let session = std::fs::read(o2.config_dir().join("auth.json")).unwrap();
    let dir = o2.config_dir().join("profiles").join("work");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("auth.json"), session).unwrap();
    let out = o2.cmd().args(["--profile", "work", "ls"]).output().unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    // Its cache is its own.
    assert!(o2
        .dir
        .path()
        .join("cache/o2cli/profiles/work/media-cache.json")
        .exists());
    // Logging out of it leaves the default one.
    let out = o2
        .cmd()
        .args(["--profile", "work", "logout"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!dir.join("auth.json").exists());
    assert!(o2.config_dir().join("auth.json").exists());
}

#[tokio::test]
async fn a_profile_name_is_letters_digits_and_dashes() {
    let o2 = O2::start().await;
    for bad in ["../x", "a b", "é"] {
        let out = o2
            .cmd()
            .args(["--profile", bad, "ls", "--json"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{bad}: {}", stderr(&out));
        assert!(json_out(&out)["error"]["message"]
            .as_str()
            .unwrap()
            .contains("profile"));
    }
}
