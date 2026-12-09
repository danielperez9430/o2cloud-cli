//! `labels`: the account's albums and what O2 Cloud groups by itself —
//! moments, places, and people once face recognition is turned on in its
//! website — and their photos and videos.

use std::collections::HashMap;

use super::{format_date, format_date_iso, Tree};
use crate::api::{Label, MediaDetails, MediaItem, O2Client};
use crate::config::AuthConfig;
use crate::error::O2Error;
use crate::util::format_size;

/// Which labels to list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum LabelKind {
    /// All of them.
    All,
    /// What O2 Cloud gathers by date: trips, days, "a year ago"…
    Moments,
    /// Photos grouped by where they were taken.
    Places,
    /// Faces O2 Cloud has recognised (once turned on in its website).
    People,
    /// Albums made by people, the account's own or shared with it.
    Albums,
}

impl LabelKind {
    fn origins(self) -> &'static [&'static str] {
        match self {
            LabelKind::All => &[
                "flashback",
                "event",
                "geolocalized",
                "face",
                "omh",
                "shared_label",
            ],
            LabelKind::Moments => &["flashback", "event"],
            LabelKind::Places => &["geolocalized"],
            LabelKind::People => &["face"],
            LabelKind::Albums => &["omh", "shared_label"],
        }
    }
}

/// What a label is, from its origin.
fn kind_of(label: &Label) -> &'static str {
    match label.origin.as_deref() {
        Some("flashback") | Some("event") => "moment",
        Some("geolocalized") => "place",
        Some("face") => "person",
        Some("omh") | Some("shared_label") => "album",
        _ => "other",
    }
}

/// `{"lat", "lon"}`, or null.
pub(crate) fn location_json(location: Option<(f64, f64)>) -> serde_json::Value {
    match location {
        Some((lat, lon)) => serde_json::json!({ "lat": lat, "lon": lon }),
        None => serde_json::Value::Null,
    }
}

/// A photo or video's own fields for `--json`: its kind, where it was
/// taken and its thumbnails (signed URLs that open without the session,
/// for a while: a small one for lists, a large one to look at it).
pub(crate) fn details_json(details: &MediaDetails) -> serde_json::Value {
    let (thumbnail, preview) = details.thumbnail_and_preview();
    serde_json::json!({
        "type": details.mediatype,
        "location": location_json(details.location()),
        "thumbnail": thumbnail.map(|t| t.absolute_url()),
        "preview": preview.map(|t| t.absolute_url()),
    })
}

/// A label for `--json`. `cover` is what O2 knows of its cover photo: the
/// label's location and thumbnail come from it.
/// Where a person's face is in its cover, in fractions of the picture
/// (0 to 1 from its top left), to show the face cut out of it; null for
/// other labels.
fn face_json(label: &Label) -> serde_json::Value {
    let Some(face) = label.cover.as_ref().and_then(|c| c.boundary.as_ref()) else {
        return serde_json::Value::Null;
    };
    let fraction = |percent: f64| (percent / 100.0).clamp(0.0, 1.0);
    let (left, top) = (fraction(face.upperleft.x), fraction(face.upperleft.y));
    let (right, bottom) = (fraction(face.lowerright.x), fraction(face.lowerright.y));
    if right <= left || bottom <= top {
        return serde_json::Value::Null;
    }
    let round = |v: f64| (v * 10_000.0).round() / 10_000.0;
    serde_json::json!({
        "x": round(left),
        "y": round(top),
        "w": round(right - left),
        "h": round(bottom - top),
    })
}

/// A label as `labels --json` gives it; `cover` is the photo its
/// pictures come from (its cover, or its first photo) and what O2 knows
/// of it.
fn label_json(label: &Label, cover: Option<(u64, &MediaDetails)>) -> serde_json::Value {
    let details = cover.map(|(_, d)| d);
    let location = details.and_then(MediaDetails::location);
    let (thumbnail, preview) = details
        .map(|d| d.thumbnail_and_preview())
        .unwrap_or((None, None));
    // The face box is in the photo O2 drew it on: none over another one.
    let face_photo = label.cover.as_ref().and_then(|c| c.id).or(label.coverid);
    let face = match cover {
        Some((photo, _)) if Some(photo) == face_photo => face_json(label),
        _ => serde_json::Value::Null,
    };
    serde_json::json!({
        "kind": "label",
        "ids": [label.id],
        "name": label.name,
        "label_kind": kind_of(label),
        "origin": label.origin,
        "count": label.items.len(),
        "date": format_date_iso(label.date),
        "cover": label.coverid,
        "face": face,
        "location": location_json(location),
        "thumbnail": thumbnail.map(|t| t.absolute_url()),
        "preview": preview.map(|t| t.absolute_url()),
        "items": label.items,
    })
}

