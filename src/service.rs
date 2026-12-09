//! Which of Telefónica's clouds a run talks to: O2 Cloud (the default) or
//! Movistar Cloud. Both are the same platform (Funambol OneMediaHub, the
//! same SAPI) on their own hosts, with their own accounts, and both log in
//! through Telefónica's `apiseg.telefonica.es`, each on its own page.
//!
//! The service is chosen with `--service` (or `O2CLOUD_SERVICE`), or with
//! `service = "movistar"` in config.toml (at the top or in a profile); if
//! none says, it is the one the stored session was made for. A session is
//! never sent to the other service: a run for one with a session of the
//! other is told to log in.

use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use serde::{Deserialize, Serialize};

use crate::error::O2Error;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Service {
    /// O2 Cloud (cloud.o2online.es)
    #[default]
    O2,
    /// Movistar Cloud (micloud.movistar.es); experimental
    Movistar,
}

impl Service {
    /// The service's name, as its users know it.
    pub fn name(self) -> &'static str {
        match self {
            Service::O2 => "O2 Cloud",
            Service::Movistar => "Movistar Cloud",
        }
    }

    /// The word for `--service` and config.toml.
    pub fn id(self) -> &'static str {
        match self {
            Service::O2 => "o2",
            Service::Movistar => "movistar",
        }
    }

    pub fn is_o2(&self) -> bool {
        *self == Service::O2
    }

    /// The website and SAPI.
    pub fn base_url(self) -> &'static str {
        match self {
            Service::O2 => "https://cloud.o2online.es",
            Service::Movistar => "https://micloud.movistar.es",
        }
    }

    /// The host for uploads.
    pub fn upload_url(self) -> &'static str {
        match self {
            Service::O2 => "https://upload.cloud.o2online.es",
            Service::Movistar => "https://upload.micloud.movistar.es",
        }
    }

    /// Telefónica's login page, where its login sends the browser.
    pub fn login_page(self) -> &'static str {
        match self {
            Service::O2 => "https://t3.o2online.es/",
            Service::Movistar => "https://t3.movistar.es/",
        }
    }

    /// Where Telefónica sends the browser back after the login, with
    /// `code` and `state` (or `error`).
    pub fn login_redirect_url(self) -> &'static str {
        match self {
            Service::O2 => "https://cloud.o2online.es/sapi/login/oauth",
            Service::Movistar => "https://micloud.movistar.es/sapi/login/oauth",
        }
    }

    /// Where the service sends the browser when the login fails.
    pub fn login_error_url(self) -> &'static str {
        match self {
            Service::O2 => "https://cloud.o2online.es/ui/html/oauth.html",
            Service::Movistar => "https://micloud.movistar.es/ui/html/oauth.html",
        }
    }
}

/// The service of this run (`Service` as a number).
static CURRENT: AtomicU8 = AtomicU8::new(0);
/// Whether it was chosen (`--service`, `O2CLOUD_SERVICE`, config.toml),
/// rather than taken from the session.
static CHOSEN: AtomicBool = AtomicBool::new(false);

fn from_u8(n: u8) -> Service {
    match n {
        1 => Service::Movistar,
        _ => Service::O2,
    }
}

fn to_u8(s: Service) -> u8 {
    match s {
        Service::O2 => 0,
        Service::Movistar => 1,
    }
}

/// The service this run talks to.
pub fn current() -> Service {
    from_u8(CURRENT.load(Ordering::Relaxed))
}

/// Its name, for messages: "O2 Cloud" or "Movistar Cloud".
pub fn name() -> &'static str {
    current().name()
}

/// The service chosen for this run (`--service`, `O2CLOUD_SERVICE`,
/// config.toml), if one was.
pub fn chosen() -> Option<Service> {
    CHOSEN.load(Ordering::Relaxed).then(current)
}

/// The service chosen for this run, before any session is read.
pub fn choose(service: Service) {
    CURRENT.store(to_u8(service), Ordering::Relaxed);
    CHOSEN.store(true, Ordering::Relaxed);
}

/// A stored session, made for `session`: with no service chosen, the run
/// is for that one; with another one chosen, the session isn't used.
pub fn adopt(session: Service) -> Result<(), O2Error> {
    if !CHOSEN.load(Ordering::Relaxed) {
        CURRENT.store(to_u8(session), Ordering::Relaxed);
        return Ok(());
    }
    check(current(), session)
}

/// A session of `session` for a run for `run`.
fn check(run: Service, session: Service) -> Result<(), O2Error> {
    if run == session {
        return Ok(());
    }
    Err(O2Error::Auth(format!(
        "the session is for {}, and this run is for {}: log in to {} with \
         `o2cloud --service {} login` (with --profile, each account keeps its own session)",
        session.name(),
        run.name(),
        run.name(),
        run.id()
    )))
}

/// `service = "..."` of config.toml.
pub fn parse(s: &str) -> Result<Service, String> {
    <Service as clap::ValueEnum>::from_str(s, true)
        .map_err(|_| format!("service = \"{}\": it is o2 or movistar", s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_service_has_its_own_hosts() {
        for s in [Service::O2, Service::Movistar] {
            let host = url::Url::parse(s.base_url()).unwrap();
            let host = host.host_str().unwrap();
            for u in [s.upload_url(), s.login_redirect_url(), s.login_error_url()] {
                let h = url::Url::parse(u).unwrap();
                assert!(h.host_str().unwrap().ends_with(host), "{u}");
            }
        }
        assert_eq!(Service::O2.base_url(), "https://cloud.o2online.es");
        assert_eq!(Service::Movistar.base_url(), "https://micloud.movistar.es");
        assert_eq!(
            Service::Movistar.upload_url(),
            "https://upload.micloud.movistar.es"
        );
        assert_eq!(Service::Movistar.login_page(), "https://t3.movistar.es/");
    }

    #[test]
    fn a_session_is_only_for_its_service() {
        assert!(check(Service::O2, Service::O2).is_ok());
        assert!(check(Service::Movistar, Service::Movistar).is_ok());
        let e = check(Service::Movistar, Service::O2)
            .unwrap_err()
            .to_string();
        assert!(e.contains("the session is for O2 Cloud"), "{e}");
        assert!(e.contains("o2cloud --service movistar login"), "{e}");
        let e = check(Service::O2, Service::Movistar)
            .unwrap_err()
            .to_string();
        assert!(e.contains("--service o2"), "{e}");
    }

    #[test]
    fn parses_the_config_word() {
        assert_eq!(parse("movistar"), Ok(Service::Movistar));
        assert_eq!(parse("O2"), Ok(Service::O2));
        assert!(parse("vodafone").unwrap_err().contains("o2 or movistar"));
    }

    #[test]
    fn sessions_are_o2_unless_they_say() {
        #[derive(Deserialize)]
        struct S {
            #[serde(default)]
            service: Service,
        }
        let s: S = serde_json::from_str("{}").unwrap();
        assert_eq!(s.service, Service::O2);
        let s: S = serde_json::from_str(r#"{"service":"movistar"}"#).unwrap();
        assert_eq!(s.service, Service::Movistar);
    }
}
