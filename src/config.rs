use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

use crate::error::O2Error;

/// Stored authentication tokens after a successful login.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthConfig {
    pub validationkey: String,
    pub jsessionid: String,
    /// OAuth token from the old Mobile Connect login, used for silent
    /// renewal. Empty for sessions from the current OAuth web login.
    #[serde(default)]
    pub access_token: String,
    #[serde(rename = "encryption-token", default)]
    pub encryption_token: String,
    #[serde(default)]
    pub msisdn: String,
    #[serde(default)]
    pub platform: String,
    /// `x-deviceid` the session was created with.
    #[serde(default)]
    pub device_id: String,
    /// When the session was created (Unix seconds); 0 if unknown.
    #[serde(default)]
    pub logged_in_at: u64,
    /// The OAuth client of the mobile-app login, kept so that logging in
    /// again (when silent renewal fails) uses the same kind of login
    /// instead of falling back to the web one. Only that login sets it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_client: Option<OAuthClient>,
    /// The service it was made for (none written: O2 Cloud, as every
    /// session before 2.3).
    #[serde(default, skip_serializing_if = "crate::service::Service::is_o2")]
    pub service: crate::service::Service,
}

/// The mobile app's OAuth client id and secret, which the user supplies.
#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct OAuthClient {
    pub id: String,
    pub secret: String,
}

impl OAuthClient {
    /// From `O2CLOUD_OAUTH_CLIENT_ID` and `O2CLOUD_OAUTH_CLIENT_SECRET`,
    /// if both are set.
    pub fn from_env() -> Option<Self> {
        let get = |k| std::env::var(k).ok().filter(|v: &String| !v.is_empty());
        Some(OAuthClient {
            id: get("O2CLOUD_OAUTH_CLIENT_ID")?,
            secret: get("O2CLOUD_OAUTH_CLIENT_SECRET")?,
        })
    }
}

/// Never prints the secret.
impl std::fmt::Debug for OAuthClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthClient")
            .field("id", &self.id)
            .field("secret", &"<redacted>")
            .finish()
    }
}

/// Current time in Unix seconds.
pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl AuthConfig {
    /// Build the `Authorization: oauth <base64>` header value sent by the
    /// old desktop client with SAPI calls (list, upload, download).  The
    /// format is a base64-encoded JSON object wrapping the login access
    /// token with camelCase keys.  `None` for sessions without a stored
    /// token, which authenticate with the session cookie alone.
    pub fn sapi_auth_header(&self) -> Option<String> {
        if self.access_token.is_empty() {
            return None;
        }

        // Sessions from the mobile-app OAuth login already store the full
        // base64 `{"data":{...}}` wrapper (with a refresh token); send it
        // verbatim instead of rebuilding it.
        if let Some(h) = self.native_oauth_header() {
            return Some(h);
        }

        #[derive(Serialize)]
        struct OAuthData {
            accesstoken: String,
            expiresin: String,
            lastrefreshdate: u64,
            msisdn: String,
            platform: String,
            keepmelogged: bool,
        }

        #[derive(Serialize)]
        struct OAuthPayload {
            data: OAuthData,
        }

        // The stored access_token is a base64-encoded JSON wrapper (JWT-style).
        // The actual token we need is inside: `data.accesstoken` (the `pat=...` value).
        let raw_token = self.extract_pat_token();

        use base64::Engine;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;

        let payload = OAuthPayload {
            data: OAuthData {
                accesstoken: raw_token,
                expiresin: "3600".into(),
                lastrefreshdate: now,
                msisdn: self.msisdn.clone(),
                platform: self.platform.clone(),
                keepmelogged: false,
            },
        };

        let json = serde_json::to_string(&payload).unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(json.as_bytes());
        Some(format!("oauth {}", b64))
    }

    /// If `access_token` is already the full base64 `{"data":{...}}`
    /// wrapper from the mobile-app OAuth login (i.e. it carries a refresh
    /// token), return it verbatim as the `oauth <...>` header value.
    fn native_oauth_header(&self) -> Option<String> {
        use base64::Engine;
        let b64 = &self.access_token;
        let padding = (4 - b64.len() % 4) % 4;
        let padded = format!("{}{}", b64, "=".repeat(padding));
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(padded.as_bytes())
            .ok()?;
        let parsed: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        let has_refresh = parsed
            .get("data")?
            .get("refreshtoken")
            .and_then(|v| v.as_str())
            .map(|s| !s.is_empty())
            .unwrap_or(false);
        has_refresh.then(|| format!("oauth {}", self.access_token))
    }

    /// Extract the raw `pat=...` token from the JWT-wrapped access_token.
    fn extract_pat_token(&self) -> String {
        use base64::Engine;
        let b64 = &self.access_token;
        let padding = 4 - b64.len() % 4;
        let padded = if padding != 4 {
            format!("{}{}", b64, "=".repeat(padding))
        } else {
            b64.clone()
        };

        if let Ok(json) = base64::engine::general_purpose::STANDARD.decode(&padded) {
            if let Ok(parsed) = serde_json::from_slice::<serde_json::Value>(&json) {
                if let Some(token) = parsed
                    .get("data")
                    .and_then(|d| d.get("accesstoken"))
                    .and_then(|v| v.as_str())
                {
                    return token.to_string();
                }
            }
        }

        // Fallback: use the access_token as-is
        self.access_token.clone()
    }
}