/// What O2 knows of each label's cover (or its first photo, if it has no
/// cover): its location and thumbnails. One request for every 1,000.
async fn covers(
    client: &O2Client,
    auth: &AuthConfig,
    labels: &[Label],
) -> Result<HashMap<u64, (u64, MediaDetails)>, O2Error> {
    let mut photos: Vec<u64> = labels
        .iter()
        .flat_map(|l| l.coverid.into_iter().chain(l.items.first().copied()))
        .collect();
    photos.sort_unstable();
    photos.dedup();
    let mut details_of_photo = HashMap::new();
    for chunk in photos.chunks(1000) {
        for (media, details) in client.get_media_details_by_ids(chunk, auth).await? {
            details_of_photo.insert(media.id, details);
        }
    }
    Ok(labels
        .iter()
        .filter_map(|l| {
            let found = |id: u64| details_of_photo.get(&id).map(|d| (id, d.clone()));
            let cover = l.coverid.and_then(found);
            let first = || l.items.first().copied().and_then(found);
            Some((l.id, cover.or_else(first)?))
        })
        .collect())
}

/// List the labels of `kind`, newest first.
pub async fn list_labels(
    client: &O2Client,
    auth: &AuthConfig,
    kind: LabelKind,
    json: bool,
) -> Result<(), O2Error> {
    let mut labels = client.get_labels(kind.origins(), auth).await?;
    labels.sort_by_key(|l| std::cmp::Reverse(l.date.unwrap_or(0)));
    if json {
        // Without covers the labels are still worth listing.
        let covers = match covers(client, auth, &labels).await {
            Ok(covers) => covers,
            Err(e) => {
                crate::log::warn(
                    "labels",
                    "covers not fetched",
                    serde_json::json!({ "error": e.to_string() }),
                );
                HashMap::new()
            }
        };
        for l in &labels {
            let cover = covers.get(&l.id).map(|(id, d)| (*id, d));
            crate::output::item(&label_json(l, cover));
        }
        crate::output::summary(serde_json::json!({ "labels": labels.len() }));
        return Ok(());
    }
    if labels.is_empty() {
        if kind == LabelKind::People {
            let service = crate::service::current();
            eprintln!(
                "No people. {} groups faces only once face recognition is turned on \
                 in its website ({}), and it takes a while after that.",
                service.name(),
                service.base_url().trim_start_matches("https://")
            );
        } else {
            eprintln!("No labels.");
        }
        return Ok(());
    }
    println!(
        "{:<12}  {:<7}  {:>6}  {:<16}  NAME",
        "ID", "KIND", "PHOTOS", "DATE"
    );
    for label in &labels {
        println!(
            "{:<12}  {:<7}  {:>6}  {:<16}  {}",
            label.id,
            kind_of(label),
            label.items.len(),
            format_date(label.date),
            label.name.as_deref().unwrap_or("-")
        );
    }
    eprintln!(
        "\n  {} label(s). `o2cloud labels <id or name>` lists one's photos; \
         `o2cloud download-dir --label <id or name> -o <dir>` downloads them.",
        labels.len()
    );
    Ok(())
}

/// The label `target` names: its ID, or its name (any case) if only one
/// has it.
pub async fn find_label(
    client: &O2Client,
    auth: &AuthConfig,
    target: &str,
) -> Result<Label, O2Error> {
    let labels = client.get_labels(LabelKind::All.origins(), auth).await?;
    pick_label(&labels, target)
}

