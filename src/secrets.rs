//! Where the session's secrets are kept: the system's keychain (macOS
//! Keychain, Windows Credential Manager, the Secret Service on Linux),
//! with `auth.json` holding the rest and naming the keychain entry that
//! has them; or, where there is no keychain (a NAS, a server, a build
//! without the `keychain` feature, `O2CLOUD_KEYCHAIN=0`), all of it in
//! `auth.json`, readable only by the user, as before 2.0.
//!
//! The secrets go together, as one entry (in parts of at most 2,000
//! bytes on Windows, whose entries are small), under a name new each time
//! they are saved: the new entry is written, then `auth.json` naming it,
//! and only then is the old entry deleted. A run that stops anywhere in
//! between leaves `auth.json` naming an entry that is whole, and a run
//! reading meanwhile gets the old session or the new one, never half of
//! each. The entry repeats its name inside, so a file and an entry that
//! don't belong together (another account's, a file from a backup) are
//! told apart.

use serde_json::Value;

/// A place for secrets, by name.
pub trait SecretStore {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, String>;
    fn set(&self, key: &str, value: &[u8]) -> Result<(), String>;
    fn delete(&self, key: &str) -> Result<(), String>;
}

/// The session's secrets: their paths in `auth.json`.
const SECRETS: [&[&str]; 5] = [
    &["validationkey"],
    &["jsessionid"],
    &["access_token"],
    &["encryption-token"],
    &["oauth_client", "secret"],
];

/// The most bytes in one entry: Windows takes 2,560.
const PART: usize = if cfg!(windows) { 2000 } else { 1 << 20 };

/// The keychain's service name; each entry is an account in it.
#[cfg(feature = "keychain")]
const SERVICE: &str = "o2cloud-cli";

fn slot<'a>(v: &'a mut Value, path: &[&str]) -> Option<&'a mut Value> {
    let mut cur = v;
    for k in path {
        cur = cur.get_mut(*k)?;
    }
    Some(cur)
}

/// A name no other save uses.
fn new_name() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos()),
    );
    h.write_u32(std::process::id());
    format!("{:016x}", h.finish())
}

/// The keychain entry of part `i` of the session saved as `name`.
fn part_key(name: &str, i: usize) -> String {
    format!("session-{}.{}", name, i)
}

/// Where `file` (`auth.json` as read) says its secrets are: the entry's
/// name and its number of parts.
fn entry_of(file: &Value) -> Option<(String, usize)> {
    let k = file.get("keychain")?;
    Some((
        k.get("entry")?.as_str()?.to_string(),
        k.get("parts")?.as_u64()? as usize,
    ))
}

/// `auth` (the session as `auth.json` has it) with its secrets put into a
/// new entry of `store`, for the file. `Err` if they couldn't all be
/// stored (then nothing new is left there).
pub fn stow(auth: &Value, store: &dyn SecretStore) -> Result<Value, String> {
    stow_in_parts(auth, store, PART)
}

/// `stow`, in entries of at most `part` bytes.
fn stow_in_parts(auth: &Value, store: &dyn SecretStore, part: usize) -> Result<Value, String> {
    let mut out = auth.clone();
    let name = new_name();
    let mut secrets = serde_json::Map::new();
    secrets.insert("entry".into(), name.clone().into());
    for path in SECRETS {
        if let Some(v) = slot(&mut out, path) {
            if v.as_str().is_some_and(|s| !s.is_empty()) {
                secrets.insert(path.join("."), v.take());
            }
            *v = Value::String(String::new());
        }
    }
    let bytes = Value::Object(secrets).to_string().into_bytes();
    let parts: Vec<&[u8]> = bytes.chunks(part).collect();
    for (i, part) in parts.iter().enumerate() {
        if let Err(e) = store.set(&part_key(&name, i), part) {
            for j in 0..i {
                let _ = store.delete(&part_key(&name, j));
            }
            return Err(e);
        }
    }
    out["keychain"] = serde_json::json!({ "entry": name, "parts": parts.len() });
    if let Some(map) = out.as_object_mut() {
        map.remove("keychain_refused");
    }
    Ok(out)
}

/// `file` (`auth.json` as read) with its secrets back from `store`, if it
/// says they are there. `Err` says why they couldn't be read.
pub fn fetch(file: &Value, store: Option<&dyn SecretStore>) -> Result<Value, String> {
    let Some((name, parts)) = entry_of(file) else {
        return Ok(file.clone());
    };
    let store = store.ok_or("there is no keychain to read it from here")?;
    let mut bytes = Vec::new();
    for i in 0..parts {
        match store.get(&part_key(&name, i))? {
            Some(part) => bytes.extend(part),
            None => return Err("the keychain no longer has it".into()),
        }
    }
    let secrets: Value = serde_json::from_slice(&bytes)
        .map_err(|_| "what the keychain has for it isn't readable".to_string())?;
    if secrets.get("entry").and_then(Value::as_str) != Some(name.as_str()) {
        return Err("what the keychain has for it is another session's".into());
    }
    let mut out = file.clone();
    for path in SECRETS {
        if let (Some(v), Some(value)) = (slot(&mut out, path), secrets.get(path.join("."))) {
            *v = value.clone();
        }
    }
    if let Some(map) = out.as_object_mut() {
        map.remove("keychain");
    }
    Ok(out)
}

