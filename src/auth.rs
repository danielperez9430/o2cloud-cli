use crate::api::O2Client;
use crate::config::{self, AuthConfig};
use crate::error::O2Error;
use crate::webview;

/// Run the full login flow and persist tokens to disk.
///
/// This follows the O2 Cloud web client's OAuth2 login (PKCE handled by
/// the O2 Cloud server, so no client secret is involved):
///
/// 1. Initialise a session (`JSESSIONID` cookie)
/// 2. Ask O2 Cloud to start the login → Telefónica authorization URL
/// 3. Open WebView → user enters phone number + SMS code → intercept the
///    redirect back to O2 Cloud carrying the OAuth2 code + state
/// 4. Hand the code to O2 Cloud in the same session → `JSESSIONID` and
///    `validationKey` cookies
/// 5. Save tokens: in the system's keychain, the rest in `auth.json`
pub async fn login() -> Result<AuthConfig, O2Error> {
    let client = O2Client::new("")?;

    // Step 1 – Initialise session (the PKCE state is bound to it)
    eprintln!("→ Initialising session...");
    client.init_session().await?;

    // Step 2 – Start the OAuth login
    eprintln!("→ Starting login...");
    let authorize_url = client.start_oauth_login().await?;

    // Step 3 – WebView OAuth2 (must run on main thread for macOS/Cocoa)
    let service = crate::service::current();
    eprintln!(
        "→ Opening login window for {} (web login: the session ends after a while without \
         use; log in there as on its website)...",
        service.name()
    );
    let title = format!("{} — Iniciar sesión (web)", service.name());
    let (code, state) = webview::intercept_oauth_code_sync(&authorize_url, &title)?;
    eprintln!("✓ Authorization code received");

    // Step 4 – Complete the login
    eprintln!("→ Logging in...");
    let session = client.complete_oauth_login(&code, &state).await?;

    let mut config = AuthConfig {
        validationkey: session.validationkey,
        jsessionid: session.jsessionid,
        access_token: String::new(),
        encryption_token: String::new(),
        msisdn: String::new(),
        platform: "web".into(),
        device_id: client.device_id().to_string(),
        logged_in_at: config::now_unix(),
        oauth_client: None,
        service: crate::service::current(),
    };
    // Only used for display, so a failure here doesn't fail the login.
    if let Ok(Some(msisdn)) = client.get_profile_msisdn(&config).await {
        config.msisdn = msisdn;
    }

    config::save_login(&config)?;
    eprintln!("✓ Login successful — tokens saved");

    Ok(config)
}

/// Log in with the `JSESSIONID` and `validationkey` cookies of a browser
/// session, for machines where the login window can't open (a server or
/// an SSH session with no graphical display). The cookies are checked against the service
/// before they are saved.
pub async fn login_manual(jsessionid: &str, validationkey: &str) -> Result<AuthConfig, O2Error> {
    let jsessionid = clean_cookie_value("--jsessionid", jsessionid)?;
    let validationkey = clean_cookie_value("--validationkey", validationkey)?;
    let client = O2Client::new("")?;

    let mut config = AuthConfig {
        validationkey,
        jsessionid,
        access_token: String::new(),
        encryption_token: String::new(),
        msisdn: String::new(),
        platform: "web".into(),
        device_id: client.device_id().to_string(),
        logged_in_at: config::now_unix(),
        oauth_client: None,
        service: crate::service::current(),
    };

    eprintln!("→ Checking session...");
    if !client.accepts_session(&config).await? {
        return Err(O2Error::Auth(format!(
            "{} rejected the session cookies; copy fresh JSESSIONID and validationkey \
             values from a logged-in browser",
            crate::service::current().name()
        )));
    }
    // Only used for display, so a failure here doesn't fail the login.
    if let Ok(Some(msisdn)) = client.get_profile_msisdn(&config).await {
        config.msisdn = msisdn;
    }

    config::save_login(&config)?;
    eprintln!("✓ Login successful — tokens saved");

    Ok(config)
}

/// Log in with the mobile app's OAuth flow, using a `client_id`/
/// `client_secret` the user supplies (the official mobile client's
/// credentials). Unlike the web login, this stores a refresh token, so
/// the session renews itself later without a new SMS code.
///
/// The login window is still shown (phone number + SMS); the difference
/// is that the token exchange happens client-side and yields a renewable
/// token.
pub async fn login_native(client_id: &str, client_secret: &str) -> Result<AuthConfig, O2Error> {
    // Both O2 Cloud and Movistar Cloud have a mobile-app OAuth login, each
    // with its own client and Telefónica endpoints (`service::oidc_*`).
    let service = crate::service::current();
    // The native flow identifies as the mobile app, so it uses an
    // app-style `ipad-omh-…` device ID (not the web client's `web-…`).
    let client = O2Client::new(&crate::api::generate_native_device_id())?;

    // Build the Telefónica authorization URL (PKCE for both services) and
    // open the login window to intercept the code.
    let (authorize_url, verifier, state) = client.build_oidc_authorize_url(client_id)?;
    eprintln!(
        "→ Opening login window (app login: the session renews itself without SMS; \
         enter your phone number there)..."
    );
    let title = format!("{} — Iniciar sesión (app)", service.name());
    let (code, got_state) = webview::intercept_oauth_code_sync(&authorize_url, &title)?;
    // The `state` guards against a response from another flow (CSRF): it
    // must come back unchanged.
    if got_state != state {
        return Err(O2Error::Auth(
            "the login response's state didn't match the request; try again".into(),
        ));
    }
    eprintln!("✓ Authorization code received");

    eprintln!("→ Exchanging token and logging in...");
    let session = client
        .login_native(&code, &verifier, client_id, client_secret)
        .await?;

    let mut config = AuthConfig {
        validationkey: session.validationkey,
        jsessionid: session.jsessionid,
        access_token: session.access_token,
        encryption_token: session.encryption_token,
        msisdn: String::new(),
        platform: "ios".into(),
        device_id: client.device_id().to_string(),
        logged_in_at: config::now_unix(),
        oauth_client: Some(config::OAuthClient {
            id: client_id.to_string(),
            secret: client_secret.to_string(),
        }),
        service: crate::service::current(),
    };
    // Only used for display, so a failure here doesn't fail the login.
    if let Ok(Some(msisdn)) = client.get_profile_msisdn(&config).await {
        config.msisdn = msisdn;
    }

    config::save_login(&config)?;
    eprintln!("✓ Login successful — tokens saved (session renews without SMS)");

    Ok(config)
}

/// Cookie values never contain whitespace, so drop any that slipped in
/// while copying (stray spaces, a trailing newline).
fn clean_cookie_value(flag: &str, value: &str) -> Result<String, O2Error> {
    let value: String = value.chars().filter(|c| !c.is_whitespace()).collect();
    if value.is_empty() {
        return Err(O2Error::Invalid(format!("{flag} is empty")));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_clean_cookie_value_drops_whitespace() {
        assert_eq!(
            clean_cookie_value("--jsessionid", " F96C3E53 83CF.2i46 \n").unwrap(),
            "F96C3E5383CF.2i46"
        );
    }

    #[test]
    fn test_clean_cookie_value_rejects_empty() {
        assert!(clean_cookie_value("--validationkey", "  \t").is_err());
    }
}
