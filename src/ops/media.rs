//! `media`: the account's files of one kind, wherever they are: what O2
//! Cloud's website shows as Música, Documentos and its gallery.

use super::labels::{details_json, merge, Paths};
use super::{format_date, format_date_iso};
use crate::api::O2Client;
use crate::config::AuthConfig;
use crate::error::O2Error;
use crate::util::format_size;

/// Which kind of files to list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum MediaKind {
    /// Photos, newest first.
    Photos,
    /// Videos, newest first.
    Videos,
    /// Music and other audio, by name.
    Music,
    /// Everything else O2 keeps (PDFs, documents, archives…), by name.
    Documents,
}

impl MediaKind {
    /// O2's name for it in `/sapi/media/<kind>`.
    fn sapi(self) -> &'static str {
        match self {
            MediaKind::Photos => "picture",
            MediaKind::Videos => "video",
            MediaKind::Music => "audio",
            MediaKind::Documents => "file",
        }
    }

    /// Whether a file named `name` is of this kind, by its extension (for
    /// files O2 hasn't classified yet).
    pub(super) fn matches(self, name: &str) -> bool {
        let mime = super::mime_type_from_name(name);
        match self {
            MediaKind::Photos => mime.starts_with("image/"),
            MediaKind::Videos => mime.starts_with("video/"),
            MediaKind::Music => mime.starts_with("audio/"),
            MediaKind::Documents => !["image/", "video/", "audio/"]
                .iter()
                .any(|p| mime.starts_with(p)),
        }
    }

    fn newest_first(self) -> bool {
        matches!(self, MediaKind::Photos | MediaKind::Videos)
    }
}

