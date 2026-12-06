//! A mock O2 Cloud for the integration tests: a wiremock server and a
//! temporary folder holding a fake session, with the binary pointed at
//! both (see `src/testing.rs`). Nothing here reaches the real service or
//! the real session: the binary refuses to run with one variable and not
//! the other, and resolves the real hosts to a closed port.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// A fake validation key: requests must carry it.
pub const KEY: &str = "test-validationkey";

pub struct O2 {
    pub server: MockServer,
    pub dir: tempfile::TempDir,
}

impl O2 {
    /// A mock server and a logged-in (web) session.
    pub async fn start() -> O2 {
        Self::start_with(Some(json!({
            "validationkey": KEY,
            "jsessionid": "test-jsessionid",
            "platform": "web",
            "msisdn": "600000000",
            "device_id": "test-device",
            "logged_in_at": 1_700_000_000u64,
        })))
        .await
    }

    /// A mock server and this session (`auth.json`), or none.
    pub async fn start_with(auth: Option<Value>) -> O2 {
        preflight();
        let server = MockServer::start().await;
        let dir = tempfile::tempdir().unwrap();
        let o2 = O2 { server, dir };
        if let Some(auth) = auth {
            let config = o2.config_dir();
            std::fs::create_dir_all(&config).unwrap();
            std::fs::write(config.join("auth.json"), auth.to_string()).unwrap();
        }
        o2
    }

    fn config_dir(&self) -> PathBuf {
        self.dir.path().join("config").join("o2cli")
    }

    /// The session as the binary left it.
    pub fn saved_session(&self) -> Option<Value> {
        let raw = std::fs::read(self.config_dir().join("auth.json")).ok()?;
        serde_json::from_slice(&raw).ok()
    }

    /// The local folder a test can put files in (inside the temp dir).
    pub fn local(&self) -> PathBuf {
        let p = self.dir.path().join("local");
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    /// `o2cloud` with the test environment, and nothing of the user's.
    pub fn cmd(&self) -> assert_cmd::Command {
        let mut cmd = assert_cmd::Command::cargo_bin("o2cloud").unwrap();
        cmd.env_clear()
            .env("O2CLOUD_TEST_SERVER", self.server.uri())
            .env("O2CLOUD_TEST_DIR", self.dir.path())
            .env("O2CLOUD_LOG_FILE", "0")
            .env("NO_COLOR", "1")
            .env("HOME", self.dir.path())
            .env("XDG_CONFIG_HOME", self.dir.path().join("xdg-config"))
            .env("XDG_CACHE_HOME", self.dir.path().join("xdg-cache"))
            .current_dir(self.local())
            .write_stdin("");
        if let Some(path) = std::env::var_os("PATH") {
            cmd.env("PATH", path);
        }
        // Windows needs these to start a process and find temp/app dirs.
        for var in ["SYSTEMROOT", "TEMP", "TMP"] {
            if let Some(v) = std::env::var_os(var) {
                cmd.env(var, v);
            }
        }
        cmd
    }

    /// The folder list (`/sapi/media/folder?action=get`): `(id, name,
    /// parent)`, the root being `(root, "/", 0)`.
    pub async fn folders(&self, folders: &[(u64, &str, u64)]) {
        let list: Vec<Value> = folders
            .iter()
            .map(|(id, name, parent)| json!({"id": id, "name": name, "parentid": parent}))
            .collect();
        Mock::given(method("POST"))
            .and(path("/sapi/media/folder"))
            .and(query_param("action", "get"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": {"folders": list}
            })))
            .mount(&self.server)
            .await;
    }

    /// The change log's answer: no changes, the server's time now. A
    /// wait for an unanswered upload asks it for the server's time.
    pub async fn changes(&self) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        Mock::given(method("GET"))
            .and(path("/sapi/profile/changes"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "requesttime": now, "responsetime": now, "data": {}
            })))
            .mount(&self.server)
            .await;
    }

    /// Every file of the account (`/sapi/media?action=get` without a
    /// folder), as one page.
    pub async fn media(&self, media: Value) {
        Mock::given(method("POST"))
            .and(path("/sapi/media"))
            .and(query_param("action", "get"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": {"media": media}
            })))
            .mount(&self.server)
            .await;
    }

    /// What the binary asked for, as `METHOD /path?query` lines, with
    /// the validation key masked.
    pub async fn requests(&self) -> Vec<String> {
        self.server
            .received_requests()
            .await
            .unwrap_or_default()
            .iter()
            .map(|r| {
                let q = r.url.query().map(|q| format!("?{q}")).unwrap_or_default();
                format!("{} {}{}", r.method, r.url.path(), q).replace(KEY, "KEY")
            })
            .collect()
    }
}

/// Stop unless the binary has the test switch: one built without it (a
/// release build, `cargo test --release`) would use the real session and
/// the real service. With a bad test server the switch refuses to start
/// (exit 2) before doing anything; without it, `--version` exits 0.
fn preflight() {
    static CHECKED: std::sync::Once = std::sync::Once::new();
    CHECKED.call_once(|| {
        let mut cmd = assert_cmd::Command::cargo_bin("o2cloud").unwrap();
        cmd.env_clear()
            .env("O2CLOUD_TEST_SERVER", "http://not-loopback.invalid:1")
            .env("O2CLOUD_TEST_DIR", std::env::temp_dir())
            .arg("--version");
        if let Some(path) = std::env::var_os("PATH") {
            cmd.env("PATH", path);
        }
        let out = cmd.output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(2),
            "the binary has no test switch (a release build?): refusing to run against it"
        );
    });
}

/// The JSON a command printed.
pub fn json_out(out: &std::process::Output) -> Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "not JSON ({e}):\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    })
}

pub fn stderr(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// A file with this content under `dir`.
pub fn write(dir: &Path, name: &str, content: &[u8]) -> PathBuf {
    let p = dir.join(name);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&p, content).unwrap();
    p
}