/// Returns the configuration directory: `~/.config/o2cli/`
/// With a profile, `~/.config/o2cli/profiles/<name>/`.
pub fn config_dir() -> Result<PathBuf, O2Error> {
    crate::testing::config_dir()
        .map(|d| with_profile(d.join("o2cli")))
        .ok_or_else(|| O2Error::Config("Could not determine config directory".into()))
}

/// `dir`, or with a profile, `dir/profiles/<name>`.
pub fn with_profile(dir: PathBuf) -> PathBuf {
    match profile() {
        Some(p) => dir.join("profiles").join(p),
        None => dir,
    }
}

/// Returns the path to the auth file: `~/.config/o2cli/auth.json`
fn auth_file() -> Result<PathBuf, O2Error> {
    Ok(config_dir()?.join("auth.json"))
}

static PROFILE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();

/// The profile in use (`--profile` or `O2CLOUD_PROFILE`), if not the
/// default one.
pub fn profile() -> Option<String> {
    PROFILE.get().cloned().flatten()
}

/// Use `name` as the profile for the rest of the run.
pub fn set_profile(name: Option<String>) -> Result<(), O2Error> {
    if let Some(n) = &name {
        if !crate::settings::valid_profile(n) {
            return Err(O2Error::Invalid(format!(
                "--profile {:?}: a profile's name has only letters, digits, - and _ (up to 32)",
                n
            )));
        }
    }
    let _ = PROFILE.set(name);
    Ok(())
}

/// `config.toml`, the same for every profile.
pub fn settings_file() -> Option<PathBuf> {
    crate::testing::config_dir().map(|d| d.join("o2cli").join("config.toml"))
}

/// Save the session: its secrets in the system's keychain where there is
/// one (see `crate::secrets`), the rest in `auth.json`; all of it in
/// `auth.json` otherwise.
pub fn save_auth(config: &AuthConfig) -> Result<(), O2Error> {
    crate::redact::register_auth(config);
    let store = crate::secrets::system();
    save_auth_in(
        &config_dir()?,
        config,
        store.as_deref(),
        crate::secrets::wanted(),
    )
}

/// `save_auth` for a login: while no other run moves or renews the
/// session (waiting for it a moment).
pub fn save_login(config: &AuthConfig) -> Result<(), O2Error> {
    let _lock = AuthLock::acquire();
    save_auth(config)
}

/// `save_auth` into `dir`, with `store` as the keychain (if there is one),
/// and whether the session is `wanted` there. The new session is written
/// whole (keychain entry, then the file naming it) before the old entry
/// is deleted.
fn save_auth_in(
    dir: &std::path::Path,
    config: &AuthConfig,
    store: Option<&dyn crate::secrets::SecretStore>,
    wanted: bool,
) -> Result<(), O2Error> {
    let value = serde_json::to_value(config)
        .map_err(|e| O2Error::Config(format!("Failed to serialize auth config: {}", e)))?;
    let old = read_auth_file(dir).ok();
    let file = match store {
        Some(store) if wanted => match crate::secrets::stow(&value, store) {
            Ok(file) => file,
            Err(why) => {
                crate::log::warn(
                    "keychain",
                    "couldn't keep the session there; it goes in auth.json",
                    serde_json::json!({ "why": why }),
                );
                crate::secrets::refused(value)
            }
        },
        _ => value,
    };
    if let Err(e) = write_auth_file(dir, &file) {
        // The old file still names the old entry: the new one goes.
        if let Some(store) = store {
            let _ = crate::secrets::drop_entry(&file, store);
        }
        return Err(e);
    }
    if let (Some(old), Some(store)) = (old, store) {
        if old.get("keychain") != file.get("keychain") {
            let _ = crate::secrets::drop_entry(&old, store);
        }
    }
    Ok(())
}