/// Delete from `store` the entry `file` (`auth.json` as it was) names.
pub fn drop_entry(file: &Value, store: &dyn SecretStore) -> Result<(), String> {
    let Some((name, parts)) = entry_of(file) else {
        return Ok(());
    };
    let mut result = Ok(());
    for i in 0..parts {
        if let Err(e) = store.delete(&part_key(&name, i)) {
            result = Err(e);
        }
    }
    result
}

/// Whether `file` (`auth.json` as read) keeps the secrets in the keychain.
pub fn in_keychain(file: &Value) -> bool {
    entry_of(file).is_some()
}

/// `file` with a note that the keychain refused the session: it isn't
/// tried again until the next save (a login or a renewal).
pub fn refused(mut file: Value) -> Value {
    file["keychain_refused"] = Value::Bool(true);
    file
}

/// Whether the keychain refused the session `file` has.
pub fn was_refused(file: &Value) -> bool {
    file.get("keychain_refused") == Some(&Value::Bool(true))
}

/// The system's keychain, if there is one here that answers. Never in a
/// test run; in a debug build, only with `O2CLOUD_KEYCHAIN=1`, so trying
/// out a build from source doesn't move the real session around.
pub fn system() -> Option<Box<dyn SecretStore>> {
    if cfg!(test)
        || crate::testing::active()
        || crate::testing::config_dir() != dirs::config_dir()
        || (cfg!(debug_assertions) && !std::env::var("O2CLOUD_KEYCHAIN").is_ok_and(|v| v == "1"))
    {
        return None;
    }
    system_store()
}

/// Whether a session is to be kept in the keychain, where there is one:
/// unless `O2CLOUD_KEYCHAIN=0`.
pub fn wanted() -> bool {
    !std::env::var("O2CLOUD_KEYCHAIN").is_ok_and(|v| v == "0")
}

#[cfg(feature = "keychain")]
fn system_store() -> Option<Box<dyn SecretStore>> {
    match keyring::Entry::store_status() {
        Ok(()) => Some(Box::new(Keychain(SERVICE))),
        Err(e) => {
            crate::log::info(
                "keychain",
                "not available",
                serde_json::json!({ "why": e.to_string() }),
            );
            None
        }
    }
}

#[cfg(not(feature = "keychain"))]
fn system_store() -> Option<Box<dyn SecretStore>> {
    None
}

