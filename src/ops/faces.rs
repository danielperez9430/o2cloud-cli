//! Face recognition, the feature that groups photos by person: whether it
//! is on, and turning it on or off, as O2 Cloud's website does.

use super::*;

/// The feature's name in SAPI.
const FACES: &str = "facerecognition";
/// The profile property the website sets when it turns it on.
const ENABLED_AT: &str = "face-recognition.enable-date";

/// What `faces` does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum FacesAction {
    /// Turn face recognition on: people show up in `labels --kind people`
    /// once it has gone through the photos, which takes a while
    On,
    /// Turn it off: the website warns that the people found, and their
    /// names, are deleted
    Off,
}

/// The state for people (and `--json`'s `state`): `on`, `off`, `turning_on`,
/// `not_offered`, or the status as SAPI gives it.
fn state(status: &str) -> &str {
    match status {
        "active" => "on",
        "activatable" => "off",
        "activating" => "turning_on",
        "notactivatable" => "not_offered",
        other => other,
    }
}

fn describe(state: &str) -> String {
    let service = crate::service::current().name();
    match state {
        "on" => "on: people are in `o2cloud labels --kind people`".into(),
        "off" => "off (turn it on with `o2cloud faces on`)".into(),
        "turning_on" => "turning on: it is going through the photos, and people show up as \
                         it finds them"
            .into(),
        "not_offered" => format!("not offered by {} to this account", service),
        other => other.to_string(),
    }
}

/// The feature's status, or `notactivatable` if the account doesn't list
/// it.
async fn status(client: &O2Client, auth: &AuthConfig) -> Result<String, O2Error> {
    Ok(client
        .features(auth)
        .await?
        .into_iter()
        .find(|f| f.name == FACES)
        .map(|f| f.status)
        .unwrap_or_else(|| "notactivatable".into()))
}

pub async fn faces(
    client: &O2Client,
    auth: &AuthConfig,
    action: Option<FacesAction>,
    yes: bool,
    json: bool,
) -> Result<(), O2Error> {
    let before = status(client, auth).await?;
    let was = state(&before).to_string();
    let changed = match action {
        None => None,
        Some(FacesAction::On) => match was.as_str() {
            "on" | "turning_on" => Some(false),
            "not_offered" => {
                return Err(O2Error::Invalid(format!(
                    "face recognition is {}",
                    describe("not_offered")
                )))
            }
            _ => {
                client.set_feature(FACES, true, auth).await?;
                // As the website: when it was turned on. Only a record.
                let now = serde_json::json!(crate::config::now_unix() * 1000);
                if let Err(e) = client.set_profile_property(ENABLED_AT, now, auth).await {
                    crate::info!("  (its date wasn't saved in the profile: {})", e);
                }
                Some(true)
            }
        },
        Some(FacesAction::Off) => match was.as_str() {
            "on" | "turning_on" => {
                let what = format!(
                    "turn face recognition off ({} deletes the people it found, and the \
                     names given to them)",
                    crate::service::current().name()
                );
                if !crate::ops::trash::confirm(&what, yes)? {
                    return Err(O2Error::Invalid(
                        "cancelled: face recognition is still on".into(),
                    ));
                }
                client.set_feature(FACES, false, auth).await?;
                Some(true)
            }
            _ => Some(false),
        },
    };
    // What it is now, as the service says.
    let now = if changed == Some(true) {
        status(client, auth).await.unwrap_or_else(|_| match action {
            Some(FacesAction::On) => "activating".into(),
            _ => "activatable".into(),
        })
    } else {
        before.clone()
    };
    let is = state(&now).to_string();
    if json {
        let mut summary = serde_json::json!({ "feature": FACES, "state": is, "status": now });
        if let Some(changed) = changed {
            summary["changed"] = changed.into();
        }
        crate::output::summary(summary);
    } else {
        match changed {
            Some(true) => println!("✓ Face recognition is {}", describe(&is)),
            Some(false) => println!("Face recognition is already {}", describe(&is)),
            None => println!("Face recognition is {}", describe(&is)),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_the_state() {
        assert_eq!(state("active"), "on");
        assert_eq!(state("activatable"), "off");
        assert_eq!(state("activating"), "turning_on");
        assert_eq!(state("notactivatable"), "not_offered");
        assert_eq!(state("deactivating"), "deactivating");
    }
}