/// Write `auth.json` into `dir`, readable only by the user.
fn write_auth_file(dir: &std::path::Path, value: &serde_json::Value) -> Result<(), O2Error> {
    fs::create_dir_all(dir).map_err(|e| {
        O2Error::Config(format!(
            "Failed to create config directory {}: {}",
            dir.display(),
            e
        ))
    })?;

    let path = dir.join("auth.json");
    let json = serde_json::to_string_pretty(value)
        .map_err(|e| O2Error::Config(format!("Failed to serialize auth config: {}", e)))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).ok();
    }
    write_private_atomic(&path, json.as_bytes()).map_err(|e| {
        O2Error::Config(format!(
            "Failed to write auth file {}: {}",
            path.display(),
            e
        ))
    })?;

    Ok(())
}

/// `write_private`, all or nothing: written next to `path` under a name of
/// this process's, flushed to disk, then renamed over it. A crash, a full
/// disk or another process reading meanwhile sees the old file or the new
/// one, never a half-written one (for `auth.json`, that would lose the
/// session and its renewal token).
pub fn write_private_atomic(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = path.with_file_name(format!(".{}.{}.tmp", name, std::process::id()));
    let written = write_private(&tmp, bytes)
        // Opened for writing: on Windows, flushing a file to disk needs
        // write access (read-only gives "Access is denied").
        .and_then(|()| fs::OpenOptions::new().write(true).open(&tmp)?.sync_all())
        .and_then(|()| fs::rename(&tmp, path));
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written
}

/// A lock on renewing the session, so that several runs started together
/// once it expired (an app listing, counting and showing thumbnails at
/// once) renew it once, and the others use the session it got. Released
/// when dropped.
pub struct AuthLock {
    path: PathBuf,
}

impl AuthLock {
    /// The lock next to `auth.json`.
    pub fn acquire() -> Option<AuthLock> {
        let path = config_dir().ok()?.join("auth.lock");
        Self::acquire_at(
            path,
            std::time::Duration::from_secs(30),
            std::time::Duration::from_secs(90),
        )
    }

    /// Take the lock file at `path`, waiting up to `wait` for another run
    /// to let it go; one older than `stale` was left by a run that died,
    /// and is taken over. `None` if it couldn't be had: renew anyway.
    pub fn acquire_at(
        path: PathBuf,
        wait: std::time::Duration,
        stale: std::time::Duration,
    ) -> Option<AuthLock> {
        let start = std::time::Instant::now();
        loop {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut file) => {
                    let _ = std::io::Write::write_all(
                        &mut file,
                        std::process::id().to_string().as_bytes(),
                    );
                    return Some(AuthLock { path });
                }
                // Windows refuses to create a file still being deleted
                // (the other run just let go) with "access denied", for a
                // few milliseconds: tried again for up to 2 s, so a real
                // permission problem doesn't wait the whole `wait`.
                Err(e)
                    if cfg!(windows)
                        && e.kind() == std::io::ErrorKind::PermissionDenied
                        && start.elapsed() < std::time::Duration::from_secs(2) =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let old = fs::metadata(&path)
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .is_some_and(|age| age > stale);
                    if old {
                        let _ = fs::remove_file(&path);
                        continue;
                    }
                    if start.elapsed() >= wait {
                        return None;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                Err(_) => return None,
            }
        }
    }
}

impl Drop for AuthLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Write `bytes` to `path`, readable only by the user on macOS and Linux
/// (`0600`). The file is created with that mode up front, so it is never
/// readable by other users, not even briefly between write and chmod.
pub fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        // `mode` only applies on creation; tighten pre-existing files too.
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        std::io::Write::write_all(&mut file, bytes)
    }
    #[cfg(not(unix))]
    fs::write(path, bytes)
}

/// Open `path` for appending, creating it readable by the user only.
pub fn open_private_append(path: &std::path::Path) -> std::io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// `auth.json` in `dir` as it is, if there is one.
fn read_auth_file(dir: &std::path::Path) -> Result<serde_json::Value, O2Error> {
    let path = dir.join("auth.json");
    let json = fs::read_to_string(&path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            return O2Error::NotLoggedIn;
        }
        O2Error::Config(format!(
            "Failed to read auth file {}: {}. Have you logged in?",
            path.display(),
            e
        ))
    })?;
    serde_json::from_str(&json)
        .map_err(|e| O2Error::Config(format!("Failed to parse auth file: {}", e)))
}