/// The label of `labels` that `target` names (see `find_label`).
fn pick_label(labels: &[Label], target: &str) -> Result<Label, O2Error> {
    if let Ok(id) = target.parse::<u64>() {
        if let Some(label) = labels.iter().find(|l| l.id == id) {
            return Ok(label.clone());
        }
    }
    let wanted = target.to_lowercase();
    let matches: Vec<&Label> = labels
        .iter()
        .filter(|l| l.name.as_deref().map(str::to_lowercase).as_deref() == Some(wanted.as_str()))
        .collect();
    match matches.as_slice() {
        [one] => Ok((*one).clone()),
        [] => Err(O2Error::NotFound(format!(
            "no label '{}'. `o2cloud labels` lists them",
            target
        ))),
        many => Err(O2Error::Ambiguous(format!(
            "{} labels are named '{}': {}. Use the ID",
            many.len(),
            target,
            many.iter()
                .map(|l| format!("{} ({})", l.id, kind_of(l)))
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

/// A label's photos and videos, asked for by ID (1,000 at a time).
pub async fn label_media(
    client: &O2Client,
    auth: &AuthConfig,
    label: &Label,
) -> Result<Vec<MediaItem>, O2Error> {
    let mut media = Vec::with_capacity(label.items.len());
    for chunk in label.items.chunks(1000) {
        media.extend(client.get_media_by_ids(chunk, auth).await?);
    }
    Ok(media)
}

/// List the photos and videos of the label `target`.
pub async fn show_label(
    client: &O2Client,
    auth: &AuthConfig,
    target: &str,
    json: bool,
) -> Result<(), O2Error> {
    let label = find_label(client, auth, target).await?;
    let mut media = Vec::with_capacity(label.items.len());
    for chunk in label.items.chunks(1000) {
        media.extend(client.get_media_details_by_ids(chunk, auth).await?);
    }
    media.sort_by_key(|(m, _)| m.creationdate.or(m.date).unwrap_or(0));
    let paths = Paths::new(client, auth).await?;
    if json {
        let mut bytes = 0;
        for (m, details) in &media {
            bytes += m.size.unwrap_or(0);
            let mut file = serde_json::json!({
                "kind": "file",
                "ids": [m.id],
                "name": m.name,
                "path": paths.of(m),
                "folderid": m.folderid,
                "size": m.size,
                "date": format_date_iso(m.creationdate.or(m.date)),
            });
            merge(&mut file, details_json(details));
            crate::output::item(&file);
        }
        // Its cover, or its first photo as O2 lists them (as `labels`).
        let by_id = |id: Option<u64>| media.iter().find(|(m, _)| Some(m.id) == id);
        let cover = by_id(label.coverid)
            .or_else(|| by_id(label.items.first().copied()))
            .map(|(m, d)| (m.id, d));
        crate::output::summary(serde_json::json!({
            "files": media.len(),
            "bytes": bytes,
            "label": label_json(&label, cover),
        }));
        return Ok(());
    }
    let media: Vec<MediaItem> = media.into_iter().map(|(m, _)| m).collect();
    eprintln!(
        "{} ({}, {})",
        label.name.as_deref().unwrap_or("-"),
        kind_of(&label),
        format_date(label.date)
    );
    let mut total = 0;
    for m in &media {
        total += m.size.unwrap_or(0);
        println!(
            "  {:<12} {:>10}  {}  {}",
            m.id,
            m.size.map(format_size).unwrap_or_default(),
            format_date(m.creationdate),
            paths
                .of(m)
                .unwrap_or_else(|| m.name.clone().unwrap_or_default())
        );
    }
    eprintln!(
        "\n  {} file(s), {} in total",
        media.len(),
        format_size(total)
    );
    Ok(())
}

/// The most a label's name can be, in characters (as O2's website).
const MAX_LABEL_NAME: usize = 100;

/// A label's new name: spaces at its ends and runs of them go; not too
/// long. Empty only for a person (it goes back to having none).
fn label_name(name: &str, person: bool) -> Result<String, O2Error> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() && !person {
        return Err(O2Error::Invalid("the name is empty".into()));
    }
    if name.chars().count() > MAX_LABEL_NAME {
        return Err(O2Error::Invalid(format!(
            "a name can be at most {MAX_LABEL_NAME} characters"
        )));
    }
    Ok(name)
}

/// Only a person (face recognition's): O2 joins only those.
fn require_person(label: &Label) -> Result<(), O2Error> {
    if kind_of(label) == "person" {
        Ok(())
    } else {
        Err(O2Error::Invalid(format!(
            "{} is a {}, not a person: only people can be merged",
            label.id,
            kind_of(label)
        )))
    }
}

/// `ids` are all photos or videos of `label`, and some.
fn require_items(label: &Label, ids: &[u64]) -> Result<(), O2Error> {
    if ids.is_empty() {
        return Err(O2Error::Invalid("no file IDs given".into()));
    }
    let missing: Vec<String> = ids
        .iter()
        .filter(|id| !label.items.contains(id))
        .map(u64::to_string)
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(O2Error::NotFound(format!(
            "not in label {}: {}. `o2cloud labels {}` lists its files",
            label.id,
            missing.join(", "),
            label.id
        )))
    }
}

/// `merge`'s body: the people to join, `into` among them, all different.
fn merge_body(people: &[Label], into: &Label) -> Result<serde_json::Value, O2Error> {
    let mut ids: Vec<u64> = people
        .iter()
        .map(|l| l.id)
        .filter(|id| *id != into.id)
        .collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Err(O2Error::Invalid(
            "nothing to merge: give one person besides --into".into(),
        ));
    }
    for label in people.iter().chain([into]) {
        require_person(label)?;
    }
    ids.push(into.id);
    Ok(serde_json::json!({ "labelids": ids, "to": into.id }))
}

/// The label `id` as it is now, as `labels --json` shows it (without its
/// cover's thumbnail).
async fn label_now(
    client: &O2Client,
    auth: &AuthConfig,
    id: u64,
) -> Result<serde_json::Value, O2Error> {
    let label = find_label(client, auth, &id.to_string()).await?;
    Ok(label_json(&label, None))
}

/// What a change to labels says: its summary in JSON, a line otherwise.
fn report(json: bool, summary: serde_json::Value, line: String) {
    if json {
        crate::output::summary(summary);
    } else {
        println!("{line}");
    }
}

/// Rename a label: a person, or an album of the account.
pub async fn rename_label(
    client: &O2Client,
    auth: &AuthConfig,
    target: &str,
    name: &str,
    json: bool,
) -> Result<(), O2Error> {
    let label = find_label(client, auth, target).await?;
    let name = label_name(name, kind_of(&label) == "person")?;
    // No name: null, as O2 has it for a person it didn't name.
    let value = if name.is_empty() {
        serde_json::Value::Null
    } else {
        name.clone().into()
    };
    let mut data = serde_json::json!({ "labelid": label.id, "name": value });
    // An album says it is one, as the website does.
    if label.origin.as_deref() == Some("omh") {
        data["origin"] = "omh".into();
    }
    client.label_action("save", data, auth).await?;
    report(
        json,
        serde_json::json!({ "renamed": label.id, "label": label_now(client, auth, label.id).await? }),
        format!(
            "Renamed {} '{}' to '{}'",
            label.id,
            label.name.as_deref().unwrap_or("-"),
            name
        ),
    );
    Ok(())
}

/// Join people O2 Cloud took for different ones into `into`: their photos
/// go to it, and they go.
pub async fn merge_labels(
    client: &O2Client,
    auth: &AuthConfig,
    targets: &[String],
    into: &str,
    json: bool,
) -> Result<(), O2Error> {
    let labels = client.get_labels(LabelKind::All.origins(), auth).await?;
    let into = pick_label(&labels, into)?;
    let people = targets
        .iter()
        .map(|target| pick_label(&labels, target))
        .collect::<Result<Vec<_>, _>>()?;
    let body = merge_body(&people, &into)?;
    client.label_action("merge", body.clone(), auth).await?;
    let merged: Vec<u64> = body["labelids"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_u64())
        .filter(|id| *id != into.id)
        .collect();
    report(
        json,
        serde_json::json!({ "merged": merged, "label": label_now(client, auth, into.id).await? }),
        format!(
            "Merged {} into {}",
            merged
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(", "),
            into.id
        ),
    );
    Ok(())
}

/// Add photos to a label: those not in it yet.
pub async fn add_to_label(
    client: &O2Client,
    auth: &AuthConfig,
    target: &str,
    ids: &[u64],
    json: bool,
) -> Result<(), O2Error> {
    let label = find_label(client, auth, target).await?;
    let new = not_in(&label, ids)?;
    if !new.is_empty() {
        client
            .label_action(
                "add-item",
                serde_json::json!({ "items": new, "labelid": label.id }),
                auth,
            )
            .await?;
    }
    report(
        json,
        serde_json::json!({ "added": new, "label": label_now(client, auth, label.id).await.ok() }),
        format!("Added {} file(s) to {}", new.len(), label.id),
    );
    Ok(())
}

/// The `ids` not in `label` yet, each once; some must be given.
fn not_in(label: &Label, ids: &[u64]) -> Result<Vec<u64>, O2Error> {
    if ids.is_empty() {
        return Err(O2Error::Invalid("no file IDs given".into()));
    }
    let mut new: Vec<u64> = ids
        .iter()
        .copied()
        .filter(|id| !label.items.contains(id))
        .collect();
    new.sort_unstable();
    new.dedup();
    Ok(new)
}

/// Take photos out of a label (they stay in their folders).
pub async fn remove_from_label(
    client: &O2Client,
    auth: &AuthConfig,
    target: &str,
    ids: &[u64],
    json: bool,
) -> Result<(), O2Error> {
    let label = find_label(client, auth, target).await?;
    require_items(&label, ids)?;
    client
        .label_action(
            "remove-item",
            serde_json::json!({ "items": ids, "labelid": label.id }),
            auth,
        )
        .await?;
    report(
        json,
        serde_json::json!({ "removed": ids, "label": label_now(client, auth, label.id).await.ok() }),
        format!("Took {} file(s) out of {}", ids.len(), label.id),
    );
    Ok(())
}

/// Make one of a label's photos its cover.
pub async fn set_label_cover(
    client: &O2Client,
    auth: &AuthConfig,
    target: &str,
    id: u64,
    json: bool,
) -> Result<(), O2Error> {
    let label = find_label(client, auth, target).await?;
    require_items(&label, &[id])?;
    client
        .label_action(
            "set-cover",
            serde_json::json!({ "labelid": label.id, "coverid": id }),
            auth,
        )
        .await?;
    report(
        json,
        serde_json::json!({ "cover": id, "label": label_now(client, auth, label.id).await? }),
        format!("{} is now the cover of {}", id, label.id),
    );
    Ok(())
}

/// `extra`'s fields added to the object `into`.
pub(crate) fn merge(into: &mut serde_json::Value, extra: serde_json::Value) {
    if let (Some(into), serde_json::Value::Object(extra)) = (into.as_object_mut(), extra) {
        into.extend(extra);
    }
}

/// Files' paths in O2. Asked for by ID or by kind, O2 leaves out their
/// folder: it comes from the account's listing (cached between runs).
pub(crate) struct Paths {
    /// Each listed file's folder; `None` for the root (O2 sends no folder
    /// for files there).
    folder_of: HashMap<u64, Option<u64>>,
    /// Every folder's path.
    dirs: HashMap<u64, String>,
}

impl Paths {
    pub(crate) async fn new(client: &O2Client, auth: &AuthConfig) -> Result<Self, O2Error> {
        let folders = client.get_all_folders(auth).await?;
        let media = client.get_all_media(auth).await?;
        let folder_name: HashMap<u64, String> =
            folders.iter().map(|f| (f.id, f.name.clone())).collect();
        let tree = Tree::new(&folders, &folder_name, &[]);
        let dirs = folders.iter().map(|f| (f.id, tree.path(f.id))).collect();
        let folder_of = media.iter().map(|m| (m.id, m.folderid)).collect();
        Ok(Paths { folder_of, dirs })
    }

    /// `m`'s path: in its folder (`None` if that folder isn't known), at
    /// the root if it has none, or `None` if it isn't in the listing yet
    /// (uploaded elsewhere moments ago).
    pub(crate) fn of(&self, m: &MediaItem) -> Option<String> {
        let folder = match m.folderid {
            Some(folder) => Some(folder),
            None => *self.folder_of.get(&m.id)?,
        };
        let dir = match folder {
            Some(folder) => self.dirs.get(&folder)?.as_str(),
            None => "/",
        };
        let name = m.name.as_deref().unwrap_or("?");
        Some(if dir == "/" {
            format!("/{}", name)
        } else {
            format!("{}/{}", dir.trim_end_matches('/'), name)
        })
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn test_paths() {
        let item = |id: u64, folder: Option<u64>| -> MediaItem {
            serde_json::from_value(serde_json::json!({
                "id": id, "name": format!("f{id}.jpg"), "folder": folder
            }))
            .unwrap()
        };
        let paths = Paths {
            folder_of: HashMap::from([(1, None), (2, Some(10)), (3, Some(11))]),
            dirs: HashMap::from([(10, "/Fotos".to_string()), (11, "/Vacía".to_string())]),
        };
        // No folder: the root. Its own folder, or the listing's.
        assert_eq!(paths.of(&item(1, None)).as_deref(), Some("/f1.jpg"));
        assert_eq!(paths.of(&item(2, None)).as_deref(), Some("/Fotos/f2.jpg"));
        // A folder with no other file in the listing.
        assert_eq!(
            paths.of(&item(9, Some(11))).as_deref(),
            Some("/Vacía/f9.jpg")
        );
        // A folder that isn't known, or a file not listed yet: no path.
        assert_eq!(paths.of(&item(8, Some(99))), None);
        assert_eq!(paths.of(&item(7, None)), None);
    }

    use super::*;

    fn labeled(json: serde_json::Value) -> Label {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn says_where_the_face_is() {
        let person = labeled(serde_json::json!({
            "labelid": 1, "origin": "face", "items": [5],
            "cover": {"id": 5, "boundary": {
                "upperleft": {"x": 37.082, "y": 19.167},
                "lowerright": {"x": 40.482, "y": 27.037}}}
        }));
        assert_eq!(
            face_json(&person),
            serde_json::json!({"x": 0.3708, "y": 0.1917, "w": 0.034, "h": 0.0787})
        );
        // No box, or a box with no size: none.
        assert!(face_json(&labeled(
            serde_json::json!({"labelid": 2, "origin": "geolocalized"})
        ))
        .is_null());
        let flat = labeled(serde_json::json!({
            "labelid": 3, "cover": {"boundary": {
                "upperleft": {"x": 10.0, "y": 10.0}, "lowerright": {"x": 10.0, "y": 20.0}}}
        }));
        assert!(face_json(&flat).is_null());
        // A box past the picture is cut to it.
        let past = labeled(serde_json::json!({
            "labelid": 4, "cover": {"boundary": {
                "upperleft": {"x": -5.0, "y": 90.0}, "lowerright": {"x": 20.0, "y": 130.0}}}
        }));
        assert_eq!(
            face_json(&past),
            serde_json::json!({"x": 0.0, "y": 0.9, "w": 0.2, "h": 0.1})
        );
    }

    #[test]
    fn checks_a_new_name() {
        assert_eq!(label_name("  Ana   García ", false).unwrap(), "Ana García");
        assert!(label_name("   ", false).is_err());
        // A person can go back to having none.
        assert_eq!(label_name("", true).unwrap(), "");
        assert!(label_name(&"a".repeat(MAX_LABEL_NAME + 1), true).is_err());
        assert!(label_name(&"a".repeat(MAX_LABEL_NAME), false).is_ok());
    }

    #[test]
    fn merges_only_people_into_one() {
        let person = |id| labeled(serde_json::json!({"labelid": id, "origin": "face"}));
        let into = person(1);
        assert_eq!(
            merge_body(&[person(3), person(2), person(3), person(1)], &into).unwrap(),
            serde_json::json!({"labelids": [2, 3, 1], "to": 1})
        );
        // Nothing besides --into.
        assert!(merge_body(&[person(1)], &into).is_err());
        // Not a person, on either side.
        let place = labeled(serde_json::json!({"labelid": 9, "origin": "geolocalized"}));
        assert!(merge_body(std::slice::from_ref(&place), &into).is_err());
        assert!(merge_body(&[person(2)], &place).is_err());
    }

    #[test]
    fn checks_the_files_of_a_label() {
        let label = labeled(serde_json::json!({"labelid": 1, "items": [10, 11]}));
        assert!(require_items(&label, &[10, 11]).is_ok());
        assert!(
            matches!(require_items(&label, &[10, 12]), Err(O2Error::NotFound(m)) if m.contains("12"))
        );
        assert!(require_items(&label, &[]).is_err());
        // Adding: only those not in it, once each.
        assert_eq!(not_in(&label, &[12, 10, 12, 13]).unwrap(), vec![12, 13]);
        assert_eq!(not_in(&label, &[10]).unwrap(), Vec::<u64>::new());
        assert!(not_in(&label, &[]).is_err());
    }

    fn label(origin: &str) -> Label {
        serde_json::from_value(serde_json::json!({
            "labelid": 1, "name": "x", "origin": origin, "items": [1, 2], "date": 0
        }))
        .unwrap()
    }

    #[test]
    fn test_kinds() {
        assert_eq!(kind_of(&label("flashback")), "moment");
        assert_eq!(kind_of(&label("event")), "moment");
        assert_eq!(kind_of(&label("geolocalized")), "place");
        assert_eq!(kind_of(&label("face")), "person");
        assert_eq!(kind_of(&label("omh")), "album");
        assert_eq!(kind_of(&label("tagged")), "other");
        // Every kind asks for its own origins, and All for all of them.
        for kind in [
            LabelKind::Moments,
            LabelKind::Places,
            LabelKind::People,
            LabelKind::Albums,
        ] {
            for origin in kind.origins() {
                assert!(LabelKind::All.origins().contains(origin));
            }
        }
        let json = label_json(&label("flashback"), None);
        assert!(json["location"].is_null() && json["thumbnail"].is_null());
        assert_eq!(
            (json["label_kind"].as_str(), json["count"].as_u64()),
            (Some("moment"), Some(2))
        );
    }
}
