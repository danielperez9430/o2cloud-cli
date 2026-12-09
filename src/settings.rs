//! `config.toml`: defaults for options, for every run or for a profile.
//!
//! ```toml
//! jobs = 6                # -j, for uploads and downloads
//! bwlimit = "10M"         # --bwlimit
//! on_conflict = "skip"    # --on-conflict
//! service = "o2"          # --service: o2 or movistar
//!
//! [profiles.work]         # with --profile work (or O2CLOUD_PROFILE=work)
//! bwlimit = "2M"
//! ```
//!
//! An option given on the command line wins over the profile's, and the
//! profile's over the ones at the top.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::Deserialize;

use crate::error::O2Error;
use crate::ops::OnConflict;

/// The defaults in effect.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Settings {
    pub jobs: Option<u16>,
    /// Bytes a second; 0 for no limit.
    pub bwlimit: Option<u64>,
    pub on_conflict: Option<OnConflict>,
    pub service: Option<crate::service::Service>,
}

/// A table of the file, as written.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Table {
    jobs: Option<u16>,
    bwlimit: Option<toml::Value>,
    on_conflict: Option<String>,
    service: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(flatten)]
    top: Table,
    #[serde(default)]
    profiles: BTreeMap<String, Table>,
}

static CURRENT: OnceLock<Settings> = OnceLock::new();

/// The defaults of this run (none until `load`).
pub fn get() -> Settings {
    CURRENT.get().cloned().unwrap_or_default()
}

/// Read `config.toml` (if there is one) for `profile`, for the rest of the
/// run.
pub fn load(profile: Option<&str>) -> Result<(), O2Error> {
    let Some(path) = crate::config::settings_file() else {
        return Ok(());
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            return Err(O2Error::Config(format!(
                "couldn't read {}: {}",
                path.display(),
                e
            )))
        }
    };
    let settings = parse(&text, profile)
        .map_err(|e| O2Error::Invalid(format!("{}: {}", path.display(), e)))?;
    let _ = CURRENT.set(settings);
    Ok(())
}

/// `text` (a `config.toml`) for `profile`.
fn parse(text: &str, profile: Option<&str>) -> Result<Settings, String> {
    let file: File = toml::from_str(text).map_err(|e| e.message().to_string())?;
    let mut out = table(&file.top).map_err(|e| e.to_string())?;
    if let Some(name) = profile {
        if let Some(t) = file.profiles.get(name) {
            let p = table(t).map_err(|e| format!("[profiles.{}]: {}", name, e))?;
            out = Settings {
                jobs: p.jobs.or(out.jobs),
                bwlimit: p.bwlimit.or(out.bwlimit),
                on_conflict: p.on_conflict.or(out.on_conflict),
                service: p.service.or(out.service),
            };
        }
    }
    Ok(out)
}

fn table(t: &Table) -> Result<Settings, String> {
    if let Some(j) = t.jobs {
        if !(1..=8).contains(&j) {
            return Err(format!("jobs = {}: it goes from 1 to 8", j));
        }
    }
    let bwlimit = match &t.bwlimit {
        None => None,
        Some(toml::Value::String(s)) => Some(s.clone()),
        Some(toml::Value::Integer(n)) => Some(n.to_string()),
        Some(other) => return Err(format!("bwlimit = {}: write it as \"10M\"", other)),
    }
    .map(|s| crate::throttle::parse_rate(&s).map_err(|e| format!("bwlimit: {}", e)))
    .transpose()?;
    let on_conflict = t
        .on_conflict
        .as_deref()
        .map(|s| {
            <OnConflict as clap::ValueEnum>::from_str(s, true).map_err(|_| {
                format!(
                    "on_conflict = \"{}\": it is one of ask, skip, overwrite, fail, duplicate",
                    s
                )
            })
        })
        .transpose()?;
    let service = t
        .service
        .as_deref()
        .map(crate::service::parse)
        .transpose()?;
    Ok(Settings {
        jobs: t.jobs,
        bwlimit,
        on_conflict,
        service,
    })
}

/// Whether `name` can name a profile: letters, digits, `-` and `_`, up to
/// 32 (it names a folder, and the keychain's entries).
pub fn valid_profile(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = r#"
        jobs = 6
        bwlimit = "10M"
        on_conflict = "skip"

        [profiles.work]
        bwlimit = "2M"
        on_conflict = "Overwrite"

        [profiles.slow]
        jobs = 1
        bwlimit = 0

        [profiles.movistar]
        service = "movistar"
    "#;

    #[test]
    fn test_parse() {
        let top = parse(FILE, None).unwrap();
        assert_eq!(top.jobs, Some(6));
        assert_eq!(top.bwlimit, Some(10 * 1024 * 1024));
        assert_eq!(top.on_conflict, Some(OnConflict::Skip));
        // A profile's own win; the rest come from the top.
        let work = parse(FILE, Some("work")).unwrap();
        assert_eq!(work.jobs, Some(6));
        assert_eq!(work.bwlimit, Some(2 * 1024 * 1024));
        assert_eq!(work.on_conflict, Some(OnConflict::Overwrite));
        let slow = parse(FILE, Some("slow")).unwrap();
        assert_eq!((slow.jobs, slow.bwlimit), (Some(1), Some(0)));
        // The service: by profile, none at the top (as given, or the session's).
        assert_eq!(top.service, None);
        assert_eq!(
            parse(FILE, Some("movistar")).unwrap().service,
            Some(crate::service::Service::Movistar)
        );
        assert_eq!(
            parse("service = \"o2\"", Some("p")).unwrap().service,
            Some(crate::service::Service::O2)
        );
        // A profile not in the file: the top's.
        assert_eq!(parse(FILE, Some("other")).unwrap(), top);
        assert_eq!(parse("", None).unwrap(), Settings::default());
    }

    #[test]
    fn test_parse_errors() {
        let err = |t: &str| parse(t, Some("p")).unwrap_err();
        assert!(err("job = 3").contains("job"), "{}", err("job = 3"));
        assert!(err("jobs = 9").contains("1 to 8"));
        assert!(err("jobs = 0").contains("1 to 8"));
        assert!(err("bwlimit = \"fast\"").contains("bwlimit"));
        assert!(err("bwlimit = 1.5").contains("\"10M\""));
        assert!(err("on_conflict = \"maybe\"").contains("one of"));
        assert!(err("service = \"vodafone\"").contains("o2 or movistar"));
        assert!(err("[profiles.p]\njobs = 20").contains("[profiles.p]"));
        assert!(err("[profiles.p]\nnope = 1").contains("nope"));
    }

    #[test]
    fn test_valid_profile() {
        for ok in ["work", "a", "my_acct-2"] {
            assert!(valid_profile(ok), "{ok}");
        }
        for bad in ["", "../x", "a b", "a/b", "é", &"x".repeat(33)] {
            assert!(!valid_profile(bad), "{bad}");
        }
    }
}