/// Load the session: from `auth.json` and, if it says so, the system's
/// keychain. A session still all in `auth.json` (from 1.x) moves its
/// secrets into the keychain, where there is one; with
/// `O2CLOUD_KEYCHAIN=0`, one in the keychain moves back into the file.
pub fn load_auth() -> Result<AuthConfig, O2Error> {
    let store = crate::secrets::system();
    let config = load_auth_in(&config_dir()?, store.as_deref(), crate::secrets::wanted())?;
    // The run is for its service, unless another one was chosen: then it
    // isn't sent anywhere.
    crate::service::adopt(config.service)?;
    // From here on, these never show in a message or log.
    crate::redact::register_auth(&config);
    Ok(config)
}

/// `load_auth` from `dir`, with `store` as the keychain (if there is one),
/// and whether the session is `wanted` there.
fn load_auth_in(
    dir: &std::path::Path,
    store: Option<&dyn crate::secrets::SecretStore>,
    wanted: bool,
) -> Result<AuthConfig, O2Error> {
    let mut file = read_auth_file(dir)?;
    // Another run renewing the session between reading the file and the
    // keychain drops the entry the file named: the file names the new one
    // by then, so read once more.
    let mut fetched = crate::secrets::fetch(&file, store);
    if fetched.is_err() {
        if let Ok(again) = read_auth_file(dir) {
            if again != file {
                file = again;
                fetched = crate::secrets::fetch(&file, store);
            }
        }
    }
    let value = fetched.map_err(|why| {
        O2Error::Config(format!(
            "the session is kept in the system's keychain, but {}. Unlock the keychain, or \
             log in again (`o2cloud login`; with O2CLOUD_KEYCHAIN=0 the session is kept in \
             auth.json instead)",
            why
        ))
    })?;
    let config: AuthConfig = serde_json::from_value(value)
        .map_err(|e| O2Error::Config(format!("Failed to parse auth file: {}", e)))?;
    let there = crate::secrets::in_keychain(&file);
    let moves = if there {
        !wanted
    } else {
        wanted && store.is_some() && !crate::secrets::was_refused(&file)
    };
    if moves {
        // Moved where it is wanted, by one run at a time, and only if no
        // other run saved a session meanwhile; else left for next time.
        let lock = AuthLock::acquire_at(
            dir.join("auth.lock"),
            std::time::Duration::ZERO,
            std::time::Duration::from_secs(90),
        );
        if lock.is_some() && read_auth_file(dir).ok().as_ref() == Some(&file) {
            if let Err(e) = save_auth_in(dir, &config, store, wanted) {
                crate::log::warn(
                    "keychain",
                    "the session stays where it was",
                    serde_json::json!({ "why": e.to_string() }),
                );
            }
        }
    }
    Ok(config)
}

/// Where the session is kept: `"keychain"` or `"file"`; `None` if there
/// is none.
pub fn stored_in() -> Option<&'static str> {
    let file = read_auth_file(&config_dir().ok()?).ok()?;
    Some(if crate::secrets::in_keychain(&file) {
        "keychain"
    } else {
        "file"
    })
}

/// Check if authentication configuration exists on disk.
#[allow(dead_code)]
pub fn is_logged_in() -> bool {
    auth_file().is_ok_and(|p| p.exists())
}

