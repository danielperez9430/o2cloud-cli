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

    pub fn config_dir(&self) -> PathBuf {
        self.dir.path().join("config").join("o2cli")
    }

    /// A file of the binary's cache (`media-cache.json`…).
    pub fn cache_file(&self, name: &str) -> PathBuf {
        self.dir.path().join("cache").join("o2cli").join(name)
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
        let mut cmd = bare_cmd();
        cmd.env("O2CLOUD_TEST_SERVER", self.server.uri())
            .env("O2CLOUD_TEST_DIR", self.dir.path())
            .env("O2CLOUD_LOG_FILE", "0")
            .env("NO_COLOR", "1")
            .env("HOME", self.dir.path())
            .env("XDG_CONFIG_HOME", self.dir.path().join("xdg-config"))
            .env("XDG_CACHE_HOME", self.dir.path().join("xdg-cache"))
            .current_dir(self.local())
            .write_stdin("");
        cmd
    }

    /// `o2cloud args` started (as `cmd` sets it up) and left running,
    /// its stdout and stderr piped: to signal it.
    pub fn spawn(&self, args: &[&str]) -> std::process::Child {
        self.spawn_with_env(args, &[])
    }

    /// `spawn`, with these variables too.
    pub fn spawn_with_env(&self, args: &[&str], vars: &[(&str, &str)]) -> std::process::Child {
        let mut cmd = std::process::Command::new(assert_cmd::cargo::cargo_bin("o2cloud"));
        cmd.env_clear();
        for var in ["PATH", "SYSTEMROOT", "TEMP", "TMP"] {
            if let Some(v) = std::env::var_os(var) {
                cmd.env(var, v);
            }
        }
        cmd.env("O2CLOUD_TEST_SERVER", self.server.uri())
            .env("O2CLOUD_TEST_DIR", self.dir.path())
            .env("O2CLOUD_LOG_FILE", "0")
            .env("NO_COLOR", "1")
            .env("HOME", self.dir.path())
            .env("XDG_CONFIG_HOME", self.dir.path().join("xdg-config"))
            .env("XDG_CACHE_HOME", self.dir.path().join("xdg-cache"))
            .current_dir(self.local())
            .envs(vars.iter().copied())
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        cmd.spawn().unwrap()
    }

    /// `o2cloud <args>` at a terminal (a pseudo-terminal made by `script`),
    /// with `input` typed in; `redirect` is shell redirections for it (e.g.
    /// `2>err.txt`). Its exit code, or None if it didn't end within 20 s.
    /// Unix only, where `script` is.
    #[cfg(unix)]
    pub fn at_terminal(&self, args: &str, redirect: &str, input: &str) -> Option<i32> {
        let bin = assert_cmd::cargo::cargo_bin("o2cloud");
        let code = self.dir.path().join("exit-code");
        let _ = std::fs::remove_file(&code);
        let inner = format!(
            "'{}' {} {}; echo $? > '{}'",
            bin.display(),
            args,
            redirect,
            code.display()
        );
        let mut cmd = std::process::Command::new("script");
        if cfg!(target_os = "macos") {
            cmd.args(["-q", "/dev/null", "sh", "-c", &inner]);
        } else {
            // Linux's `script` runs its command through a shell: the inner
            // one goes in a variable, so that nothing in it (`$?`) is
            // expanded before it runs.
            cmd.args(["-qec", "sh -c \"$O2T_INNER\"", "/dev/null"]);
        }
        cmd.env_clear();
        cmd.env("O2T_INNER", &inner);
        for var in ["PATH", "TERM"] {
            if let Some(v) = std::env::var_os(var) {
                cmd.env(var, v);
            }
        }
        cmd.env("O2CLOUD_TEST_SERVER", self.server.uri())
            .env("O2CLOUD_TEST_DIR", self.dir.path())
            .env("O2CLOUD_LOG_FILE", "0")
            .env("NO_COLOR", "1")
            .env("HOME", self.dir.path())
            .current_dir(self.local())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let mut child = cmd.spawn().ok()?;
        {
            use std::io::Write;
            let mut stdin = child.stdin.take().unwrap();
            // Typed after the question shows.
            std::thread::sleep(std::time::Duration::from_millis(1500));
            let _ = stdin.write_all(input.as_bytes());
        }
        let started = std::time::Instant::now();
        loop {
            if child.try_wait().ok()?.is_some() {
                break;
            }
            if started.elapsed() > std::time::Duration::from_secs(20) {
                let _ = child.kill();
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        std::fs::read_to_string(&code).ok()?.trim().parse().ok()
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
            .expect("the mock records requests")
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
        let mut cmd = bare_cmd();
        cmd.env("O2CLOUD_TEST_SERVER", "http://not-loopback.invalid:1")
            .env("O2CLOUD_TEST_DIR", std::env::temp_dir())
            .arg("--version");
        let out = cmd.output().unwrap();
        assert_eq!(
            out.status.code(),
            Some(2),
            "the binary has no test switch (a release build?): refusing to run against it"
        );
    });
}

/// `o2cloud` with none of the user's environment: only what a process
/// needs to start (and, on Windows, to find its temp folder).
pub fn bare_cmd() -> assert_cmd::Command {
    let mut cmd = assert_cmd::Command::cargo_bin("o2cloud").unwrap();
    cmd.env_clear();
    for var in ["PATH", "SYSTEMROOT", "TEMP", "TMP"] {
        if let Some(v) = std::env::var_os(var) {
            cmd.env(var, v);
        }
    }
    cmd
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

/// A proxy to `o2`'s mock that drops the connection of the first `drops`
/// requests containing `pattern` (e.g. `action=save`), unanswered (a
/// reset, a Wi-Fi change), and passes everything else through. Its
/// address, for `O2CLOUD_TEST_SERVER`. On threads of its own: the test's
/// runtime is blocked while the binary runs.
pub fn dropping(o2: &O2, pattern: &'static str, drops: usize) -> String {
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let target = *o2.server.address();
    let dropped = std::sync::Arc::new(AtomicUsize::new(0));
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { return };
            let dropped = dropped.clone();
            std::thread::spawn(move || {
                let Ok(up) = std::net::TcpStream::connect(target) else {
                    return;
                };
                let (mut up_r, mut up_w) = (up.try_clone().unwrap(), up);
                let mut c_w = conn.try_clone().unwrap();
                std::thread::spawn(move || {
                    let _ = std::io::copy(&mut up_r, &mut c_w);
                    let _ = c_w.shutdown(std::net::Shutdown::Both);
                });
                // Client to server, looking at each request's start.
                let mut buf = vec![0u8; 64 * 1024];
                while let Ok(got) = conn.read(&mut buf) {
                    if got == 0 {
                        break;
                    }
                    let chunk = String::from_utf8_lossy(&buf[..got]);
                    if chunk.contains(pattern) && dropped.fetch_add(1, Ordering::SeqCst) < drops {
                        break;
                    }
                    if up_w.write_all(&buf[..got]).is_err() {
                        break;
                    }
                }
                let _ = up_w.shutdown(std::net::Shutdown::Both);
                let _ = conn.shutdown(std::net::Shutdown::Both);
            });
        }
    });
    format!("http://{addr}")
}