/// The system's keychain, through `keyring`, under a service name.
#[cfg(feature = "keychain")]
struct Keychain(&'static str);

#[cfg(feature = "keychain")]
impl Keychain {
    /// Its entry for `key`, in this profile's scope.
    fn entry(&self, key: &str) -> Result<keyring::Entry, String> {
        keyring::Entry::new(self.0, &account(key)).map_err(|e| e.to_string())
    }
}

/// The keychain account of `key`: with the profile's name, for any but
/// the default one.
#[cfg_attr(not(feature = "keychain"), allow(dead_code))]
fn account(key: &str) -> String {
    match crate::config::profile() {
        Some(profile) => format!("{}:{}", profile, key),
        None => key.to_string(),
    }
}

#[cfg(feature = "keychain")]
impl SecretStore for Keychain {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
        match self.entry(key)?.get_secret() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }
    fn set(&self, key: &str, value: &[u8]) -> Result<(), String> {
        self.entry(key)?
            .set_secret(value)
            .map_err(|e| e.to_string())
    }
    fn delete(&self, key: &str) -> Result<(), String> {
        match self.entry(key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    /// A keychain in memory; `fail_after` makes storing fail once it has
    /// that many entries.
    #[derive(Default)]
    pub struct Memory {
        pub items: RefCell<HashMap<String, Vec<u8>>>,
        pub fail_after: Option<usize>,
    }

    impl SecretStore for Memory {
        fn get(&self, key: &str) -> Result<Option<Vec<u8>>, String> {
            Ok(self.items.borrow().get(key).cloned())
        }
        fn set(&self, key: &str, value: &[u8]) -> Result<(), String> {
            if self
                .fail_after
                .is_some_and(|n| self.items.borrow().len() >= n)
            {
                return Err("too big".into());
            }
            self.items.borrow_mut().insert(key.into(), value.into());
            Ok(())
        }
        fn delete(&self, key: &str) -> Result<(), String> {
            self.items.borrow_mut().remove(key);
            Ok(())
        }
    }

    fn session() -> Value {
        serde_json::json!({
            "validationkey": "vk", "jsessionid": "js", "access_token": "at",
            "encryption-token": "", "msisdn": "600000000", "platform": "ios",
            "oauth_client": {"id": "cid", "secret": "cs"}
        })
    }

    #[test]
    fn test_stow_and_fetch() {
        let store = Memory::default();
        let file = stow(&session(), &store).unwrap();
        // The file has no secret, and says where they are.
        let text = file.to_string();
        for secret in ["\"vk\"", "\"js\"", "\"at\"", "\"cs\""] {
            assert!(!text.contains(secret), "{text}");
        }
        assert!(in_keychain(&file));
        assert_eq!(file["oauth_client"]["id"], "cid");
        assert_eq!(file["msisdn"], "600000000");
        // One entry, on all but Windows.
        assert_eq!(store.items.borrow().len(), 1);
        // Back as it was.
        assert_eq!(fetch(&file, Some(&store)).unwrap(), session());
        // An old file: as it is.
        assert_eq!(fetch(&session(), None).unwrap(), session());
        // In the keychain, with none here: an error.
        assert!(fetch(&file, None).is_err());
        // Saved again: a new entry; the file names which.
        let second = stow(&session(), &store).unwrap();
        assert_ne!(second["keychain"]["entry"], file["keychain"]["entry"]);
        assert_eq!(store.items.borrow().len(), 2);
        drop_entry(&file, &store).unwrap();
        assert_eq!(fetch(&second, Some(&store)).unwrap(), session());
        assert!(fetch(&file, Some(&store))
            .unwrap_err()
            .contains("no longer"));
    }

    #[test]
    fn test_an_entry_that_isnt_the_files() {
        let store = Memory::default();
        let file = stow(&session(), &store).unwrap();
        let other = stow(&session(), &store).unwrap();
        // The file names one entry; it holds the other's.
        let (a, b) = (
            part_key(file["keychain"]["entry"].as_str().unwrap(), 0),
            part_key(other["keychain"]["entry"].as_str().unwrap(), 0),
        );
        let theirs = store.items.borrow()[&b].clone();
        store.items.borrow_mut().insert(a, theirs);
        assert!(fetch(&file, Some(&store))
            .unwrap_err()
            .contains("another session"));
    }

    #[test]
    fn test_in_parts() {
        // A long token, in several entries where they are small.
        let mut big = session();
        big["access_token"] = "t".repeat(5000).into();
        let store = Memory::default();
        let file = stow(&big, &store).unwrap();
        let parts = file["keychain"]["parts"].as_u64().unwrap() as usize;
        assert_eq!(parts, store.items.borrow().len());
        assert_eq!(parts > 1, cfg!(windows));
        assert_eq!(fetch(&file, Some(&store)).unwrap(), big);
        // A part missing: not half a session.
        let name = file["keychain"]["entry"].as_str().unwrap();
        store.items.borrow_mut().remove(&part_key(name, parts - 1));
        assert!(fetch(&file, Some(&store)).is_err());
    }

    #[test]
    fn test_stow_fails() {
        let store = Memory {
            fail_after: Some(0),
            ..Default::default()
        };
        assert!(stow(&session(), &store).is_err());
        assert!(store.items.borrow().is_empty());
        // Halfway through its parts: those written go too.
        let store = Memory {
            fail_after: Some(2),
            ..Default::default()
        };
        assert!(stow_in_parts(&session(), &store, 10).is_err());
        assert!(store.items.borrow().is_empty());
        // In small parts, whole: read back the same.
        let store = Memory::default();
        let file = stow_in_parts(&session(), &store, 10).unwrap();
        assert!(store.items.borrow().len() > 3);
        assert_eq!(fetch(&file, Some(&store)).unwrap(), session());
    }

    /// The real keychain, under a service of its own (never the session's):
    /// `cargo test -- --ignored keychain`.
    #[cfg(feature = "keychain")]
    #[test]
    #[ignore]
    fn test_the_system_keychain() {
        keyring::Entry::store_status().as_ref().unwrap();
        let store = Keychain("o2cloud-cli-test");
        let file = stow(&session(), &store).unwrap();
        assert_eq!(fetch(&file, Some(&store)).unwrap(), session());
        drop_entry(&file, &store).unwrap();
        assert!(fetch(&file, Some(&store)).is_err());
    }

    #[test]
    fn test_a_web_session() {
        // No OAuth client: nothing to store for it, and it comes back so.
        let mut web = session();
        web.as_object_mut().unwrap().remove("oauth_client");
        let store = Memory::default();
        let file = stow(&web, &store).unwrap();
        assert!(file.get("oauth_client").is_none());
        assert_eq!(fetch(&file, Some(&store)).unwrap(), web);
    }
}