/// List the account's files of `kind`.
pub async fn list_media_kind(
    client: &O2Client,
    auth: &AuthConfig,
    kind: MediaKind,
    json: bool,
) -> Result<(), O2Error> {
    let mut media = client.get_media_of_kind(kind.sapi(), auth).await?;
    let paths = Paths::new(client, auth).await?;
    // O2's list by kind shows a new file 5–15 s after it's uploaded; what
    // this CLI uploaded moments ago is added from its own note of it.
    let listed: std::collections::HashSet<u64> = media.iter().map(|(m, _)| m.id).collect();
    let fresh: Vec<u64> = crate::cache::provisional_ids(&auth.msisdn)
        .into_iter()
        .filter(|id| !listed.contains(id))
        .collect();
    if !fresh.is_empty() {
        for item in client.get_all_media(auth).await? {
            let name = item.name.as_deref().unwrap_or("");
            if fresh.contains(&item.id) && kind.matches(name) {
                media.push((item, crate::api::MediaDetails::default()));
            }
        }
    }
    if kind.newest_first() {
        media.sort_by_key(|(m, _)| std::cmp::Reverse(m.creationdate.or(m.date).unwrap_or(0)));
    } else {
        media.sort_by_cached_key(|(m, _)| m.name.as_deref().unwrap_or("").to_lowercase());
    }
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
                "duration": details.duration(),
                // Signed, like the thumbnails: it opens (and streams,
                // with ranges) without the session, for a while.
                "url": m.url.as_deref().map(crate::api::absolute_url),
            });
            merge(&mut file, details_json(details));
            if kind == MediaKind::Music {
                merge(&mut file, song_json(details));
            }
            crate::output::item(&file);
        }
        crate::output::summary(serde_json::json!({
            "files": media.len(),
            "bytes": bytes,
            "media": kind.sapi(),
        }));
        return Ok(());
    }
    if media.is_empty() {
        eprintln!("No files of this kind.");
        return Ok(());
    }
    let mut total = 0;
    for (m, _) in &media {
        total += m.size.unwrap_or(0);
        println!(
            "  {:<12} {:>10}  {}  {}",
            m.id,
            m.size.map(format_size).unwrap_or_default(),
            format_date(m.creationdate.or(m.date)),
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

/// A song's tags for `--json`, `null` where its file has none.
fn song_json(details: &crate::api::MediaDetails) -> serde_json::Value {
    serde_json::json!({
        "title": details.tag("title"),
        "artist": details.tag("artist"),
        "album": details.tag("album"),
        "track": details.track(),
        "genre": details.tag("genre"),
    })
}

/// How many IDs `thumbnails` asks O2 for in one request.
const THUMBNAIL_BATCH: usize = 1000;

/// The thumbnails of the files with these IDs, in the order given (each
/// once), for an app's folder view: one request per 1,000. Photos, videos
/// and PDFs have them. IDs that don't exist are left out, and so is a file
/// O2 is still processing (a document for some 5–10 s after its upload; a
/// photo or video is there at once): ask again later. Nothing is waited
/// for: if O2 refuses the request for such a file, the error comes at once.
pub async fn show_thumbnails(
    client: &O2Client,
    auth: &AuthConfig,
    ids: &[u64],
    json: bool,
) -> Result<(), O2Error> {
    let mut wanted: Vec<u64> = Vec::with_capacity(ids.len());
    let mut seen = std::collections::HashSet::new();
    wanted.extend(ids.iter().copied().filter(|id| seen.insert(*id)));
    let mut found = std::collections::HashMap::new();
    for chunk in wanted.chunks(THUMBNAIL_BATCH) {
        for (media, details) in client.get_media_details_by_ids_now(chunk, auth).await? {
            found.insert(media.id, (media, details));
        }
    }
    let entries: Vec<_> = wanted.iter().filter_map(|id| found.get(id)).collect();
    if json {
        for (media, details) in &entries {
            crate::output::item(&thumbnail_json(media.id, details));
        }
        crate::output::summary(serde_json::json!({
            "requested": wanted.len(),
            "found": entries.len(),
        }));
        return Ok(());
    }
    for (media, details) in &entries {
        let (thumbnail, preview) = details.thumbnail_and_preview();
        println!(
            "  {:<12} {:<8} {}",
            media.id,
            details.mediatype.as_deref().unwrap_or("?"),
            media.name.as_deref().unwrap_or("")
        );
        for (label, t) in [("thumbnail", thumbnail), ("preview", preview)] {
            if let Some(t) = t {
                println!("      {:<9} {}x{}  {}", label, t.w, t.h, t.absolute_url());
            }
        }
    }
    let missing = wanted.len() - entries.len();
    if missing > 0 {
        eprintln!("  {} ID(s) not found", missing);
    }
    Ok(())
}

/// One file's entry in `thumbnails --json`.
fn thumbnail_json(id: u64, details: &crate::api::MediaDetails) -> serde_json::Value {
    let (thumbnail, preview) = details.thumbnail_and_preview();
    serde_json::json!({
        "kind": "file",
        "ids": [id],
        "type": details.mediatype,
        "thumbnail": thumbnail.map(|t| t.absolute_url()),
        "preview": preview.map(|t| t.absolute_url()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_kind_by_name() {
        assert!(MediaKind::Music.matches("song.mp3"));
        assert!(MediaKind::Documents.matches("report.pdf"));
        assert!(!MediaKind::Documents.matches("photo.jpg"));
        assert!(MediaKind::Photos.matches("photo.JPG"));
        assert!(MediaKind::Videos.matches("clip.mp4"));
    }

    #[test]
    fn test_song_and_thumbnail_json() {
        let song: crate::api::MediaDetails = serde_json::from_value(serde_json::json!({
            "mediatype": "audio",
            "metadata": "{\"duration\":\"3000\",\"artist\":\"A\",\"album\":\"B\",\"track_number\":\"3\",\"title\":\"C\"}"
        }))
        .unwrap();
        assert_eq!(
            song_json(&song),
            serde_json::json!({"title": "C", "artist": "A", "album": "B", "track": 3, "genre": null})
        );
        assert_eq!(
            thumbnail_json(5, &song),
            serde_json::json!({"kind": "file", "ids": [5], "type": "audio", "thumbnail": null, "preview": null})
        );
        let photo: crate::api::MediaDetails = serde_json::from_value(serde_json::json!({
            "mediatype": "picture",
            "thumbnails": [
                {"w": "1440", "h": "1080", "url": "/sapi/download/picture?action=get&k=big"},
                {"w": 320, "h": 240, "url": "/sapi/download/picture?action=get&k=small"}
            ]
        }))
        .unwrap();
        let entry = thumbnail_json(6, &photo);
        assert_eq!(entry["type"], "picture");
        assert!(entry["thumbnail"].as_str().unwrap().ends_with("k=small"));
        assert!(entry["preview"].as_str().unwrap().ends_with("k=big"));
    }
}