/// Remove the stored session: from the keychain too.
pub fn clear_auth() -> Result<(), O2Error> {
    if let (Ok(file), Some(store)) = (
        config_dir().and_then(|d| read_auth_file(&d)),
        crate::secrets::system(),
    ) {
        if let Err(why) = crate::secrets::drop_entry(&file, store.as_ref()) {
            crate::warn!(
                "⚠ Couldn't delete the session from the system's keychain: {}",
                why
            );
        }
    }
    let path = auth_file()?;
    if path.exists() {
        fs::remove_file(&path).map_err(|e| {
            O2Error::Config(format!(
                "Failed to remove auth file {}: {}",
                path.display(),
                e
            ))
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn test_write_private_atomic() {
        let dir = std::env::temp_dir().join(format!("o2cli-atomic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("auth.json");
        super::write_private_atomic(&path, b"{\"old\":1}").unwrap();
        super::write_private_atomic(&path, b"{\"new\":2}").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"{\"new\":2}");
        // Nothing left behind, and only the user can read it.
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(names, [std::ffi::OsString::from("auth.json")]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // A write that fails leaves the old file as it was.
        let missing = dir.join("no-such-dir").join("auth.json");
        assert!(super::write_private_atomic(&missing, b"x").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"{\"new\":2}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_auth_lock() {
        use std::time::Duration;
        let dir = std::env::temp_dir().join(format!("o2cli-lock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("auth.lock");
        let ms = Duration::from_millis;
        let first =
            super::AuthLock::acquire_at(path.clone(), ms(0), Duration::from_secs(60)).unwrap();
        // Held: another run waits, and gives up after its wait.
        assert!(
            super::AuthLock::acquire_at(path.clone(), ms(300), Duration::from_secs(60)).is_none()
        );
        // Let go while another waits: it gets it.
        let waiter = {
            let path = path.clone();
            std::thread::spawn(move || {
                super::AuthLock::acquire_at(path, Duration::from_secs(5), Duration::from_secs(60))
                    .is_some()
            })
        };
        std::thread::sleep(ms(200));
        drop(first);
        assert!(waiter.join().unwrap());
        assert!(!path.exists(), "released on drop");
        // Left by a run that died: taken over once stale.
        std::fs::write(&path, b"99999").unwrap();
        std::thread::sleep(ms(50));
        assert!(super::AuthLock::acquire_at(path.clone(), ms(0), ms(10)).is_some());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    use super::*;

    fn config_with_access_token(token: &str) -> AuthConfig {
        AuthConfig {
            validationkey: "vk".into(),
            jsessionid: "js".into(),
            access_token: token.into(),
            encryption_token: "et".into(),
            msisdn: "600000000".into(),
            platform: "macos".into(),
            device_id: String::new(),
            logged_in_at: 0,
            oauth_client: None,
            service: Default::default(),
        }
    }

    #[test]
    fn test_session_moves_to_and_from_the_keychain() {
        use crate::secrets::tests::Memory;
        let dir = std::env::temp_dir().join(format!("o2cli-kc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = || std::fs::read_to_string(dir.join("auth.json")).unwrap();
        let mut cfg = config_with_access_token("at");
        cfg.oauth_client = Some(OAuthClient {
            id: "cid".into(),
            secret: "cs".into(),
        });
        // As 1.x left it: all in the file.
        save_auth_in(&dir, &cfg, None, true).unwrap();
        assert!(file().contains("\"vk\""));
        // Read with a keychain: it moves there, and reads back the same.
        let kc = Memory::default();
        let read = load_auth_in(&dir, Some(&kc), true).unwrap();
        assert_eq!(read.validationkey, "vk");
        assert!(
            !file().contains("\"vk\"") && !file().contains("\"cs\""),
            "{}",
            file()
        );
        assert!(file().contains("\"cid\""));
        assert_eq!(kc.items.borrow().len(), 1);
        let again = load_auth_in(&dir, Some(&kc), true).unwrap();
        assert_eq!(again.access_token, "at");
        assert_eq!(again.oauth_client.unwrap().secret, "cs");
        // Saved again (a renewal): the new entry, and only it, is left.
        cfg.jsessionid = "js2".into();
        save_auth_in(&dir, &cfg, Some(&kc), true).unwrap();
        assert_eq!(kc.items.borrow().len(), 1);
        assert_eq!(
            load_auth_in(&dir, Some(&kc), true).unwrap().jsessionid,
            "js2"
        );
        // No keychain to read it from: an error that says what to do.
        let e = load_auth_in(&dir, None, true).unwrap_err().to_string();
        assert!(e.contains("O2CLOUD_KEYCHAIN=0"), "{e}");
        // Another run holds the lock: it stays where it is for now.
        let lock = AuthLock::acquire_at(
            dir.join("auth.lock"),
            std::time::Duration::ZERO,
            std::time::Duration::from_secs(90),
        );
        assert_eq!(
            load_auth_in(&dir, Some(&kc), false).unwrap().jsessionid,
            "js2"
        );
        assert!(!file().contains("\"js2\""));
        drop(lock);
        // O2CLOUD_KEYCHAIN=0: back into the file, and out of the keychain.
        let back = load_auth_in(&dir, Some(&kc), false).unwrap();
        assert_eq!(back.jsessionid, "js2");
        assert!(file().contains("\"js2\""));
        assert!(kc.items.borrow().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_a_renewal_between_the_file_and_the_keychain() {
        use crate::secrets::tests::Memory;
        use crate::secrets::SecretStore;
        /// Another run renews the session just as this one reads it.
        struct Racing<'a> {
            kc: Memory,
            dir: &'a std::path::Path,
            renewed: AuthConfig,
            once: std::cell::Cell<bool>,
        }
        impl SecretStore for Racing<'_> {
            fn get(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
                if !self.once.replace(true) {
                    save_auth_in(self.dir, &self.renewed, Some(&self.kc), true).unwrap();
                }
                self.kc.get(key)
            }
            fn set(&self, key: &str, value: &[u8]) -> Result<(), String> {
                self.kc.set(key, value)
            }
            fn delete(&self, key: &str) -> Result<(), String> {
                self.kc.delete(key)
            }
        }
        let dir = std::env::temp_dir().join(format!("o2cli-race-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg = config_with_access_token("at");
        let mut renewed = cfg.clone();
        renewed.jsessionid = "renewed".into();
        let store = Racing {
            kc: Memory::default(),
            dir: &dir,
            renewed,
            once: Default::default(),
        };
        save_auth_in(&dir, &cfg, Some(&store.kc), true).unwrap();
        let read = load_auth_in(&dir, Some(&store), true).unwrap();
        assert_eq!(read.jsessionid, "renewed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_a_keychain_that_refuses() {
        use crate::secrets::tests::Memory;
        let dir = std::env::temp_dir().join(format!("o2cli-kcr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = || std::fs::read_to_string(dir.join("auth.json")).unwrap();
        let cfg = config_with_access_token("at");
        let refusing = Memory {
            fail_after: Some(0),
            ..Default::default()
        };
        // All in the file, noted, and not tried again on each read.
        save_auth_in(&dir, &cfg, Some(&refusing), true).unwrap();
        assert!(file().contains("\"vk\"") && file().contains("keychain_refused"));
        let kc = Memory::default();
        assert_eq!(
            load_auth_in(&dir, Some(&kc), true).unwrap().validationkey,
            "vk"
        );
        assert!(kc.items.borrow().is_empty());
        // The next save tries again.
        save_auth_in(&dir, &cfg, Some(&kc), true).unwrap();
        assert!(!file().contains("keychain_refused") && !file().contains("\"vk\""));
        // A file that can't be written: the new entry goes, the old stays.
        let before = kc.items.borrow().clone();
        // (a folder that is a file).
        let not_a_dir = dir.join("auth.json");
        assert!(save_auth_in(&not_a_dir, &cfg, Some(&kc), true).is_err());
        assert_eq!(*kc.items.borrow(), before);
        assert_eq!(
            load_auth_in(&dir, Some(&kc), true).unwrap().validationkey,
            "vk"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_oauth_client_stored_and_redacted() {
        let mut cfg = config_with_access_token("");
        // Files written before the field existed still load.
        let old: AuthConfig = serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert!(old.oauth_client.is_none());
        assert!(!serde_json::to_string(&cfg)
            .unwrap()
            .contains("oauth_client"));

        cfg.oauth_client = Some(OAuthClient {
            id: "the-id".into(),
            secret: "the-secret".into(),
        });
        let back: AuthConfig = serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(back.oauth_client, cfg.oauth_client);
        assert!(!format!("{:?}", cfg).contains("the-secret"));
    }

    #[test]
    fn test_extract_pat_token_valid_padded() {
        use base64::Engine;
        let json = r#"{"data":{"accesstoken":"pat=abc123"}}"#;
        let b64 = base64::engine::general_purpose::STANDARD.encode(json.as_bytes());
        let cfg = config_with_access_token(&b64);
        assert_eq!(cfg.extract_pat_token(), "pat=abc123");
    }

    #[test]
    fn test_extract_pat_token_valid_no_padding() {
        use base64::Engine;
        let json = r#"{"data":{"accesstoken":"pat=abc123"}}"#;
        let unpadded = base64::engine::general_purpose::STANDARD_NO_PAD.encode(json.as_bytes());
        assert!(!unpadded.contains('=')); // sanity: genuinely no padding
        let cfg = config_with_access_token(&unpadded);
        assert_eq!(cfg.extract_pat_token(), "pat=abc123");
    }

    #[test]
    fn test_extract_pat_token_fallback_on_garbage() {
        let cfg = config_with_access_token("not-valid-base64-json!!!");
        assert_eq!(cfg.extract_pat_token(), "not-valid-base64-json!!!");
    }
}
