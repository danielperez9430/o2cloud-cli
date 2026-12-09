//! Hooks for the integration tests (`tests/`), which run the binary
//! against a mock O2 Cloud server. They exist in debug builds only, which
//! is how `cargo test` builds the binary, and in release builds made with
//! `--features bench` to time it against a mock account (`examples/`):
//! a published build has neither, and ignores the variables, so they
//! can't send a real session anywhere else.
//!
//! - `O2CLOUD_TEST_SERVER=http://127.0.0.1:PORT`: every O2 Cloud and
//!   Telefónica URL goes to that server instead, with the same path, and
//!   any request elsewhere is refused (`allowed`, checked where every
//!   request is sent, and on redirects), so a URL that missed the switch
//!   fails instead of reaching the real service. The real hosts also
//!   resolve to this machine, and no proxy is used. Only
//!   `http://127.0.0.1:PORT` is taken.
//! - `O2CLOUD_TEST_DIR=<dir>`: the config, cache and log folders are
//!   under it, so a test never reads or writes the real session or cache.
//!
//! Both or neither: one without the other stops the run (see `check`).

use std::borrow::Cow;
use std::path::PathBuf;

/// The hosts the CLI talks to, which test runs must never reach.
pub const REAL_HOSTS: &[&str] = &[
    "cloud.o2online.es",
    "upload.cloud.o2online.es",
    "dl.o2online.es",
    "t3.o2online.es",
    "o2online.es",
    "www.o2online.es",
    "apiseg.telefonica.es",
    "micloud.movistar.es",
    "upload.micloud.movistar.es",
    "t3.movistar.es",
    "movistar.es",
    "www.movistar.es",
];

#[cfg(any(debug_assertions, feature = "bench"))]
fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

/// The mock server, if this is a test run.
#[cfg(any(debug_assertions, feature = "bench"))]
fn server() -> Option<&'static str> {
    static SERVER: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    SERVER
        .get_or_init(|| env("O2CLOUD_TEST_SERVER").and_then(|s| loopback(&s)))
        .as_deref()
}

#[cfg(not(any(debug_assertions, feature = "bench")))]
fn server() -> Option<&'static str> {
    None
}

/// `http://127.0.0.1:PORT` as given, if it is exactly that: no user,
/// path or query that could make it another host.
#[cfg(any(debug_assertions, test, feature = "bench"))]
fn loopback(s: &str) -> Option<String> {
    let u = url::Url::parse(s).ok()?;
    let port = u.port()?;
    let plain = u.scheme() == "http"
        && u.host_str() == Some("127.0.0.1")
        && u.username().is_empty()
        && u.password().is_none()
        && matches!(u.path(), "" | "/")
        && u.query().is_none()
        && u.fragment().is_none();
    plain.then(|| format!("http://127.0.0.1:{port}"))
}

/// Whether a test run may send a request to `url`: only to the mock
/// server. Outside a test run, anything.
pub fn allowed(url: &url::Url) -> bool {
    match server() {
        None => true,
        Some(server) => {
            url.scheme() == "http"
                && url.host_str() == Some("127.0.0.1")
                && url
                    .port()
                    .map(|p| format!("http://127.0.0.1:{p}"))
                    .as_deref()
                    == Some(server)
        }
    }
}

/// Whether this run talks to the mock server.
pub fn active() -> bool {
    server().is_some()
}

/// Stop a debug run that has one test variable without the other, or a
/// server that isn't loopback: it would talk to the real service with
/// test files, or to the mock one with the real session.
pub fn check() -> Result<(), String> {
    #[cfg(any(debug_assertions, feature = "bench"))]
    {
        let server_set = env("O2CLOUD_TEST_SERVER").is_some();
        let dir_set = env("O2CLOUD_TEST_DIR").is_some();
        if server_set && server().is_none() {
            return Err("O2CLOUD_TEST_SERVER must be http://127.0.0.1:PORT".into());
        }
        if server_set != dir_set {
            return Err("O2CLOUD_TEST_SERVER and O2CLOUD_TEST_DIR go together".into());
        }
    }
    Ok(())
}

/// `real` (an O2 Cloud or Telefónica URL), or the same path and query on
/// the mock server.
pub fn url(real: &'static str) -> Cow<'static, str> {
    match server() {
        Some(server) => {
            let rest = real
                .split_once("://")
                .map(|(_, r)| r.find(['/', '?']).map(|i| &r[i..]).unwrap_or(""))
                .unwrap_or(real);
            Cow::Owned(format!("{server}{rest}"))
        }
        None => Cow::Borrowed(real),
    }
}

/// A wait, or a deadline for waiting: `d`, or a hundredth of it in a
/// test run, so tests of retries and of waiting for an upload to show up
/// (or giving up on it) don't take minutes. Every loop that waits scales
/// its intervals and its deadline alike, so the order of events is the
/// same. What is said and reported (`up to 60 s`, a retry's `wait_ms`)
/// is the real figure; request and transfer timeouts aren't scaled.
pub fn wait(d: std::time::Duration) -> std::time::Duration {
    if active() {
        (d / 100).max(std::time::Duration::from_millis(1))
    } else {
        d
    }
}

/// The folder the test keeps its config and cache in.
fn dir() -> Option<PathBuf> {
    #[cfg(any(debug_assertions, feature = "bench"))]
    {
        if let Some(d) = env("O2CLOUD_TEST_DIR") {
            return Some(PathBuf::from(d));
        }
    }
    None
}

/// Where the session lives: the system's config folder, or the test's.
pub fn config_dir() -> Option<PathBuf> {
    match dir() {
        Some(d) => Some(d.join("config")),
        None => dirs::config_dir(),
    }
}

/// Where the cache, logs and kept zips live: the system's cache folder,
/// or the test's.
pub fn cache_dir() -> Option<PathBuf> {
    match dir() {
        Some(d) => Some(d.join("cache")),
        None => dirs::cache_dir(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_url_without_server() {
        // Unit tests don't set the variables: the real URL, untouched.
        assert_eq!(
            url("https://cloud.o2online.es/x?y=1"),
            "https://cloud.o2online.es/x?y=1"
        );
        assert!(!active());
    }

    #[test]
    fn test_loopback_only() {
        assert_eq!(
            loopback("http://127.0.0.1:8080").as_deref(),
            Some("http://127.0.0.1:8080")
        );
        assert_eq!(
            loopback("http://127.0.0.1:8080/").as_deref(),
            Some("http://127.0.0.1:8080")
        );
        for bad in [
            "http://127.0.0.1:1@evil.example/",
            "http://user@127.0.0.1:8080",
            "http://u:p@127.0.0.1:8080",
            "http://127.0.0.1",
            // The scheme's own port reads as none: refused, as no port.
            "http://127.0.0.1:80",
            "https://127.0.0.1:8443",
            "http://127.0.0.1:8080/x",
            "http://127.0.0.1:8080?a=1",
            "http://127.0.0.1:8080#f",
            "http://localhost:8080",
            "http://example.com:8080",
            "127.0.0.1:8080",
        ] {
            assert_eq!(loopback(bad), None, "{bad}");
        }
    }
}
