//! What each command does, on top of `api`'s requests. One module per
//! group of commands: `list` (ls, find), `upload`, `upload_dir`,
//! `upload_zip` (with `zipup`), `download`, `download_dir`, `delete`,
//! `share`, `moves` (mv, rename), `manage` (cp, mkdir, quota), `media`,
//! `labels`, `faces`, `trash`, and `mirror` (what `upload-dir --delete` deletes).
//! Helpers they share are visible to all of them (`pub(super)`); the
//! tests below see everything.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::api::{O2Client, UploadMeta};
use crate::config::AuthConfig;
use crate::error::O2Error;
use crate::util::{
    format_size, format_unix_utc, mime_type_from_name, o2_name, system_time_to_compact_iso,
};

mod download_dir;
pub use download_dir::{download_dir, download_label, DownloadDirOptions};
mod labels;
pub use labels::{
    add_to_label, find_label, label_media, list_labels, merge_labels, remove_from_label,
    rename_label, set_label_cover, show_label, LabelKind,
};
mod media;
pub use media::{list_media_kind, show_thumbnails, MediaKind};
mod faces;
pub use faces::{faces, FacesAction};
mod local_mirror;
mod mirror;
pub use mirror::DEFAULT_DELETE_MAX;
pub mod trash;
mod zipup;
pub use zipup::{discard_zip, prepare_zip, upload_prepared_zip, upload_zip_volumes, Prepared};
mod list;
pub use list::*;
mod find;
pub use find::{du, find, parse_date_from, parse_date_until, parse_size, FindOptions, FindType};
mod upload;
pub use upload::*;
mod upload_dir;
pub use upload_dir::*;
mod upload_zip;
pub use upload_zip::*;
mod download;
pub use download::*;
mod delete;
pub use delete::*;
mod share;
pub use share::*;
mod moves;
pub use moves::*;
mod manage;
pub use manage::*;

/// What a typed ID names (`folder:<id>`, `file:<id>`, `link:<id>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IdKind {
    Folder,
    File,
    Link,
}

impl IdKind {
    fn noun(self) -> &'static str {
        match self {
            IdKind::Folder => "folder",
            IdKind::File => "file",
            IdKind::Link => "public link",
        }
    }
}

/// `folder:<id>`, `file:<id>` or `link:<id>`: an ID that only names that
/// kind of thing. A folder and a file can have the same ID, and a plain
/// number is taken as a folder first; the prefix says which is meant, and
/// what it names must exist (nothing else is tried). Anything else (a
/// plain ID, a path, a name) is `None`: a file named `file:12` is still
/// reachable by its path (`/file:12`).
pub(crate) fn typed_id(target: &str) -> Option<(IdKind, u64)> {
    let (kind, id) = target.split_once(':')?;
    let kind = match kind {
        "folder" => IdKind::Folder,
        "file" => IdKind::File,
        "link" => IdKind::Link,
        _ => return None,
    };
    let id = id.trim();
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    // All digits but too large for an ID: no such thing, rather than a name.
    Some((kind, id.parse().unwrap_or(u64::MAX)))
}

/// Nothing of that kind has that ID.
fn no_such(kind: IdKind, id: u64) -> O2Error {
    O2Error::NotFound(format!("there is no {} with the ID {}", kind.noun(), id))
}

#[cfg(test)]
mod tests {

    #[test]
    fn test_typed_id() {
        use super::{typed_id, IdKind};
        assert_eq!(typed_id("folder:12"), Some((IdKind::Folder, 12)));
        assert_eq!(typed_id("file:7"), Some((IdKind::File, 7)));
        assert_eq!(typed_id("link:3"), Some((IdKind::Link, 3)));
        assert_eq!(typed_id("file: 7 "), Some((IdKind::File, 7)));
        assert_eq!(
            typed_id("file:99999999999999999999999"),
            Some((IdKind::File, u64::MAX))
        );
        for name in [
            "12",
            "file:",
            "file:a.txt",
            "file:-1",
            "file:+1",
            "File:12",
            "folders:12",
            "/file:12",
            "docs/file:12",
            "album:4",
        ] {
            assert_eq!(typed_id(name), None, "{name}");
        }
    }

    #[test]
    fn test_cloud_key() {
        use upload_zip::cloud_key;
        assert_eq!(cloud_key("big.bin.001"), cloud_key("big.bin"));
        assert_eq!(cloud_key("\"a.jpg\""), cloud_key("a.jpg"));
        assert_eq!(cloud_key("a."), cloud_key("a"));
        assert_eq!(cloud_key("cafe\u{301}.txt"), cloud_key("caf\u{e9}.txt"));
        assert_eq!(cloud_key("viaje \u{1f4f7}.txt"), cloud_key("viaje .txt"));
        assert_ne!(cloud_key("a.txt"), cloud_key("A.txt"));
        assert_ne!(cloud_key("big.bin.01"), cloud_key("big.bin"));
    }

    #[test]
    fn test_subtree_folders() {
        let f = |id, parentid| crate::api::FolderEntry {
            id,
            name: if id == 1 {
                "/".into()
            } else {
                format!("f{id}")
            },
            parentid,
        };
        // 5 and 6 are each other's parent: never reached from 2, no loop.
        let folders = [
            f(1, 0),
            f(2, 1),
            f(3, 2),
            f(4, 3),
            f(7, 2),
            f(8, 1),
            f(5, 6),
            f(6, 5),
        ];
        assert_eq!(upload_dir::subtree_folders(&folders, 2), [2, 3, 7, 4]);
        assert_eq!(upload_dir::subtree_folders(&folders, 5), [5, 6]);
        assert_eq!(upload_dir::subtree_folders(&folders, 9), Vec::<u64>::new());
        assert_eq!(upload_dir::subtree_folders(&folders, 1).len(), 6);
    }

    #[cfg(unix)]
    #[test]
    fn test_pipes_and_devices_are_skipped() {
        // A FIFO (reading it waits forever) and a link to a device
        // (`/dev/zero` never ends): skipped by the walk and by the zip.
        let tmp = std::env::temp_dir().join(format!("o2-special-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(tmp.join("a.txt"), b"hi").unwrap();
        let fifo = std::ffi::CString::new(tmp.join("pipe").to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        std::os::unix::fs::symlink("/dev/zero", tmp.join("zeros")).unwrap();
        let mut entries = Vec::new();
        let mut skipped = 0;
        walk_dir(&tmp, &mut entries, &mut skipped).unwrap();
        let files: Vec<String> = entries
            .iter()
            .filter(|(_, dir)| !dir)
            .map(|(p, _)| p.strip_prefix(&tmp).unwrap().display().to_string())
            .collect();
        assert_eq!(files, vec!["a.txt".to_string()]);
        let zip_path = std::env::temp_dir().join(format!("o2-special-{}.zip", std::process::id()));
        zipup::build_zip(&tmp, &zip_path).unwrap();
        let names: Vec<String> = zip::ZipArchive::new(std::fs::File::open(&zip_path).unwrap())
            .unwrap()
            .file_names()
            .filter_map(|n| n.ok().map(|n| n.into_owned()))
            .collect();
        assert_eq!(names, vec!["a.txt".to_string()]);
        let _ = std::fs::remove_dir_all(&tmp);
        let _ = std::fs::remove_file(&zip_path);
    }

    #[cfg(unix)]
    #[test]
    fn test_broken_links_are_skipped() {
        // #61: a link to something gone (a venv's removed interpreter) is
        // skipped by the walk and by the zip, not fatal.
        let tmp = std::env::temp_dir().join(format!("o2-broken-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("bin")).unwrap();
        std::fs::write(tmp.join("a.txt"), b"hi").unwrap();
        std::os::unix::fs::symlink("/does/not/exist", tmp.join("bin/python")).unwrap();
        std::os::unix::fs::symlink(tmp.join("a.txt"), tmp.join("ok-link.txt")).unwrap();
        let mut entries = Vec::new();
        let mut skipped = 0;
        walk_dir(&tmp, &mut entries, &mut skipped).unwrap();
        let files: Vec<String> = entries
            .iter()
            .filter(|(_, d)| !d)
            .map(|(p, _)| p.strip_prefix(&tmp).unwrap().display().to_string())
            .collect();
        assert!(files.contains(&"a.txt".to_string()), "{files:?}");
        // A link to a file that exists is still followed.
        assert!(files.contains(&"ok-link.txt".to_string()), "{files:?}");
        assert!(!files.iter().any(|f| f.ends_with("python")), "{files:?}");
        let zip_path =
            std::env::temp_dir().join(format!("o2-broken-link-{}.zip", std::process::id()));
        zipup::build_zip(&tmp, &zip_path).unwrap();
        let names: Vec<String> = zip::ZipArchive::new(std::fs::File::open(&zip_path).unwrap())
            .unwrap()
            .file_names()
            .filter_map(|n| n.ok().map(|n| n.into_owned()))
            .collect();
        assert!(names.contains(&"a.txt".to_string()), "{names:?}");
        assert!(!names.iter().any(|n| n.ends_with("python")), "{names:?}");
        let _ = std::fs::remove_dir_all(&tmp);
        let _ = std::fs::remove_file(&zip_path);
    }

    #[tokio::test]
    async fn test_waits_while_o2_validates() {
        use std::time::Duration;
        let validating = || {
            O2Error::api_coded(
                "MED-1017",
                "Delete failed: Operation forbidden on a media not yet validated (MED-1017)",
            )
        };
        // O2 still checking the file for a while: waited for, then done.
        let mut tries = 0;
        let result = waiting_for_validation(
            "a.txt",
            Duration::from_secs(5),
            Duration::from_millis(5),
            || {
                tries += 1;
                let r = if tries < 4 {
                    Err(validating())
                } else {
                    Ok(tries)
                };
                async move { r }
            },
        )
        .await;
        assert_eq!(result.unwrap(), 4);
        // Any other error is not waited for.
        let mut tries = 0;
        let result: Result<(), O2Error> = waiting_for_validation(
            "a.txt",
            Duration::from_secs(5),
            Duration::from_millis(5),
            || {
                tries += 1;
                async { Err(O2Error::api("Delete failed: no such file")) }
            },
        )
        .await;
        assert!(result.is_err());
        assert_eq!(tries, 1);
        // Still validating after the patience runs out: the error comes back.
        let result: Result<(), O2Error> = waiting_for_validation(
            "a.txt",
            Duration::from_millis(30),
            Duration::from_millis(10),
            || async { Err(validating()) },
        )
        .await;
        assert!(result.unwrap_err().to_string().contains("MED-1017"));
    }
    use super::*;

    #[test]
    fn test_fix_item() {
        let item = |e: serde_json::Value| upload::fix_item(e);
        let v = item(serde_json::json!({ "path": "a.jpg", "problem": "extension", "fixed": true }));
        assert_eq!(v["action"], "fixed");
        assert!(Path::new(v["local"].as_str().unwrap()).is_absolute());
        assert!(v.get("path").is_none() && v.get("fixed").is_none());
        let v = item(serde_json::json!({ "path": "a.jpg", "fixed": false }));
        assert_eq!(v["action"], "found");
        let v =
            item(serde_json::json!({ "path": "a.jpg", "fixed": false, "error": "b.jpg exists" }));
        assert_eq!(v["action"], "failed");
        assert_eq!(v["error"]["code"], "invalid");
        assert!(v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("b.jpg exists"));
    }

    #[test]
    fn test_changed_value() {
        let v = changed_value(
            "file",
            "moved",
            &[5],
            "a.jpg",
            "/B/a.jpg",
            Some(2),
            "/A/a.jpg",
            "a.jpg",
        );
        assert_eq!(
            v["from"],
            serde_json::json!({ "path": "/A/a.jpg", "name": "a.jpg" })
        );
        assert_eq!(
            (v["action"].as_str(), v["path"].as_str()),
            (Some("moved"), Some("/B/a.jpg"))
        );
        assert!(v.get("reason").is_none());
        let v = changed_value("folder", "skipped", &[5], "A", "/A", Some(1), "/A", "A");
        assert_eq!(v["reason"], "same");
        assert!(v.get("from").is_none());
    }

    #[test]
    fn test_upload_item() {
        let root = std::env::temp_dir();
        // A file in parts, from upload-dir: `ids`, `rel`, `path`, absolute
        // `local`; schema 1's fields gone.
        let e = serde_json::json!({
            "local": "sub/a.bin", "name": "a.bin", "folderid": 9, "size": 5,
            "skipped": false, "action": "uploaded", "parts": [1, 2], "ids": [1, 2],
        });
        let v = upload_item(e, Some(&root), Some("/Fotos/pics"));
        assert_eq!(v["kind"], "file");
        assert_eq!(v["ids"], serde_json::json!([1, 2]));
        assert_eq!(v["rel"], "sub/a.bin");
        assert_eq!(v["path"], "/Fotos/pics/sub/a.bin");
        assert!(Path::new(v["local"].as_str().unwrap()).is_absolute());
        assert!(v["local"].as_str().unwrap().ends_with("a.bin"));
        for gone in ["parts", "id", "skipped", "dry_run", "empty"] {
            assert!(v.get(gone).is_none(), "{gone}");
        }
        // The common fields first, in the schema's order.
        let keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
        assert_eq!(
            keys[..9],
            ["kind", "action", "ids", "name", "path", "folderid", "local", "rel", "size"]
        );
        // Skips say why; a dry run's words are a real run's.
        for (was, action, reason) in [
            ("skipped", "skipped", Some("same")),
            ("unchanged", "skipped", Some("same")),
            ("older", "skipped", Some("older")),
            ("differs", "skipped", Some("differs")),
            ("empty", "skipped", Some("empty")),
            ("upload", "uploaded", None),
            ("update", "updated", None),
            ("resume", "resumed", None),
            ("failed", "failed", None),
        ] {
            let e = serde_json::json!({ "local": "a", "name": "a", "action": was, "id": 3 });
            let v = upload_item(e, None, Some("/"));
            assert_eq!(v["action"], action, "{was}");
            assert_eq!(v["reason"].as_str(), reason, "{was}");
            assert_eq!(v["ids"], serde_json::json!([3]), "{was}");
            assert_eq!(v["path"], "/a");
        }
        // An empty image of a dry run has no action of its own.
        let v = upload_item(
            serde_json::json!({ "local": "e.jpg", "empty": true }),
            None,
            None,
        );
        assert_eq!(
            (v["action"].as_str(), v["reason"].as_str()),
            (Some("skipped"), Some("empty"))
        );
        assert_eq!(v["ids"], serde_json::json!([]));
        assert!(v.get("path").is_none());
        // A conflict: what is there, and its error as an object.
        let e = serde_json::json!({
            "local": "a", "name": "a", "action": "conflict", "error": "taken",
            "cloud": { "size": 4, "modified": null, "parts": [7, 8] }, "replaces": [5],
        });
        let v = upload_item(e, None, Some("/"));
        assert_eq!(v["existing"]["ids"], serde_json::json!([7, 8]));
        assert_eq!(v["existing"]["size"], 4);
        assert_eq!(v["replaced"], serde_json::json!([5]));
        assert_eq!(v["error"]["code"], "conflict");
        assert_eq!(v["error"]["message"], "taken");
        assert!(v.get("cloud").is_none());
        // An error already an object is kept.
        let err = O2Error::api_status(reqwest::StatusCode::BAD_GATEWAY, "x").item_json();
        let e = serde_json::json!({ "local": "a", "action": "failed", "error": err });
        assert_eq!(upload_item(e, None, None)["error"]["status"], 502);
    }

    /// A SAPI code is the same with any status.
    #[test]
    fn test_sapi_code_with_any_status() {
        let coded = O2Error::api_coded("MED-1022", "Delete failed: (MED-1022)");
        assert!(is_sapi_code(&coded, "MED-1022"));
        assert!(!is_sapi_code(&coded, "MED-1025"));
        let text_only = O2Error::api("Delete failed: (MED-1022)");
        assert!(!is_sapi_code(&text_only, "MED-1022"));
    }

    /// A rejected upload says why, keeping the error's kind.
    #[test]
    fn test_explain_rejection() {
        let dir = tempfile::tempdir().unwrap();
        let heic = dir.path().join("photo.jpg");
        let mut bytes = b"\x00\x00\x00\x18ftypheic\x00\x00\x00\x00mif1heic".to_vec();
        bytes.extend([7u8; 2000]);
        std::fs::write(&heic, &bytes).unwrap();
        let rejected = || O2Error::api_coded("MED-1050", "Upload failed: not supported (MED-1050)");
        let e = explain_rejection(rejected(), &heic);
        assert!(e.to_string().contains("named .jpg"), "{e}");
        assert!(
            e.to_string()
                .contains("Upload failed: not supported (MED-1050)"),
            "{e}"
        );
        assert_eq!(e.sapi_code(), Some("MED-1050"));
        // Another code, or a file that is what it says: as it was.
        let other = O2Error::api_coded("MED-1004", "Quota exceeded (MED-1004)");
        assert_eq!(
            explain_rejection(other, &heic).to_string(),
            "API error: Quota exceeded (MED-1004)"
        );
        let txt = dir.path().join("a.txt");
        std::fs::write(&txt, b"hello").unwrap();
        assert_eq!(
            explain_rejection(rejected(), &txt).to_string(),
            rejected().to_string()
        );
        // Not an API error: untouched.
        assert!(matches!(
            explain_rejection(O2Error::NotLoggedIn, &heic),
            O2Error::NotLoggedIn
        ));
    }

    #[test]
    fn test_build_zip_produces_readable_archive() {
        let tmp = std::env::temp_dir().join(format!("o2cli_test_zip_{}", std::process::id()));
        let src = tmp.join("src");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("a.txt"), b"hello").unwrap();
        std::fs::write(src.join("sub").join("b.txt"), b"world").unwrap();

        let zip_path = tmp.join("out.zip");
        let size = zipup::build_zip(&src, &zip_path).unwrap();
        assert_eq!(size, std::fs::metadata(&zip_path).unwrap().len());

        let mut archive = zip::ZipArchive::new(std::fs::File::open(&zip_path).unwrap()).unwrap();
        let mut names: Vec<String> = archive
            .file_names()
            .map(|n| n.unwrap().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, vec!["a.txt", "sub/b.txt"]);

        let mut contents = String::new();
        std::io::Read::read_to_string(&mut archive.by_name("sub/b.txt").unwrap(), &mut contents)
            .unwrap();
        assert_eq!(contents, "world");

        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn test_safe_local_file_name() {
        assert_eq!(
            safe_local_file_name("photo.jpg", false).as_deref(),
            Some("photo.jpg")
        );
        assert_eq!(
            safe_local_file_name("../../.bashrc", false).as_deref(),
            Some(".bashrc")
        );
        assert_eq!(
            safe_local_file_name("/etc/passwd", false).as_deref(),
            Some("passwd")
        );
        assert_eq!(
            safe_local_file_name("..\\evil.exe", false).as_deref(),
            Some("evil.exe")
        );
        assert_eq!(safe_local_file_name("", false), None);
        assert_eq!(safe_local_file_name("..", false), None);
        assert_eq!(safe_local_file_name("dir/", false), None);
        // Names Windows can't hold, whatever the system the test runs on:
        // a `:` would write into a stream of another file, `D:x` onto
        // another drive, `CON` into the console.
        let win = |n| safe_local_file_name(n, true);
        assert_eq!(win("foto:1.jpg").as_deref(), Some("foto_1.jpg"));
        assert_eq!(win("D:x.bin").as_deref(), Some("D_x.bin"));
        assert_eq!(win("CON.txt").as_deref(), Some("_CON.txt"));
        assert_eq!(win("nul").as_deref(), Some("_nul"));
        assert_eq!(win("a?b*c\"<d>|.txt").as_deref(), Some("a_b_c__d__.txt"));
        assert_eq!(win("informe. ").as_deref(), Some("informe"));
        assert_eq!(win("...").as_deref(), None);
        assert_eq!(win("0.bin").as_deref(), Some("0.bin"));
        assert_eq!(win("Viaje 😀.jpg").as_deref(), Some("Viaje 😀.jpg"));
        // Elsewhere those are ordinary characters; control ones never are.
        assert_eq!(
            safe_local_file_name("foto:1.jpg", false).as_deref(),
            Some("foto:1.jpg")
        );
        assert_eq!(
            safe_local_file_name("a\tb.txt", false).as_deref(),
            Some("a_b.txt")
        );
    }

    fn media(
        id: u64,
        name: &str,
        folder: u64,
        size: u64,
        md: u64,
        date: u64,
    ) -> crate::api::MediaItem {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": name, "folderid": folder, "size": size,
            "modificationdate": md, "date": date,
        }))
        .unwrap()
    }

    #[test]
    fn test_is_numbered_copy() {
        assert!(is_numbered_copy("a (1).txt", "a.txt"));
        assert!(is_numbered_copy("a (12).txt", "a.txt"));
        assert!(is_numbered_copy("p.zip (2).001", "p.zip.001"));
        assert!(is_numbered_copy("noext (3)", "noext"));
        for c in [
            "a.txt",
            "a (x).txt",
            "a ().txt",
            "a(1).txt",
            "b (1).txt",
            "a (1).jpg",
        ] {
            assert!(!is_numbered_copy(c, "a.txt"), "{c}");
        }
    }

    #[test]
    fn test_landed() {
        let want = LandedWant {
            folder: 7,
            name: "x.zip.003".into(),
            renamed_too: false,
            size: 100,
            sent_ms: 50_000,
            not_these: [9].into_iter().collect(),
        };
        let since = 1_000;
        let good = media(20, "x.zip.003", 7, 100, 50_000, 2_000);
        assert_eq!(landed(std::slice::from_ref(&good), &want, since), Some(20));
        // The date sent within 2 s; the oldest of two.
        let near = media(15, "x.zip.003", 7, 100, 51_500, 3_000);
        assert_eq!(landed(&[good.clone(), near], &want, since), Some(15));
        for wrong in [
            media(21, "x.zip.004", 7, 100, 50_000, 2_000),
            media(21, "x.zip.003", 8, 100, 50_000, 2_000),
            media(21, "x.zip.003", 7, 99, 50_000, 2_000),
            media(21, "x.zip.003", 7, 100, 53_000, 2_000),
            // Uploaded before this piece started: an earlier copy.
            media(21, "x.zip.003", 7, 100, 50_000, 999),
            // An old copy being replaced: never.
            media(9, "x.zip.003", 7, 100, 50_000, 2_000),
            // Renamed by the server, when that isn't expected.
            media(21, "x.zip (1).003", 7, 100, 50_000, 2_000),
        ] {
            assert_eq!(
                landed(std::slice::from_ref(&wrong), &want, since),
                None,
                "{wrong:?}"
            );
        }
        // Without its dates it can't be told: not taken.
        let mut no_dates = good.clone();
        no_dates.date = None;
        assert_eq!(landed(&[no_dates], &want, since), None);
        let mut no_md = good;
        no_md.modificationdate = None;
        assert_eq!(landed(&[no_md], &want, since), None);
        // A numbered copy when the server may name it so.
        let renamed = LandedWant {
            renamed_too: true,
            name: "a.jpg".into(),
            ..want
        };
        assert_eq!(
            landed(
                &[media(30, "a (1).jpg", 7, 100, 50_000, 2_000)],
                &renamed,
                since
            ),
            Some(30)
        );
        // Its very name before a numbered copy, even an older one.
        assert_eq!(
            landed(
                &[
                    media(30, "a (1).jpg", 7, 100, 50_000, 2_000),
                    media(31, "a.jpg", 7, 100, 50_000, 2_000)
                ],
                &renamed,
                since
            ),
            Some(31)
        );
    }

    #[test]
    fn test_landed_patience() {
        let p = |b: u64| patience_for(b).as_secs();
        assert_eq!(p(0), 120);
        assert_eq!(p(1_000_000_000), 360);
        assert_eq!(p(4_000_000_000), 1080);
        assert_eq!(p(10_000_000_000), 1200);
    }

    #[tokio::test(start_paused = true)]
    async fn test_poll_landed() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let patience = std::time::Duration::from_secs(300);
        // Found on the 3rd try (after 10 + 20 + 40 s).
        let tries = AtomicUsize::new(0);
        let start = tokio::time::Instant::now();
        let found = poll_landed(patience, || async {
            let n = tries.fetch_add(1, Ordering::Relaxed) + 1;
            Ok((n == 3).then_some(42))
        })
        .await
        .unwrap();
        assert_eq!(found, Some(42));
        assert_eq!(start.elapsed().as_secs(), 70);
        // Never: None once the patience is over, errors tried again.
        let start = tokio::time::Instant::now();
        let found = poll_landed(patience, || async { Err(O2Error::api("busy")) })
            .await
            .unwrap();
        assert_eq!(found, None);
        assert_eq!(start.elapsed().as_secs(), 300);
        // A lost session stops it at once.
        let start = tokio::time::Instant::now();
        let lost = poll_landed(patience, || async { Err(O2Error::SessionExpired) }).await;
        assert!(matches!(lost, Err(O2Error::SessionExpired)));
        assert_eq!(start.elapsed().as_secs(), 10);
    }

    #[test]
    fn test_find_folder_accents() {
        let f = |id, name: &str, parentid| crate::api::FolderEntry {
            id,
            name: name.into(),
            parentid,
        };
        let (nfc, nfd) = ("canci\u{f3}n", "cancio\u{301}n");
        let folders = vec![f(1, "/", 0), f(5, nfc, 1), f(6, "otra", 1)];
        // A decomposed local name finds the composed folder, and the other
        // way round; not in another parent, and not with `exact`.
        assert_eq!(find_folder(&folders, nfd, 1), Some(5));
        assert_eq!(find_folder(&folders, nfc, 1), Some(5));
        assert_eq!(find_folder(&folders, nfd, 6), None);
        assert!(find_folder_entry(&folders, nfd, 1, true).is_none());
        assert_eq!(
            find_folder_entry(&folders, nfc, 1, true).map(|f| f.id),
            Some(5)
        );
        // Case still counts.
        assert_eq!(find_folder(&folders, "Canci\u{f3}n", 1), None);
        // Both in the cloud: the very name first, else the composed one,
        // else the oldest.
        let twins = vec![f(1, "/", 0), f(7, nfd, 1), f(9, nfc, 1)];
        assert_eq!(find_folder(&twins, nfd, 1), Some(7));
        assert_eq!(find_folder(&twins, nfc, 1), Some(9));
        let other = "cancio\u{301}n\u{1F600}";
        assert_eq!(find_folder(&twins, other, 1), Some(7));
        let three = vec![
            f(1, "/", 0),
            f(5, "e\u{301}e\u{301}", 1),
            f(9, "\u{e9}\u{e9}", 1),
        ];
        assert_eq!(find_folder(&three, "e\u{301}\u{e9}", 1), Some(9));
        let decomposed = vec![
            f(1, "/", 0),
            f(8, "e\u{301}e\u{301}", 1),
            f(4, "e\u{301}\u{e9}", 1),
        ];
        assert_eq!(find_folder(&decomposed, "\u{e9}\u{e9}", 1), Some(4));
    }

    #[test]
    fn test_accent_twins() {
        let e = |p: &str, d| (PathBuf::from(p), d);
        let entries = vec![
            e("/l/a", true),
            e("/l/a/cancio\u{301}n.txt", false),
            e("/l/a/canci\u{f3}n.txt", false),
            // A folder of that name isn't a file's twin.
            e("/l/a/canci\u{f3}n", true),
            e("/l/a/sub", true),
            e("/l/a/sub/canci\u{f3}n.txt", false),
            // A folder and a file are apart in the cloud.
            e("/l/a/sub/cancio\u{301}n.txt", true),
            // Kept as one by O2 Cloud (emoji): not this, said elsewhere.
            e("/l/a/x \u{1F600}.txt", false),
            e("/l/a/x \u{1F389}.txt", false),
        ];
        let twins = accent_twins(&entries);
        let mut got: Vec<_> = twins
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        got.sort();
        assert_eq!(
            got,
            vec!["/l/a/cancio\u{301}n.txt", "/l/a/canci\u{f3}n.txt"]
        );
    }

    #[test]
    fn test_spelling() {
        let (nfc, nfd) = ("canci\u{f3}n.txt", "cancio\u{301}n.txt");
        let mut existing = ExistingFiles::new();
        existing.add(1, nfc.into(), 4, 10);
        // Matched under the cloud's name, from either side.
        assert_eq!(existing.spelling(Some(1), nfd, false), nfc);
        assert_eq!(existing.spelling(Some(1), nfc, false), nfc);
        // A sibling twin locally: as it is.
        assert_eq!(existing.spelling(Some(1), nfd, true), nfd);
        // Not there: composed, emoji kept (O2 Cloud drops them itself).
        assert_eq!(existing.spelling(Some(2), nfd, false), nfc);
        assert_eq!(existing.spelling(None, nfd, false), nfc);
        assert_eq!(
            existing.spelling(None, "e\u{301} \u{1F600}.txt", false),
            "\u{e9} \u{1F600}.txt"
        );
        // Its very name with emoji: as it is, as before.
        assert_eq!(
            existing.spelling(Some(1), "canci\u{f3}n\u{1F600}.txt", false),
            "canci\u{f3}n\u{1F600}.txt"
        );
        // In parts: the parts' base name counts (decomposed in the cloud).
        existing.add(1, "bige\u{301}.iso.001".into(), 9, 20);
        existing.add(1, "bige\u{301}.iso.002".into(), 9, 21);
        assert_eq!(
            existing.spelling(Some(1), "big\u{e9}.iso", false),
            "bige\u{301}.iso"
        );
        // A third spelling locally: the composed one, though newer.
        let (nfd2, mixed, nfc2) = ("e\u{301}e\u{301}", "e\u{301}\u{e9}", "\u{e9}\u{e9}");
        let mut three = ExistingFiles::new();
        three.add(1, nfd2.into(), 1, 5);
        three.add(1, nfc2.into(), 1, 9);
        assert_eq!(three.spelling(Some(1), mixed, false), nfc2);
        // Both spellings in the cloud: the very one, else the composed,
        // else the oldest.
        let mut twins = ExistingFiles::new();
        twins.add(1, nfd.into(), 4, 30);
        twins.add(1, nfc.into(), 4, 31);
        assert_eq!(twins.spelling(Some(1), nfd, false), nfd);
        assert_eq!(twins.spelling(Some(1), nfc, false), nfc);
        // Its very name but for emoji: as it is, as before.
        assert_eq!(
            twins.spelling(Some(1), "canci\u{f3}n\u{1F600}.txt", false),
            "canci\u{f3}n\u{1F600}.txt"
        );
        assert_eq!(
            twins.spelling(Some(1), "canci\u{f3}n.TXT", false),
            "canci\u{f3}n.TXT"
        );
        let mut old = ExistingFiles::new();
        old.add(1, "e\u{301}e\u{301}".into(), 1, 50);
        old.add(1, "e\u{301}\u{e9}".into(), 1, 40);
        old.add(1, "e\u{301}\u{e9}".into(), 1, 60);
        assert_eq!(
            old.spelling(Some(1), "\u{e9}\u{e9}", false),
            "e\u{301}\u{e9}"
        );
        // The twins' files are not merged under one name.
        assert_eq!(twins.get(&(1, nfd.into())), Some(&vec![(4, 30)]));
        assert_eq!(twins.get(&(1, nfc.into())), Some(&vec![(4, 31)]));
    }

    #[test]
    fn test_folders_to_create_accents() {
        let f = |id, name: &str, parentid| crate::api::FolderEntry {
            id,
            name: name.into(),
            parentid,
        };
        // The cloud has /bk/canción/sub composed; locally decomposed.
        let folders = vec![
            f(1, "/", 0),
            f(2, "bk", 1),
            f(3, "canci\u{f3}n", 2),
            f(4, "sub", 3),
        ];
        let d = |p: &str| (PathBuf::from(p), true);
        let entries = vec![
            d("/l/bk"),
            d("/l/bk/cancio\u{301}n"),
            d("/l/bk/cancio\u{301}n/sub"),
            d("/l/bk/cancio\u{301}n/nueva"),
        ];
        let dir = Path::new("/l/bk");
        let none = HashSet::new();
        assert_eq!(
            folders_to_create(dir, &entries, Some("bk"), &folders, 1, &none),
            1
        );
        // Two new local folders differing only so: one, composed...
        let mut both = entries.clone();
        both.push(d("/l/bk/nu\u{e9}vo"));
        both.push(d("/l/bk/nue\u{301}vo"));
        assert_eq!(
            folders_to_create(dir, &both, Some("bk"), &folders, 1, &none),
            2
        );
        // ...but as twins, each its own.
        let twins = accent_twins(&both);
        assert_eq!(
            folders_to_create(dir, &both, Some("bk"), &folders, 1, &twins),
            3
        );
        // A twin matches only its very name in the cloud.
        let mut with_cloud = both.clone();
        with_cloud.push(d("/l/bk/canci\u{f3}n"));
        let twins = accent_twins(&with_cloud);
        assert_eq!(
            folders_to_create(dir, &with_cloud, Some("bk"), &folders, 1, &twins),
            5
        );
    }

    #[test]
    fn test_decide_accents() {
        // A local decomposed name, matched by its cloud spelling: the same
        // file, and a local `name.001` next to it is still not its part.
        // Here the cloud's is decomposed, the local one composed.
        let (nfd, nfc) = ("canci\u{f3}n.bin", "cancio\u{301}n.bin");
        let mut existing = ExistingFiles::new();
        existing.add(1, nfc.into(), 5, 10);
        // A part of this CLI's size (`part_size` below).
        existing.add(1, format!("{}.001", nfc), 100, 11);
        let mdates = HashMap::new();
        let name = existing.spelling(Some(1), nfd, false);
        assert_eq!(name, nfc);
        let opts = UploadOptions {
            skip_existing: true,
            jobs: 1,
            part_size: 100,
            whole_max: 100,
            update: true,
            dry_run: false,
            on_conflict: OnConflict::Skip,
            trash_duplicates: false,
            not_these: Vec::new(),
        };
        let siblings: HashSet<String> = [nfd.to_string(), format!("{}.001", nfd)]
            .iter()
            .map(|n| crate::util::match_key(n))
            .collect();
        assert!(matches!(
            decide(&name, 5, 0, Some(1), &existing, &mdates, &siblings, &opts),
            Decision::Unchanged
        ));
        // Without the local `name.001`, the cloud's is a part of it.
        let alone: HashSet<String> = [crate::util::match_key(nfd)].into();
        assert!(!matches!(
            decide(&name, 5, 0, Some(1), &existing, &mdates, &alone, &opts),
            Decision::Unchanged
        ));
    }

    #[test]
    fn test_folders_to_create() {
        let f = |id, name: &str, parentid| crate::api::FolderEntry {
            id,
            name: name.into(),
            parentid,
        };
        // The cloud has /bk and /bk/a; locally bk/{a/x, b/y/z}.
        let folders = vec![f(1, "/", 0), f(2, "bk", 1), f(3, "a", 2)];
        let d = |p: &str| (PathBuf::from(p), true);
        let entries = vec![
            d("/l/bk"),
            d("/l/bk/a"),
            d("/l/bk/a/x"),
            d("/l/bk/b"),
            d("/l/bk/b/y"),
            d("/l/bk/b/y/z"),
            (PathBuf::from("/l/bk/a/file.txt"), false),
        ];
        let dir = Path::new("/l/bk");
        // a/x, b, b/y, b/y/z.
        assert_eq!(
            folders_to_create(dir, &entries, Some("bk"), &folders, 1, &HashSet::new()),
            4
        );
        // Into a new top folder: everything, itself included.
        assert_eq!(
            folders_to_create(dir, &entries, Some("new"), &folders, 1, &HashSet::new()),
            6
        );
        // A root's contents go straight into the target (here /bk).
        assert_eq!(
            folders_to_create(dir, &entries, None, &folders, 2, &HashSet::new()),
            4
        );
        assert_eq!(
            folders_to_create(dir, &entries[..1], Some("bk"), &folders, 1, &HashSet::new()),
            0
        );
        // Two local names O2 Cloud keeps as one folder count once, and so
        // does what is inside them under one name.
        let twins = vec![
            d("/l/bk"),
            d("/l/bk/trip 📷"),
            d("/l/bk/trip 🎉"),
            d("/l/bk/trip 📷/day"),
            d("/l/bk/trip 🎉/day"),
        ];
        assert_eq!(
            folders_to_create(dir, &twins, Some("bk"), &folders, 1, &HashSet::new()),
            2
        );
    }

    #[test]
    fn test_folder_limit_problem() {
        let max = crate::api::MAX_FOLDERS;
        assert_eq!(folder_limit_problem(4, 0, max - 4), None);
        let m = folder_limit_problem(4, 0, max - 3).unwrap();
        assert!(
            m.contains("9997 new") && m.contains("FOL-1035") && !m.contains("trash"),
            "{m}"
        );
        assert_eq!(folder_limit_problem(4, 10, max - 14), None);
        let m = folder_limit_problem(4, 10, max - 13).unwrap();
        assert!(m.contains("10 in the trash"), "{m}");
        // pinta101's backup (discussion #76) into a nearly empty account.
        assert!(folder_limit_problem(4, 0, 34_803).is_some());
    }

    #[test]
    fn test_resolve_path() {
        let folders = vec![
            crate::api::FolderEntry {
                id: 1,
                name: "/".into(),
                parentid: 0,
            },
            crate::api::FolderEntry {
                id: 2,
                name: "docs".into(),
                parentid: 1,
            },
            crate::api::FolderEntry {
                id: 3,
                name: "images".into(),
                parentid: 2,
            },
        ];
        let folder_name: std::collections::HashMap<u64, String> =
            folders.iter().map(|f| (f.id, f.name.clone())).collect();

        assert_eq!(resolve_path(1, &folder_name, &folders), "/");
        assert_eq!(resolve_path(2, &folder_name, &folders), "/docs");
        assert_eq!(resolve_path(3, &folder_name, &folders), "/docs/images");
    }

    #[test]
    fn test_resolve_target_by_id() {
        let folders = vec![
            crate::api::FolderEntry {
                id: 1,
                name: "/".into(),
                parentid: 0,
            },
            crate::api::FolderEntry {
                id: 42,
                name: "stuff".into(),
                parentid: 1,
            },
        ];
        let folder_name: std::collections::HashMap<u64, String> =
            folders.iter().map(|f| (f.id, f.name.clone())).collect();

        assert_eq!(
            resolve_target(Some("42".into()), &folders, &folder_name).unwrap(),
            42
        );
        assert_eq!(resolve_target(None, &folders, &folder_name).unwrap(), 1);
    }

    #[test]
    fn test_resolve_target_by_id_not_found() {
        let folders = vec![
            crate::api::FolderEntry {
                id: 1,
                name: "/".into(),
                parentid: 0,
            },
            crate::api::FolderEntry {
                id: 42,
                name: "stuff".into(),
                parentid: 1,
            },
        ];
        let folder_name: std::collections::HashMap<u64, String> =
            folders.iter().map(|f| (f.id, f.name.clone())).collect();

        assert!(resolve_target(Some("999".into()), &folders, &folder_name).is_err());
    }

    #[test]
    fn test_resolve_target_by_path() {
        let folders = vec![
            crate::api::FolderEntry {
                id: 1,
                name: "/".into(),
                parentid: 0,
            },
            crate::api::FolderEntry {
                id: 2,
                name: "docs".into(),
                parentid: 1,
            },
            crate::api::FolderEntry {
                id: 3,
                name: "images".into(),
                parentid: 2,
            },
        ];
        let folder_name: std::collections::HashMap<u64, String> =
            folders.iter().map(|f| (f.id, f.name.clone())).collect();

        assert_eq!(
            resolve_target(Some("/docs".into()), &folders, &folder_name).unwrap(),
            2
        );
        assert_eq!(
            resolve_target(Some("/docs/images".into()), &folders, &folder_name).unwrap(),
            3
        );
    }

    #[test]
    fn test_resolve_target_not_found() {
        let folders = vec![crate::api::FolderEntry {
            id: 1,
            name: "/".into(),
            parentid: 0,
        }];
        let folder_name = std::collections::HashMap::from([(1u64, "/".into())]);

        assert!(resolve_target(Some("/nope".into()), &folders, &folder_name).is_err());
    }

    fn sample_tree() -> (
        Vec<crate::api::FolderEntry>,
        HashMap<u64, String>,
        Vec<crate::api::MediaItem>,
    ) {
        let folders = vec![
            crate::api::FolderEntry {
                id: 1,
                name: "/".into(),
                parentid: 0,
            },
            crate::api::FolderEntry {
                id: 2,
                name: "docs".into(),
                parentid: 1,
            },
            crate::api::FolderEntry {
                id: 3,
                name: "2024".into(),
                parentid: 1,
            },
        ];
        let folder_name = folders.iter().map(|f| (f.id, f.name.clone())).collect();
        let media: Vec<crate::api::MediaItem> = serde_json::from_str(
            r#"[
                {"id": 100, "name": "a.txt", "folderid": 2},
                {"id": 101, "name": "dup.txt", "folderid": 2},
                {"id": 102, "name": "dup.txt", "folderid": 3},
                {"id": 103, "name": "root.txt", "folderid": 1}
            ]"#,
        )
        .unwrap();
        (folders, folder_name, media)
    }

    #[test]
    fn test_resolve_target_numeric_name_fallback() {
        let (folders, folder_name, _) = sample_tree();
        // "2024" is not a folder ID, but it is a folder name under root.
        assert_eq!(
            resolve_target(Some("2024".into()), &folders, &folder_name).unwrap(),
            3
        );
        // A real ID still wins.
        assert_eq!(
            resolve_target(Some("2".into()), &folders, &folder_name).unwrap(),
            2
        );
    }

    #[test]
    fn test_find_file() {
        let (folders, folder_name, media) = sample_tree();
        let find = |t: &str| find_file(t, &folders, &folder_name, &media).map(|m| m.id);

        assert_eq!(find("a.txt").unwrap(), 100);
        assert_eq!(find("/docs/a.txt").unwrap(), 100);
        assert_eq!(find("/root.txt").unwrap(), 103);
        assert_eq!(find("/2024/dup.txt").unwrap(), 102);
        // Same bare name in two folders: refuse to guess.
        let err = find("dup.txt").unwrap_err().to_string();
        assert!(err.starts_with("'dup.txt' is ambiguous"), "{err}");
        assert!(err.contains("101           /docs/dup.txt"), "{err}");
        assert!(err.contains("102           /2024/dup.txt"), "{err}");
        assert!(find("missing.txt").is_err());
        assert!(find("/nope/a.txt").is_err());
        assert!(find("/2024/a.txt").is_err());
    }

    #[test]
    fn test_paths_with_accents() {
        let f = |id, name: &str, parentid| crate::api::FolderEntry {
            id,
            name: name.into(),
            parentid,
        };
        let (nfc, nfd) = ("canci\u{f3}n", "cancio\u{301}n");
        let folders = vec![
            f(1, "/", 0),
            f(2, nfc, 1),
            f(3, "D\u{fa}o", 1),
            f(4, "Due\u{301}", 1),
            f(5, "du\u{301}o", 1),
            f(6, "a\u{301}a\u{301}", 1),
            f(7, "\u{e1}\u{e1}", 1),
        ];
        let names: HashMap<u64, String> = folders.iter().map(|f| (f.id, f.name.clone())).collect();
        let at = |p: &str| resolve_target(Some(p.into()), &folders, &names).unwrap();
        // Either encoding finds the folder; case only after that.
        assert_eq!(at(&format!("/{}", nfd)), 2);
        assert_eq!(at(&format!("/{}", nfc)), 2);
        assert_eq!(at("/d\u{fa}o"), 5);
        // Twins: the composed one, though newer.
        assert_eq!(at("/a\u{301}\u{e1}"), 7);
        let files = vec![
            media(100, "a\u{f1}o.txt", 2, 1, 0, 0),
            media(101, "x\u{e9}.txt", 2, 1, 0, 0),
            media(102, "xe\u{301}.txt", 2, 1, 0, 0),
        ];
        let find = |t: &str| find_file(t, &folders, &names, &files).map(|m| m.id);
        // A path pasted from macOS, decomposed.
        assert_eq!(find(&format!("/{}/an\u{303}o.txt", nfd)).unwrap(), 100);
        assert_eq!(find("an\u{303}o.txt").unwrap(), 100);
        // The very name first; twins otherwise ambiguous.
        assert_eq!(find("xe\u{301}.txt").unwrap(), 102);
        assert_eq!(find("x\u{e9}.txt").unwrap(), 101);
        let mixed = vec![
            media(103, "\u{e1}\u{e1}", 2, 1, 0, 0),
            media(104, "a\u{301}a\u{301}", 2, 1, 0, 0),
        ];
        let err = find_file("a\u{301}\u{e1}", &folders, &names, &mixed).unwrap_err();
        assert!(err.to_string().contains("ambiguous"), "{err}");
    }

    #[test]
    fn test_shown_in_folder_puts_orphans_in_root() {
        let (folders, folder_name, _) = sample_tree();
        let media: Vec<crate::api::MediaItem> = serde_json::from_str(
            r#"[
                {"id": 1, "name": "in-docs", "folderid": 2},
                {"id": 2, "name": "no-folder"},
                {"id": 3, "name": "unknown-folder", "folderid": 999}
            ]"#,
        )
        .unwrap();
        let tree = Tree::new(&folders, &folder_name, &media);
        let shown = |folder: u64| -> Vec<u64> { tree.files_in(folder).map(|m| m.id).collect() };
        assert_eq!(shown(2), vec![1]);
        assert_eq!(shown(1), vec![2, 3]);
        assert_eq!(shown(3), Vec::<u64>::new());
    }

    #[test]
    fn test_resolve_item() {
        let (folders, folder_name, media) = sample_tree();
        let kind = |t: &str| match resolve_item(t, &folders, &folder_name, &media) {
            Ok(Item::Folder(id)) => format!("folder {id}"),
            Ok(Item::File(m)) => format!("file {}", m.id),
            Ok(Item::Parts(name, parts)) => format!("parts {} {}", name, parts.len()),
            Err(_) => "error".into(),
        };
        assert_eq!(kind("2"), "folder 2"); // folder ID
        assert_eq!(kind("103"), "file 103"); // file ID
        assert_eq!(kind("/docs"), "folder 2");
        assert_eq!(kind("2024"), "folder 3"); // numeric name, not an ID
        assert_eq!(kind("/docs/a.txt"), "file 100");
        assert_eq!(kind("root.txt"), "file 103");
        assert_eq!(kind("dup.txt"), "error"); // ambiguous
        assert_eq!(kind("/nope"), "error");
    }

    #[test]
    fn test_typed_ids_name_only_their_kind() {
        let (folders, folder_name, mut media) = sample_tree();
        // A file with a folder's ID (2), and one named like a typed ID.
        media.extend(
            serde_json::from_str::<Vec<crate::api::MediaItem>>(
                r#"[{"id": 2, "name": "two.txt", "folderid": 3},
                    {"id": 104, "name": "file:100", "folderid": 1}]"#,
            )
            .unwrap(),
        );
        let kind = |t: &str| match resolve_item(t, &folders, &folder_name, &media) {
            Ok(Item::Folder(id)) => format!("folder {id}"),
            Ok(Item::File(m)) => format!("file {}", m.id),
            Ok(Item::Parts(..)) => "parts".into(),
            Err(e) => format!("error {}", e.code()),
        };
        // A plain number: the folder first.
        assert_eq!(kind("2"), "folder 2");
        assert_eq!(kind("file:2"), "file 2");
        assert_eq!(kind("folder:2"), "folder 2");
        assert_eq!(kind("file:100"), "file 100");
        // What the prefix names, or nothing: no other kind, no name.
        assert_eq!(kind("folder:100"), "error not_found");
        assert_eq!(kind("file:3"), "error not_found");
        assert_eq!(kind("folder:2024"), "error not_found");
        assert_eq!(kind("file:999"), "error not_found");
        assert_eq!(kind("link:100"), "error invalid");
        // A name like a typed ID, by its path.
        assert_eq!(kind("/file:100"), "file 104");

        // Folders (destinations, `ls`): `folder:<id>` only.
        let folder = |t: &str| match resolve_target(Some(t.into()), &folders, &folder_name) {
            Ok(id) => format!("folder {id}"),
            Err(e) => format!("error {}", e.code()),
        };
        assert_eq!(folder("folder:3"), "folder 3");
        assert_eq!(folder("folder:100"), "error not_found");
        assert_eq!(folder("file:2"), "error invalid");
        assert_eq!(folder("link:2"), "error invalid");
    }

    #[test]
    fn test_resolve_item_takes_names_as_they_are() {
        let f = |id, name: &str, parentid| crate::api::FolderEntry {
            id,
            name: name.into(),
            parentid,
        };
        let folders = vec![
            f(1, "/", 0),
            f(2, "Fotos", 1),
            f(3, "Viaje", 2),
            f(4, "Docs", 1),
            f(5, "DOCS", 1),
            f(6, "README", 1),
        ];
        let folder_name: HashMap<u64, String> =
            folders.iter().map(|f| (f.id, f.name.clone())).collect();
        let media: Vec<crate::api::MediaItem> = vec![serde_json::from_value(
            serde_json::json!({"id": 100, "name": "readme", "folder": 1, "size": 3}),
        )
        .unwrap()];
        let kind = |t: &str| match resolve_item(t, &folders, &folder_name, &media) {
            Ok(Item::Folder(id)) => format!("folder {id}"),
            Ok(Item::File(m)) => format!("file {}", m.id),
            Ok(Item::Parts(..)) => "parts".into(),
            Err(e) => format!("error {} {}", e.code(), e),
        };
        // Exactly: found.
        assert_eq!(kind("/Fotos/Viaje"), "folder 3");
        // Another case: not deleted, shared or moved; the error says which.
        let e = kind("/Fotos/viaje");
        assert!(e.starts_with("error not_found"), "{e}");
        assert!(e.contains("/Fotos/Viaje/"), "{e}");
        // Two that differ only in case: which one isn't guessed.
        assert_eq!(kind("/Docs"), "folder 4");
        assert_eq!(kind("/DOCS"), "folder 5");
        assert!(
            kind("/docs").starts_with("error ambiguous"),
            "{}",
            kind("/docs")
        );
        // A file of that very name before a folder of another case.
        assert_eq!(kind("readme"), "file 100");
        assert_eq!(kind("README"), "folder 6");
        // Listing still takes a single other-case match.
        assert_eq!(
            resolve_target(Some("/fotos/viaje".into()), &folders, &folder_name).unwrap(),
            3
        );
        assert!(matches!(
            resolve_target(Some("/docs".into()), &folders, &folder_name),
            Err(O2Error::Ambiguous(_))
        ));
    }

    #[test]
    fn test_files_in_parts() {
        let m = |id: u64, name: &str, size: u64| -> crate::api::MediaItem {
            serde_json::from_value(serde_json::json!({
                "id": id, "name": name, "folder": 2, "size": size
            }))
            .unwrap()
        };
        let (folders, folder_name, _) = sample_tree();
        let p = DEFAULT_PART_SIZE;
        let media = vec![
            m(501, "big.iso.001", p),
            m(502, "big.iso.002", p),
            m(503, "big.iso.003", 7),
            m(504, "vol.7z.001", 100),
            m(505, "vol.7z.002", 50),
            m(506, "half.bin.001", p),
            m(507, "own", 5),
            m(508, "own.001", p),
            m(509, "own.002", 3),
        ];
        let refs: Vec<&crate::api::MediaItem> = media[..3].iter().collect();
        assert!(made_by_cli(&refs));
        assert!(made_by_cli(&[&m(501, "x.001", p - 3), &m(502, "x.002", 1)]));
        assert!(!made_by_cli(&[&media[3], &media[4]]));
        assert!(!made_by_cli(&refs[..1]));

        let kind = |t: &str| match resolve_item(t, &folders, &folder_name, &media) {
            Ok(Item::File(m)) => format!("file {}", m.id),
            Ok(Item::Parts(name, parts)) => format!("parts {} {}", name, parts.len()),
            Ok(Item::Folder(id)) => format!("folder {id}"),
            Err(e) => format!("error {}", e),
        };
        // By its own name: all its parts.
        assert_eq!(kind("/docs/big.iso"), "parts big.iso 3");
        assert_eq!(kind("/docs/vol.7z"), "parts vol.7z 2");
        // A CLI part on its own, by path: refused; by ID: fine.
        assert!(kind("/docs/big.iso.002").contains("part 2 of 3 of big.iso"));
        assert_eq!(kind("502"), "file 502");
        // Someone's own volumes, an incomplete set, and parts next to a
        // file of the same name are plain files.
        assert_eq!(kind("/docs/vol.7z.001"), "file 504");
        assert_eq!(kind("/docs/half.bin.001"), "file 506");
        assert_eq!(kind("/docs/own.001"), "file 508");
        assert!(kind("/docs/half.bin").starts_with("error"));

        assert!(name_taken(&media, "big.iso", &[]));
        assert!(!name_taken(&media, "big.iso", &[501, 502, 503]));
        assert!(name_taken(&media, "own", &[507]));
        assert!(!name_taken(&media, "other", &[]));
    }

    #[test]
    fn test_is_root_folder() {
        let (folders, _, _) = sample_tree();
        assert!(is_root_folder(1, &folders));
        assert!(!is_root_folder(2, &folders));
        assert!(!is_root_folder(999, &folders));
    }

    #[test]
    fn test_count_recursive() {
        let folders = vec![
            crate::api::FolderEntry {
                id: 1,
                name: "/".into(),
                parentid: 0,
            },
            crate::api::FolderEntry {
                id: 2,
                name: "docs".into(),
                parentid: 1,
            },
            crate::api::FolderEntry {
                id: 3,
                name: "images".into(),
                parentid: 2,
            },
        ];
        let media: Vec<crate::api::MediaItem> = serde_json::from_str(
            r#"[
                {"id": 100, "name": "a.txt", "folderid": 2, "size": 1},
                {"id": 101, "name": "b.txt", "folderid": 3, "size": 2},
                {"id": 102, "name": "c.txt", "folderid": 3, "size": 3}
            ]"#,
        )
        .unwrap();

        // Folder 2 ("docs") contains 1 direct file + 1 subfolder ("images"),
        // which itself contains 2 files.
        assert_eq!(count_recursive(2, &folders, &media), (3, 1));
        // Folder 3 ("images") has no subfolders, just 2 files.
        assert_eq!(count_recursive(3, &folders, &media), (2, 0));
        // Root has no direct files, only the "docs" subtree.
        assert_eq!(count_recursive(1, &folders, &media), (3, 2));
    }

    #[cfg(unix)]
    #[test]
    fn test_walk_dir_and_zip_skip_symlinked_dir_loops() {
        let tmp = std::env::temp_dir().join(format!("o2cli_test_symlink_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let src = tmp.join("src");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("sub").join("f.txt"), b"x").unwrap();
        std::fs::write(tmp.join("outside.txt"), b"linked").unwrap();
        // Directory link back to an ancestor (would recurse forever) and a
        // file link (should be followed).
        std::os::unix::fs::symlink(&src, src.join("sub").join("loop")).unwrap();
        std::os::unix::fs::symlink(tmp.join("outside.txt"), src.join("link.txt")).unwrap();

        let mut entries: Vec<(PathBuf, bool)> = Vec::new();
        let mut skipped = 0u32;
        walk_dir(&src, &mut entries, &mut skipped).unwrap();
        let mut files: Vec<_> = entries
            .iter()
            .filter(|(_, is_dir)| !is_dir)
            .map(|(p, _)| p.strip_prefix(&src).unwrap().to_string_lossy().into_owned())
            .collect();
        files.sort();
        assert_eq!(files, vec!["link.txt", "sub/f.txt"]);
        assert_eq!(local_stats(&entries).values().map(|s| s.0).sum::<u64>(), 7);

        let zip_path = tmp.join("out.zip");
        zipup::build_zip(&src, &zip_path).unwrap();
        let archive = zip::ZipArchive::new(std::fs::File::open(&zip_path).unwrap()).unwrap();
        assert_eq!(archive.len(), 2);

        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn test_walk_dir_skips_hidden_files_and_dirs() {
        let tmp = std::env::temp_dir().join(format!("o2cli_test_walk_dir_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join(".hidden")).unwrap();
        std::fs::write(tmp.join(".hidden").join("inner.txt"), b"secret").unwrap();
        std::fs::write(tmp.join("visible.txt"), b"public").unwrap();
        std::fs::write(tmp.join(".dotfile"), b"nope").unwrap();

        let mut entries: Vec<(PathBuf, bool)> = Vec::new();
        let mut skipped = 0u32;
        walk_dir(&tmp, &mut entries, &mut skipped).unwrap();

        let files: Vec<_> = entries
            .iter()
            .filter(|(_, is_dir)| !is_dir)
            .map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();

        assert_eq!(files, vec!["visible.txt".to_string()]);
        assert_eq!(skipped, 2); // .hidden/ dir and .dotfile

        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn test_walk_dir_skips_system_files() {
        let tmp = std::env::temp_dir().join(format!("o2cli_test_walk_sys_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.join("$RECYCLE.BIN")).unwrap();
        std::fs::write(tmp.join("Thumbs.db"), b"x").unwrap();
        std::fs::write(tmp.join("desktop.ini"), b"x").unwrap();
        std::fs::write(tmp.join("photo.jpg"), b"x").unwrap();

        let mut entries: Vec<(PathBuf, bool)> = Vec::new();
        let mut skipped = 0u32;
        walk_dir(&tmp, &mut entries, &mut skipped).unwrap();
        let files: Vec<_> = entries
            .iter()
            .filter(|(_, is_dir)| !is_dir)
            .map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(files, vec!["photo.jpg".to_string()]);
        assert_eq!(skipped, 3);

        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn test_upload_pieces() {
        let pieces = |name: &str, size, part| upload_pieces(name, size, part, part).unwrap();
        assert_eq!(pieces("a.iso", 10, 10), vec![("a.iso".into(), 0, 10)]);
        assert_eq!(pieces("empty", 0, 10), vec![("empty".into(), 0, 0)]);
        assert_eq!(
            pieces("a.iso", 25, 10),
            vec![
                ("a.iso.001".into(), 0, 10),
                ("a.iso.002".into(), 10, 10),
                ("a.iso.003".into(), 20, 5),
            ]
        );
        // An exact multiple gets smaller parts, so the last one is
        // still smaller than the others.
        assert_eq!(
            pieces("a.iso", 20, 10),
            vec![
                ("a.iso.001".into(), 0, 9),
                ("a.iso.002".into(), 9, 9),
                ("a.iso.003".into(), 18, 2),
            ]
        );
        for size in 11..400u64 {
            let p = pieces("f", size, 10);
            let (last, rest) = p.split_last().unwrap();
            assert!(rest.iter().all(|x| x.2 == p[0].2 && last.2 < x.2), "{size}");
            assert_eq!(p.iter().map(|x| x.2).sum::<u64>(), size);
        }
        // Too many parts is refused before building them.
        assert!(upload_pieces("huge", u64::MAX, 2, 2).is_err());
    }

    #[test]
    fn test_whole_up_to_the_limit() {
        // #113: a file of exactly 4 GiB (`split -b 4G`) goes up whole; one
        // byte more, in parts of the CLI's part size as before.
        let one = upload_pieces("x.000", MAX_WHOLE_SIZE, MAX_WHOLE_SIZE, DEFAULT_PART_SIZE);
        assert_eq!(one.unwrap(), vec![("x.000".into(), 0, MAX_WHOLE_SIZE)]);
        let p = upload_pieces("x", MAX_WHOLE_SIZE + 1, MAX_WHOLE_SIZE, DEFAULT_PART_SIZE).unwrap();
        assert_eq!(p.len(), 2);
        assert_eq!(p[0], ("x.001".into(), 0, DEFAULT_PART_SIZE));
        assert_eq!(p.iter().map(|x| x.2).sum::<u64>(), MAX_WHOLE_SIZE + 1);
        // Between the part size and the limit: whole now.
        let mid = DEFAULT_PART_SIZE + 1;
        assert_eq!(
            upload_pieces("m", mid, MAX_WHOLE_SIZE, DEFAULT_PART_SIZE)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn test_file_pieces_keeps_old_parts() {
        // A file of 250 bytes, whole up to 300, in parts of 100: before
        // (whole up to 100) it went up as big.001-003.
        let opts = UploadOptions {
            skip_existing: true,
            jobs: 1,
            part_size: 100,
            whole_max: 300,
            update: false,
            dry_run: false,
            on_conflict: OnConflict::Fail,
            trash_duplicates: false,
            not_these: Vec::new(),
        };
        let t = 1_600_000_000_000u64;
        let names = |p: Vec<(String, u64, u64)>| p.into_iter().map(|x| x.0).collect::<Vec<_>>();
        let none = HashSet::new();
        // Nothing there: whole.
        let empty = ExistingFiles::new();
        let p = file_pieces("big", 250, 1, &empty, &opts).unwrap();
        assert_eq!(names(p), vec!["big"]);
        // Its parts there, as an older version uploaded them: kept in
        // parts, and found as up already (not another version).
        let mut old = ExistingFiles::new();
        old.add(1, "big.001".into(), 100, 11);
        old.add(1, "big.002".into(), 100, 12);
        old.add(1, "big.003".into(), 50, 13);
        let p = file_pieces("big", 250, 1, &old, &opts).unwrap();
        assert_eq!(names(p), vec!["big.001", "big.002", "big.003"]);
        let mdates: HashMap<u64, u64> = [(11, t), (12, t), (13, t)].into_iter().collect();
        let d = decide("big", 250, t, Some(1), &old, &mdates, &none, &opts);
        assert_eq!(d, Decision::Unchanged);
        // Only part 1 there (cut short): resumed in parts.
        let mut cut = ExistingFiles::new();
        cut.add(1, "big.001".into(), 100, 11);
        cut.dates.insert(11, t);
        let d = decide("big", 250, t, Some(1), &cut, &mdates, &none, &opts);
        assert_eq!(d, Decision::Resume);
        // A whole copy there too: the file is whole.
        let mut both = ExistingFiles::new();
        both.add(1, "big".into(), 250, 10);
        both.add(1, "big.001".into(), 100, 11);
        assert_eq!(
            names(file_pieces("big", 250, 1, &both, &opts).unwrap()),
            vec!["big"]
        );
        // Someone's own big.001 (not of the CLI's part size): whole.
        let mut own = ExistingFiles::new();
        own.add(1, "big.001".into(), 7, 11);
        assert_eq!(
            names(file_pieces("big", 250, 1, &own, &opts).unwrap()),
            vec!["big"]
        );
        // Up to the part size, never in parts.
        assert_eq!(
            names(file_pieces("big", 90, 1, &old, &opts).unwrap()),
            vec!["big"]
        );
    }

    #[test]
    fn test_part_number() {
        assert_eq!(part_number("big.iso", "big.iso.001"), Some(1));
        assert_eq!(part_number("big.iso", "big.iso.120"), Some(120));
        assert_eq!(part_number("big.iso", "big.iso.000"), None);
        assert_eq!(part_number("big.iso", "big.iso.0001"), None);
        assert_eq!(part_number("big.iso", "big.iso.txt"), None);
        assert_eq!(part_number("big.iso", "big.isox001"), None);
        assert_eq!(part_number("big.iso", "other.iso.001"), None);
    }

    #[test]
    fn test_part_names_within_limit() {
        let ok = "a".repeat(250);
        assert!(upload_pieces(&ok, 250, 100, 100).is_ok());
        let long = "a".repeat(253); // fine whole, 257 bytes as `name.001`
        assert!(upload_pieces(&long, 50, 100, 100).is_ok());
        let err = upload_pieces(&long, 250, 100, 100).unwrap_err().to_string();
        assert!(err.contains("goes up in parts"), "{err}");
    }

    #[test]
    fn test_plain_path() {
        let p = |s: &str| plain_path(PathBuf::from(s)).display().to_string();
        assert_eq!(p(r"\\?\C:\Users\a\x.bin"), r"C:\Users\a\x.bin");
        assert_eq!(p(r"\\?\UNC\server\share\x"), r"\\server\share\x");
        assert_eq!(p("/home/a/x.bin"), "/home/a/x.bin");
    }

    #[test]
    fn test_aside_name() {
        assert_eq!(
            aside_name("nota.txt", 7).as_deref(),
            Some("nota.o2-replacing-7.txt")
        );
        assert_eq!(
            aside_name("big.iso.002", 9).as_deref(),
            Some("big.iso.o2-replacing-9.002")
        );
        assert_eq!(
            aside_name("README", 3).as_deref(),
            Some("README~o2-replacing-3")
        );
        assert_eq!(
            aside_name(".bashrc", 3).as_deref(),
            Some(".bashrc~o2-replacing-3")
        );
        // Too long with the mark: none (the upload goes beside it instead).
        assert_eq!(
            aside_name(&format!("{}.jpg", "a".repeat(245)), 123456789),
            None
        );
    }

    #[test]
    fn test_existing_parts_index() {
        let mut existing = ExistingFiles::new();
        existing.add(1, "f.002".into(), 10, 2);
        existing.add(1, "f.001".into(), 10, 1);
        existing.add(1, "f.txt".into(), 3, 3);
        existing.add(1, "f.0001".into(), 3, 4);
        existing.add(2, "f.003".into(), 10, 5);
        let parts: Vec<(usize, u64)> = existing
            .parts_of(1, "f")
            .into_iter()
            .map(|(n, found)| (n, found[0].1))
            .collect();
        assert_eq!(parts, [(1, 1), (2, 2)]);
        assert!(existing.parts_of(1, "g").is_empty());
        assert_eq!(split_part_name("a.b.010"), Some(("a.b", 10)));
        assert_eq!(split_part_name(".001"), None);
        assert_eq!(split_part_name("001"), None);
        assert_eq!(duplicate_name("a.txt"), "a (1).txt");
        assert_eq!(duplicate_name("README"), "README (1)");
        assert_eq!(duplicate_name(".bashrc"), ".bashrc (1)");
    }

    #[test]
    fn test_check_existing_parts() {
        let pieces = upload_pieces("f", 25, 10, 10).unwrap(); // 10, 10, 5
        let mut existing = ExistingFiles::new();
        // Nothing there: fine either way.
        assert!(check_existing_parts("f", &pieces, 1, &existing, false, None).is_ok());
        existing.insert((1, "f.001".into()), vec![(10, 100)]);
        existing.insert((2, "f.002".into()), vec![(10, 200)]); // other folder
                                                               // A part there without --skip-existing: refused.
        assert!(check_existing_parts("f", &pieces, 1, &existing, false, None).is_err());
        // Resuming the same file: fine.
        assert!(check_existing_parts("f", &pieces, 1, &existing, true, None).is_ok());
        // A part this file wouldn't upload, or of another size: refused.
        existing.insert((1, "f.004".into()), vec![(1, 400)]);
        assert!(check_existing_parts("f", &pieces, 1, &existing, true, None).is_err());
        existing.remove(&(1, "f.004".into()));
        existing.insert((1, "f.003".into()), vec![(7, 300)]);
        assert!(check_existing_parts("f", &pieces, 1, &existing, true, None).is_err());
        existing.remove(&(1, "f.003".into()));
        // Of the right size but another date: a part of an earlier
        // version, never joined with this one's.
        let t = 1_700_000_000_000;
        existing.dates.insert(100, t);
        assert!(check_existing_parts("f", &pieces, 1, &existing, true, Some(t)).is_ok());
        assert!(check_existing_parts("f", &pieces, 1, &existing, true, Some(t + 1500)).is_ok());
        assert!(check_existing_parts("f", &pieces, 1, &existing, true, Some(t + 60_000)).is_err());
        assert!(check_existing_parts("f", &pieces, 1, &existing, true, Some(t - 60_000)).is_err());
    }

    #[test]
    fn test_file_parts() {
        let parse =
            |json: &str| -> Vec<crate::api::MediaItem> { serde_json::from_str(json).unwrap() };
        let ids = |media: &[crate::api::MediaItem]| -> Result<Vec<u64>, O2Error> {
            let first = media
                .iter()
                .find(|m| m.name.as_deref() == Some("big.iso.001"))
                .unwrap();
            Ok(file_parts(first, "big.iso", media)?
                .iter()
                .map(|m| m.id)
                .collect())
        };

        // In order, from this folder only, other names ignored.
        let media = parse(
            r#"[
                {"id": 1, "name": "big.iso.001", "folderid": 2, "size": 10},
                {"id": 3, "name": "big.iso.003", "folderid": 2, "size": 5},
                {"id": 2, "name": "big.iso.002", "folderid": 2, "size": 10},
                {"id": 9, "name": "big.iso.004", "folderid": 5, "size": 10},
                {"id": 7, "name": "big.iso.0001", "folderid": 2, "size": 10},
                {"id": 8, "name": "big.iso.txt", "folderid": 2, "size": 10}
            ]"#,
        );
        assert_eq!(ids(&media).unwrap(), vec![1, 2, 3]);

        let err = |json: &str| ids(&parse(json)).unwrap_err().to_string();
        // A gap.
        let e = err(r#"[
                {"id": 1, "name": "big.iso.001", "folderid": 2, "size": 10},
                {"id": 3, "name": "big.iso.003", "folderid": 2, "size": 5}
            ]"#);
        assert!(e.contains("big.iso.002 is missing"), "{e}");
        // The last parts missing: the last one found is full size.
        let e = err(r#"[
                {"id": 1, "name": "big.iso.001", "folderid": 2, "size": 10},
                {"id": 2, "name": "big.iso.002", "folderid": 2, "size": 10}
            ]"#);
        assert!(e.contains("after big.iso.002 are missing"), "{e}");
        // A part from another upload.
        let e = err(r#"[
                {"id": 1, "name": "big.iso.001", "folderid": 2, "size": 10},
                {"id": 2, "name": "big.iso.002", "folderid": 2, "size": 8},
                {"id": 3, "name": "big.iso.003", "folderid": 2, "size": 5}
            ]"#);
        assert!(e.contains("big.iso.002 isn't the same size"), "{e}");
        // Sizes unknown: can't tell it is complete.
        let e = err(r#"[
                {"id": 1, "name": "big.iso.001", "folderid": 2},
                {"id": 2, "name": "big.iso.002", "folderid": 2}
            ]"#);
        assert!(e.contains("are missing"), "{e}");

        // Two parts with the same number: refuse to guess.
        let media = parse(
            r#"[
                {"id": 1, "name": "big.iso.001", "folderid": 2, "size": 10},
                {"id": 2, "name": "big.iso.002", "folderid": 2, "size": 5},
                {"id": 4, "name": "big.iso.002", "folderid": 2, "size": 5}
            ]"#,
        );
        assert!(matches!(ids(&media), Err(O2Error::Ambiguous(_))));
        let e = ids(&media).unwrap_err().to_string();
        assert!(e.contains("(IDs 2, 4)") && e.contains("o2cloud rm"), "{e}");
        // Reading the file: copies of one part with the same size and
        // date are taken once, the oldest; of another date, still refused.
        let read = |json: &str| -> Result<Vec<u64>, O2Error> {
            let media = parse(json);
            let first = media
                .iter()
                .find(|m| m.name.as_deref() == Some("big.iso.001"))
                .unwrap();
            Ok(file_parts_to_read(first, "big.iso", &media)?
                .iter()
                .map(|m| m.id)
                .collect())
        };
        assert_eq!(
            read(r#"[
                {"id": 1, "name": "big.iso.001", "folderid": 2, "size": 10, "modificationdate": 5000},
                {"id": 6, "name": "big.iso.001", "folderid": 2, "size": 10, "modificationdate": 5000},
                {"id": 2, "name": "big.iso.002", "folderid": 2, "size": 5, "modificationdate": 5000}
            ]"#)
            .unwrap(),
            vec![1, 2]
        );
        assert!(matches!(
            read(
                r#"[
                {"id": 1, "name": "big.iso.001", "folderid": 2, "size": 10, "modificationdate": 5000},
                {"id": 6, "name": "big.iso.001", "folderid": 2, "size": 10, "modificationdate": 9000},
                {"id": 2, "name": "big.iso.002", "folderid": 2, "size": 5, "modificationdate": 5000}
            ]"#
            ),
            Err(O2Error::Ambiguous(_))
        ));
    }

    fn list_opts() -> ListOptions {
        ListOptions {
            all: false,
            tree: false,
            folder_only: false,
            no_folder: false,
            sort: SortKey::Name,
            reverse: false,
            long: false,
            pattern: None,
            limit: None,
            json: false,
        }
    }

    #[test]
    fn test_glob_match() {
        assert!(glob_match("*.heic", "IMG_0616.HEIC"));
        assert!(glob_match("IMG_06??.*", "img_0616.heic"));
        assert!(glob_match("*", ""));
        assert!(glob_match("a*b*c", "aXXbYYc"));
        assert!(glob_match("exact.txt", "Exact.TXT"));
        assert!(!glob_match("*.heic", "IMG_0616.jpg"));
        assert!(!glob_match("IMG_06?.HEIC", "IMG_0616.HEIC"));
        assert!(!glob_match("a*b", "a"));
    }

    #[test]
    fn test_select_files_sort_filter_limit() {
        let media: Vec<crate::api::MediaItem> = serde_json::from_str(
            r#"[
                {"id": 1, "name": "b.jpg", "size": 30, "date": 5000, "creationdate": 1000},
                {"id": 2, "name": "A.jpg", "size": 10, "date": 2000},
                {"id": 3, "name": "c.mov", "size": 20, "date": 3000}
            ]"#,
        )
        .unwrap();
        let ids = |files: &[&crate::api::MediaItem]| files.iter().map(|m| m.id).collect::<Vec<_>>();

        // Name sort is case-insensitive
        let (files, total, size) = select_files(media.iter(), &list_opts());
        assert_eq!(ids(&files), [2, 1, 3]);
        assert_eq!((total, size), (3, 60));

        let opts = ListOptions {
            sort: SortKey::Size,
            reverse: true,
            ..list_opts()
        };
        assert_eq!(ids(&select_files(media.iter(), &opts).0), [1, 3, 2]);

        // Date prefers creationdate over the upload date
        let opts = ListOptions {
            sort: SortKey::Date,
            ..list_opts()
        };
        assert_eq!(ids(&select_files(media.iter(), &opts).0), [1, 2, 3]);

        // The totals count every match, not just the ones within the limit
        let opts = ListOptions {
            pattern: Some("*.jpg".into()),
            limit: Some(1),
            ..list_opts()
        };
        let (files, total, size) = select_files(media.iter(), &opts);
        assert_eq!(ids(&files), [2]);
        assert_eq!((total, size), (2, 40));
    }

    #[test]
    fn test_sort_by_added() {
        // 1 was added first but renamed last (its `date` moved on); 4 was
        // listed before O2 Cloud said when it was added.
        let media: Vec<crate::api::MediaItem> = serde_json::from_str(
            r#"[
                {"id": 1, "name": "a.jpg", "date": 9000, "uploaded": 1000, "creationdate": 500},
                {"id": 2, "name": "b.jpg", "date": 2000, "uploaded": 2000, "creationdate": 100},
                {"id": 3, "name": "c.jpg", "date": 3000, "uploaded": 3000, "creationdate": 900},
                {"id": 4, "name": "d.jpg", "date": 2500}
            ]"#,
        )
        .unwrap();
        let ids = |files: &[&crate::api::MediaItem]| files.iter().map(|m| m.id).collect::<Vec<_>>();
        let added = ListOptions {
            sort: SortKey::Added,
            ..list_opts()
        };
        assert_eq!(ids(&select_files(media.iter(), &added).0), [1, 2, 4, 3]);
        // Newest first, and the limit keeps the newest.
        let newest = ListOptions {
            reverse: true,
            limit: Some(2),
            ..added.clone()
        };
        assert_eq!(ids(&select_files(media.iter(), &newest).0), [3, 4]);
        // `-s date` still goes by when it was taken or created.
        let by_date = ListOptions {
            sort: SortKey::Date,
            ..list_opts()
        };
        assert_eq!(ids(&select_files(media.iter(), &by_date).0), [2, 1, 3, 4]);

        // `-l` shows the date sorted on.
        assert_eq!(shown_date(&media[0], &added), Some(1000));
        assert_eq!(shown_date(&media[0], &by_date), Some(500));
        assert_eq!(shown_date(&media[0], &list_opts()), Some(500));
        assert_eq!(shown_date(&media[3], &added), None);

        // JSON has both.
        let v = serde_json::to_value(file_item(&media[0], "/a".into())).unwrap();
        assert_eq!(v["date"], "1970-01-01T00:00:00Z");
        assert_eq!(v["added"], "1970-01-01T00:00:01Z");
        // Not said by O2 Cloud: null, not the last change.
        assert!(
            serde_json::to_value(file_item(&media[3], "/a".into())).unwrap()["added"].is_null()
        );
        let none: crate::api::MediaItem = serde_json::from_str(r#"{"id": 5}"#).unwrap();
        assert!(serde_json::to_value(file_item(&none, "/a".into())).unwrap()["added"].is_null());
    }

    #[test]
    fn test_change_line() {
        let up = |ids: Vec<u64>, parts: usize, skipped: usize, empty: bool| Uploaded {
            ids,
            parts,
            skipped,
            empty,
            sent: Vec::new(),
            trashed: Vec::new(),
            duplicates: Vec::new(),
        };
        let line = |o: Result<FileOutcome, O2Error>| change_line(&o, "sub/a.txt");
        assert_eq!(
            line(Ok(FileOutcome::Uploaded(up(vec![1], 0, 0, false)))).as_deref(),
            Some("  + sub/a.txt")
        );
        assert_eq!(
            line(Ok(FileOutcome::Uploaded(up(vec![1, 2, 3], 3, 0, false)))).as_deref(),
            Some("  + sub/a.txt (3 parts)")
        );
        assert_eq!(
            line(Ok(FileOutcome::Uploaded(up(vec![1, 2, 3], 3, 2, false)))).as_deref(),
            Some("  + sub/a.txt (resumed: 1 of 3 parts sent)")
        );
        assert_eq!(
            line(Ok(FileOutcome::Updated(up(vec![7], 0, 0, false), vec![1]))).as_deref(),
            Some("  ↻ sub/a.txt")
        );
        assert_eq!(
            line(Ok(FileOutcome::Updated(
                up(vec![7, 8], 2, 0, false),
                vec![1]
            )))
            .as_deref(),
            Some("  ↻ sub/a.txt (2 parts)")
        );
        // Nothing for what didn't change in the cloud.
        assert_eq!(
            line(Ok(FileOutcome::Uploaded(up(vec![1], 0, 1, false)))),
            None
        );
        assert_eq!(
            line(Ok(FileOutcome::Uploaded(up(vec![1, 2], 2, 2, false)))),
            None
        );
        assert_eq!(
            line(Ok(FileOutcome::Uploaded(up(vec![], 0, 0, true)))),
            None
        );
        assert_eq!(line(Ok(FileOutcome::Older(vec![1]))), None);
        assert_eq!(line(Ok(FileOutcome::Differs(vec![1], false))), None);
        assert_eq!(
            line(Ok(FileOutcome::Conflict(vec![1], false, 3, None))),
            None
        );
        assert_eq!(line(Err(O2Error::api("x"))), None);
    }

    #[test]
    fn test_folder_totals_and_subtree() {
        let (mut folders, _, _) = sample_tree();
        folders.push(crate::api::FolderEntry {
            id: 4,
            name: "deep".into(),
            parentid: 2,
        });
        let folder_name: HashMap<u64, String> =
            folders.iter().map(|f| (f.id, f.name.clone())).collect();
        let media: Vec<crate::api::MediaItem> = serde_json::from_str(
            r#"[
                {"id": 100, "name": "a.txt", "folderid": 2, "size": 5},
                {"id": 101, "name": "b.txt", "folderid": 4, "size": 7},
                {"id": 102, "name": "c.txt", "folderid": 3, "size": 1},
                {"id": 103, "name": "lost.txt", "folderid": 999, "size": 2}
            ]"#,
        )
        .unwrap();

        let tree = Tree::new(&folders, &folder_name, &media);
        assert_eq!(tree.totals(2), (2, 12));
        assert_eq!(tree.totals(4), (1, 7));
        // The root counts everything, including files whose folder is unknown
        assert_eq!(tree.totals(1), (4, 15));
        let under = |folder: u64| -> Vec<u64> { tree.files_under(folder).map(|m| m.id).collect() };
        assert_eq!(under(2), [100, 101]);
        assert_eq!(under(1), [100, 101, 102, 103]);
        assert_eq!(tree.path(4), "/docs/deep");
    }

    #[test]
    fn test_format_dates() {
        assert_eq!(format_date(Some(1705314645000)), "2024-01-15 10:30");
        assert_eq!(format_date_iso(Some(1705314645000)), "2024-01-15T10:30:45Z");
        assert_eq!(format_date_iso(None), serde_json::Value::Null);
    }

    #[test]
    fn test_validate_name() {
        assert_eq!(validate_name("  notes.pdf ").unwrap(), "notes.pdf");
        assert_eq!(validate_name("Fotos 2024").unwrap(), "Fotos 2024");
        for bad in ["", "   ", ".", "..", "a/b", "/x"] {
            assert!(validate_name(bad).is_err(), "{:?} should be rejected", bad);
        }
    }

    #[test]
    fn test_parse_storage_space() {
        let body: crate::api::StorageSpace = serde_json::from_str(
            r#"{"quota":10995116277760,"softdeleted":5011,"free":10982145637694,
                "used":12970640066,"nolimit":false,"individual":{"used":1,"softdeleted":2}}"#,
        )
        .unwrap();
        assert_eq!(body.quota, 10995116277760);
        assert_eq!(body.used, 12970640066);
        assert_eq!(body.softdeleted, 5011);
        assert!(!body.nolimit);
    }

    #[test]
    fn test_mirror_into_target() {
        let d = Path::new("/mnt/share");
        // A root (drive, network share) into a named folder: allowed.
        assert!(mirror_into_target(d, true, false).is_ok());
        // Never into the account's root, however it was given.
        let e = mirror_into_target(d, true, true).unwrap_err();
        assert!(e.contains("can't be the account's root"), "{e}");
        // A path that couldn't be resolved isn't taken for a root.
        let e = mirror_into_target(d, false, false).unwrap_err();
        assert!(e.contains("couldn't tell the name"), "{e}");
        // Which paths have no name of their own: the roots.
        assert_eq!(Path::new("/").file_name(), None);
        #[cfg(windows)]
        {
            assert_eq!(Path::new(r"\\?\UNC\Synology\Duplicati").file_name(), None);
            assert_eq!(Path::new(r"\\Synology\Duplicati\").file_name(), None);
            assert_eq!(Path::new(r"D:\").file_name(), None);
            assert!(Path::new(r"\\Synology\Duplicati\sub").file_name().is_some());
        }
    }

    #[test]
    fn test_mirror_limit_floor() {
        let file = |id| mirror::Deletion {
            path: format!("f{id}"),
            id,
            is_folder: false,
            files: 1,
            folders: 0,
        };
        // 3 of 4 files: under the 20-item floor of a named folder, but
        // over half of the folder a root is mirrored into.
        let plan = mirror::Plan {
            deletions: (1..=3).map(file).collect(),
            kept: Vec::new(),
            kept_renamed: Vec::new(),
            cloud_files: 4,
        };
        assert_eq!(mirror_limit(&plan, 1000, false, 20), None);
        assert!(mirror_limit(&plan, 1000, false, 0).is_some());
        // --delete-max lifts the half rule, not the count.
        assert_eq!(mirror_limit(&plan, 1000, true, 0), None);
        assert!(mirror_limit(&plan, 2, true, 0).is_some());
    }

    #[test]
    fn test_parts_there_twice() {
        let opts = |update| UploadOptions {
            skip_existing: true,
            jobs: 1,
            part_size: 100,
            whole_max: 100,
            update,
            dry_run: false,
            on_conflict: OnConflict::Skip,
            trash_duplicates: false,
            not_these: Vec::new(),
        };
        let t = 1_600_000_000_000u64;
        let pieces = upload_pieces("big", 250, 100, 100).unwrap(); // 100, 100, 50
        let none = HashSet::new();
        // Part 1 twice (same size and date), part 2 there: resumed with
        // the oldest copy; the other is extra.
        let mut existing = ExistingFiles::new();
        existing.insert((1, "big.001".into()), vec![(100, 12), (100, 11)]);
        existing.insert((1, "big.002".into()), vec![(100, 21)]);
        for id in [11, 12, 21] {
            existing.dates.insert(id, t);
        }
        let mdates: HashMap<u64, u64> = [(11, t), (12, t), (21, t)].into_iter().collect();
        let d = |existing: &ExistingFiles, update| {
            decide(
                "big",
                250,
                t,
                Some(1),
                existing,
                &mdates,
                &none,
                &opts(update),
            )
        };
        assert!(check_existing_parts("big", &pieces, 1, &existing, true, Some(t)).is_ok());
        assert_eq!(d(&existing, false), Decision::Resume);
        // With --update too: before, every part was trashed and the
        // whole file sent again.
        assert_eq!(d(&existing, true), Decision::Resume);
        assert_eq!(extra_part_copies("big", &pieces, 1, &existing), vec![12]);
        assert!(!parts_complete("big", &pieces, 1, &existing));
        // Complete, with part 1 twice: up already, also with --update.
        existing.insert((1, "big.003".into()), vec![(50, 31)]);
        existing.dates.insert(31, t);
        let mdates_all: HashMap<u64, u64> =
            [(11, t), (12, t), (21, t), (31, t)].into_iter().collect();
        assert!(parts_complete("big", &pieces, 1, &existing));
        for update in [false, true] {
            assert_eq!(
                decide(
                    "big",
                    250,
                    t,
                    Some(1),
                    &existing,
                    &mdates_all,
                    &none,
                    &opts(update)
                ),
                Decision::Unchanged
            );
        }
        // A copy of another date: not the same part. The error names it
        // and the IDs.
        existing.insert((1, "big.003".into()), vec![]);
        existing.remove(&(1, "big.003".into()));
        existing.dates.insert(12, t + 60_000);
        let e = check_existing_parts("big", &pieces, 1, &existing, true, Some(t)).unwrap_err();
        assert!(
            e.to_string()
                .contains("big.001 is in this folder 2 times (IDs 12, 11)"),
            "{e}"
        );
        assert_eq!(e.exit_code(), 5);
        // …and one of another size too.
        existing.dates.insert(12, t);
        existing.insert((1, "big.001".into()), vec![(100, 11), (90, 12)]);
        assert!(check_existing_parts("big", &pieces, 1, &existing, true, Some(t)).is_err());
        assert!(extra_part_copies("big", &pieces, 1, &existing).is_empty());
    }

    #[test]
    fn test_repeated_part_says_its_ids() {
        // `.001` twice, the copies a minute apart: not resumable, and said
        // with the part and the IDs, not as "another size" (#69).
        let opts = UploadOptions {
            skip_existing: true,
            jobs: 1,
            part_size: 100,
            whole_max: 100,
            update: false,
            dry_run: false,
            on_conflict: OnConflict::Fail,
            trash_duplicates: false,
            not_these: Vec::new(),
        };
        let t = 1_600_000_000_000u64;
        let mut existing = ExistingFiles::new();
        existing.insert((1, "big.001".into()), vec![(100, 11), (100, 12)]);
        existing.insert((1, "big.002".into()), vec![(100, 21)]);
        for (id, d) in [(11, t), (12, t + 60_000), (21, t)] {
            existing.dates.insert(id, d);
        }
        let mdates: HashMap<u64, u64> = [(11, t), (12, t + 60_000), (21, t)].into_iter().collect();
        let decision = decide(
            "big",
            250,
            t,
            Some(1),
            &existing,
            &mdates,
            &HashSet::new(),
            &opts,
        );
        assert!(matches!(decision, Decision::Differs { .. }), "{decision:?}");
        let m = repeated_parts_problem("big", 250, t, 1, &existing, &opts).unwrap();
        assert!(
            m.contains("big.001 is in this folder 2 times (IDs 11, 12)"),
            "{m}"
        );
        // Copies that agree: resumable, nothing to say.
        existing.dates.insert(12, t);
        assert_eq!(
            repeated_parts_problem("big", 250, t, 1, &existing, &opts),
            None
        );
        // A plain other version (no part twice): the usual conflict.
        let mut plain = ExistingFiles::new();
        plain.insert((1, "big.001".into()), vec![(90, 11)]);
        assert_eq!(
            repeated_parts_problem("big", 250, t, 1, &plain, &opts),
            None
        );
    }

    #[test]
    fn test_extra_file_copies() {
        // #70: one file there 3 times under its name, all alike.
        let parse =
            |json: &str| -> Vec<crate::api::MediaItem> { serde_json::from_str(json).unwrap() };
        let item = |id: u64, size: u64, date: Option<u64>, created: u64| {
            let date = date.map_or("null".to_string(), |d| d.to_string());
            format!(
                r#"{{"id": {id}, "name": "a.jpeg", "folderid": 1, "size": {size},
                    "modificationdate": {date}, "creationdate": {created}}}"#
            )
        };
        let list = |items: &[String]| parse(&format!("[{}]", items.join(",")));
        let t = 1_600_000_000_000u64;
        let alike = list(&[
            item(13, 9, Some(t), 7),
            item(11, 9, Some(t), 7),
            item(12, 9, Some(t), 7),
        ]);
        let extra = |media: &[crate::api::MediaItem], size: u64, local: Option<u64>| {
            extra_file_copies("a.jpeg", 1, size, local, &existing_files(media))
        };
        assert_eq!(extra(&alike, 9, Some(t)), vec![12, 13]);
        // Within the date window; the local name as O2 Cloud keeps it.
        assert_eq!(extra(&alike, 9, Some(t + MODIFY_WINDOW_MS)), vec![12, 13]);
        assert_eq!(
            extra_file_copies("\"a.jpeg\"", 1, 9, Some(t), &existing_files(&alike)),
            Vec::<u64>::new()
        );
        // None when anything differs: the local size or date, a copy's
        // size or date, a date missing; nor with one copy, or another folder.
        assert!(extra(&alike, 10, Some(t)).is_empty());
        assert!(extra(&alike, 9, Some(t + MODIFY_WINDOW_MS + 1)).is_empty());
        assert!(extra(&alike, 9, None).is_empty());
        let sized = list(&[item(11, 9, Some(t), 7), item(12, 8, Some(t), 7)]);
        assert!(extra(&sized, 9, Some(t)).is_empty());
        let dated = list(&[item(11, 9, Some(t), 7), item(12, 9, Some(t + 1000), 7)]);
        assert!(extra(&dated, 9, Some(t)).is_empty());
        let undated = list(&[item(11, 9, None, 7), item(12, 9, None, 7)]);
        assert!(extra(&undated, 9, Some(t)).is_empty());
        let half = list(&[item(11, 9, Some(t), 7), item(12, 9, None, 7)]);
        assert!(extra(&half, 9, Some(t)).is_empty());
        assert!(extra(&list(&[item(11, 9, Some(t), 7)]), 9, Some(t)).is_empty());
        assert!(extra_file_copies("a.jpeg", 2, 9, Some(t), &existing_files(&alike)).is_empty());

        // Confirmed on a fresh listing: still alike, kept one listed, same
        // creation date.
        let confirm = |media: &[crate::api::MediaItem], extra: &[u64]| {
            confirm_extra_file_copies("a.jpeg", 1, 9, Some(t), extra, media)
        };
        assert_eq!(confirm(&alike, &[12, 13]), (vec![12, 13], vec![12, 13]));
        // Only those the cache had as extra.
        assert_eq!(confirm(&alike, &[13]), (vec![13], vec![13]));
        // Another creation date on one: none (they may not be one file).
        let created = list(&[
            item(11, 9, Some(t), 7),
            item(12, 9, Some(t), 8),
            item(13, 9, Some(t), 7),
        ]);
        assert_eq!(confirm(&created, &[12, 13]), (vec![], vec![12, 13]));
        // No creation date: none either.
        let uncreated: Vec<crate::api::MediaItem> = alike
            .iter()
            .cloned()
            .map(|mut m| {
                m.creationdate = None;
                m
            })
            .collect();
        assert_eq!(confirm(&uncreated, &[12, 13]), (vec![], vec![12, 13]));
        // Not listed yet.
        let lagging = list(&[item(11, 9, Some(t), 7)]);
        assert_eq!(confirm(&lagging, &[12, 13]), (vec![], vec![]));
        // The kept one gone (trashed on the web): the next oldest isn't
        // taken for an extra one.
        let kept_gone = list(&[item(12, 9, Some(t), 7), item(13, 9, Some(t), 7)]);
        assert_eq!(confirm(&kept_gone, &[12, 13]), (vec![13], vec![12, 13]));
        let alone = list(&[item(12, 9, Some(t), 7)]);
        assert_eq!(confirm(&alone, &[12]), (vec![], vec![12]));
        // Changed meanwhile: none.
        assert_eq!(confirm(&dated, &[12]), (vec![], vec![12]));
    }

    #[test]
    fn test_confirm_extra_copies() {
        let pieces = upload_pieces("big", 250, 100, 100).unwrap();
        let parse =
            |json: &str| -> Vec<crate::api::MediaItem> { serde_json::from_str(json).unwrap() };
        // Both listed, same size and date: the extra one goes.
        let both = parse(
            r#"[
            {"id": 11, "name": "big.001", "folderid": 1, "size": 100, "modificationdate": 5000},
            {"id": 12, "name": "big.001", "folderid": 1, "size": 100, "modificationdate": 5000},
            {"id": 21, "name": "big.002", "folderid": 1, "size": 100, "modificationdate": 5000}
        ]"#,
        );
        assert_eq!(
            confirm_extra_copies("big", &pieces, 1, &[12], &both),
            (vec![12], vec![12])
        );
        // Listed with another date: not confirmed, but listed (said apart).
        let dated = parse(
            r#"[
            {"id": 11, "name": "big.001", "folderid": 1, "size": 100, "modificationdate": 5000},
            {"id": 12, "name": "big.001", "folderid": 1, "size": 100, "modificationdate": 7000}
        ]"#,
        );
        assert_eq!(
            confirm_extra_copies("big", &pieces, 1, &[12], &dated),
            (vec![], vec![12])
        );
        // Not listed yet (the listing lags): nothing.
        let lagging = parse(r#"[{"id": 21, "name": "big.002", "folderid": 1, "size": 100}]"#);
        assert_eq!(
            confirm_extra_copies("big", &pieces, 1, &[12], &lagging),
            (vec![], vec![])
        );
        // The kept copy gone already (trashed on the web): the other is
        // the only one now, never trashed.
        let alone = parse(
            r#"[{"id": 12, "name": "big.001", "folderid": 1, "size": 100, "modificationdate": 5000}]"#,
        );
        assert_eq!(
            confirm_extra_copies("big", &pieces, 1, &[12], &alone).0,
            Vec::<u64>::new()
        );
        // Only IDs the cache had as extra: a third copy listed now isn't
        // trashed on its own say-so.
        let three = parse(
            r#"[
            {"id": 11, "name": "big.001", "folderid": 1, "size": 100, "modificationdate": 5000},
            {"id": 12, "name": "big.001", "folderid": 1, "size": 100, "modificationdate": 5000},
            {"id": 13, "name": "big.001", "folderid": 1, "size": 100, "modificationdate": 5000}
        ]"#,
        );
        assert_eq!(
            confirm_extra_copies("big", &pieces, 1, &[12], &three).0,
            vec![12]
        );
    }

    #[test]
    fn test_first_part_copies() {
        let media: Vec<crate::api::MediaItem> = serde_json::from_str(
            r#"[
            {"id": 9, "name": "big.001", "folderid": 5, "size": 10, "modificationdate": 1},
            {"id": 7, "name": "big.001", "folderid": 5, "size": 10, "modificationdate": 1},
            {"id": 3, "name": "other.001", "folderid": 6, "size": 10, "modificationdate": 1},
            {"id": 4, "name": "other.001", "folderid": 5, "size": 10, "modificationdate": 1},
            {"id": 8, "name": "odd.001", "folderid": 5, "size": 10, "modificationdate": 1},
            {"id": 2, "name": "odd.001", "folderid": 5, "size": 10, "modificationdate": 2}
        ]"#,
        )
        .unwrap();
        let folders = vec![
            crate::api::FolderEntry {
                id: 1,
                name: "/".into(),
                parentid: 0,
            },
            crate::api::FolderEntry {
                id: 5,
                name: "dir".into(),
                parentid: 1,
            },
            crate::api::FolderEntry {
                id: 6,
                name: "else".into(),
                parentid: 1,
            },
        ];
        let names: HashMap<u64, String> = folders.iter().map(|f| (f.id, f.name.clone())).collect();
        let id = |t: &str| first_part_copies(t, &folders, &names, &media).map(|m| m.id);
        // By path and by bare name: the oldest copy.
        assert_eq!(id("/dir/big"), Some(7));
        assert_eq!(id("big"), Some(7));
        // A bare name in two folders: ambiguous; by path, the one there.
        assert_eq!(id("other"), None);
        assert_eq!(id("/else/other"), Some(3));
        // Copies of different dates: not copies of one part.
        assert_eq!(id("odd"), None);
        assert_eq!(id("/dir/nothing"), None);
    }

    #[test]
    fn test_target_holds_its_copy() {
        let local = Path::new("/share");
        let entries = vec![
            (PathBuf::from("/share"), true),
            (PathBuf::from("/share/Fotos"), true),
            (PathBuf::from("/share/Fotos/a.jpg"), false),
            (PathBuf::from("/share/notas 😀.txt"), false),
        ];
        let folder = |id, name: &str| crate::api::FolderEntry {
            id,
            name: name.into(),
            parentid: 5,
        };
        let file = |name: &str| mirror::CloudFile {
            id: 1,
            folder: 5,
            name: name.into(),
        };
        // Empty target: fine (the first run).
        assert!(target_holds_its_copy(local, &entries, 5, &[], &[]));
        // Its copy there (case and emoji as O2 keeps them): fine.
        assert!(target_holds_its_copy(
            local,
            &entries,
            5,
            &[folder(6, "fotos")],
            &[]
        ));
        assert!(target_holds_its_copy(
            local,
            &entries,
            5,
            &[],
            &[file("notas .txt")]
        ));
        // Something else entirely: the wrong folder.
        assert!(!target_holds_its_copy(
            local,
            &entries,
            5,
            &[folder(6, "Facturas")],
            &[file("x.pdf")]
        ));
    }

    // Names with quotes or a final dot can't be made on Windows.
    #[cfg(unix)]
    #[test]
    fn test_fix_names() {
        let tmp = std::env::temp_dir().join(format!("o2-fix-names-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let top = tmp.join("backup");
        let mk = |rel: &str, body: &[u8]| {
            let p = top.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, body).unwrap();
        };
        mk("\"q1.txt\"", b"a");
        mk("q13.", b"b");
        mk("s10...", b"c");
        mk("\"d1\"/\"inner.txt\"", b"d");
        mk("\"a.jpg\"", b"\x89PNG\r\n\x1a\nrest");
        // Two would be b.txt; c.txt is taken; l.txt is a dangling link.
        mk("'b.txt'", b"e");
        mk("\"b.txt\"", b"f");
        mk("\"c.txt\"", b"g");
        mk("c.txt", b"h");
        mk("\"l.txt\"", b"i");
        #[cfg(unix)]
        std::os::unix::fs::symlink(tmp.join("nowhere"), top.join("l.txt")).unwrap();
        // Empty, or hidden once renamed.
        mk("\"\"", b"j");
        mk("\".env\"", b"k");
        mk("\"Thumbs.db\"", b"m");
        mk("plain.txt", b"l");
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_500_000_000);
        std::fs::File::options()
            .write(true)
            .open(top.join("\"q1.txt\""))
            .unwrap()
            .set_modified(old)
            .unwrap();
        let walk = || {
            let mut entries = Vec::new();
            walk_dir(&top, &mut entries, &mut 0).unwrap();
            entries
        };
        let given = vec![top.clone()];
        let names = |dir: &Path| -> Vec<String> {
            let mut v: Vec<String> = std::fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            v.sort();
            v
        };
        let before = names(&top);

        // Listed: nothing renamed, what it would do said.
        let listed = fix_names(&walk(), &given, false);
        assert_eq!(names(&top), before);
        assert_eq!((listed.renamed, listed.failed), (0, 0));
        let fixed = |r: &NameFixes, fixed: bool| -> Vec<String> {
            let mut v: Vec<String> = r
                .results
                .iter()
                .filter(|e| e["fixed"] == fixed)
                .map(|e| {
                    let p = PathBuf::from(e["path"].as_str().unwrap());
                    p.strip_prefix(&top).unwrap().to_string_lossy().into_owned()
                })
                .collect();
            v.sort();
            v
        };

        let applied = fix_names(&walk(), &given, true);
        assert_eq!(listed.found, applied.found);
        assert_eq!(
            fixed(&applied, true),
            vec![
                "\"a.jpg\"",
                "\"d1\"",
                "\"d1\"/\"inner.txt\"",
                "\"q1.txt\"",
                "q13.",
                "s10..."
            ]
        );
        let mut refused = vec![
            "\"\"",
            "\".env\"",
            "\"Thumbs.db\"",
            "\"b.txt\"",
            "\"c.txt\"",
            "'b.txt'",
        ];
        if cfg!(unix) {
            refused.push("\"l.txt\"");
            refused.sort();
        }
        assert_eq!(fixed(&applied, false), refused);
        assert_eq!(applied.failed, refused.len());
        let mut want: Vec<&str> = vec![
            "\"\"",
            "\".env\"",
            "\"Thumbs.db\"",
            "\"b.txt\"",
            "\"c.txt\"",
            "\"l.txt\"",
            "'b.txt'",
            "a.png",
            "c.txt",
            "d1",
            "plain.txt",
            "q1.txt",
            "q13",
            "s10",
        ];
        if cfg!(unix) {
            want.push("l.txt");
        }
        want.sort();
        assert_eq!(names(&top), want);
        // The one inside the renamed folder too, and dates kept.
        assert_eq!(names(&top.join("d1")), vec!["inner.txt"]);
        let a = applied
            .results
            .iter()
            .find(|e| e["path"].as_str().unwrap().ends_with("\"a.jpg\""))
            .unwrap();
        assert_eq!(
            (a["is"].as_str(), a["stored_as"].as_str()),
            (Some("PNG"), Some("a.jpg"))
        );
        assert_eq!(
            std::fs::metadata(top.join("q1.txt"))
                .unwrap()
                .modified()
                .unwrap(),
            old
        );
        // Done: nothing left to rename but what was refused.
        let again = fix_names(&walk(), &given, true);
        assert_eq!((again.renamed, again.found), (0, refused.len()));

        // What it is given is only said.
        let quoted = tmp.join("\"given.txt\"");
        std::fs::write(&quoted, b"x").unwrap();
        let r = fix_names(
            &[(quoted.clone(), false)],
            std::slice::from_ref(&quoted),
            true,
        );
        assert_eq!((r.renamed, r.failed), (0, 1));
        // Listed, it isn't a failure.
        let r = fix_names(
            &[(quoted.clone(), false)],
            std::slice::from_ref(&quoted),
            false,
        );
        assert_eq!((r.found, r.failed), (1, 0));

        // A folder given twice, or inside another given: each name once.
        let twice = tmp.join("twice");
        std::fs::create_dir_all(twice.join("sub")).unwrap();
        std::fs::write(twice.join("sub/\"t.txt\""), b"x").unwrap();
        fix_jpeg(
            &[twice.clone(), twice.join("sub"), twice.clone()],
            true,
            false,
        )
        .unwrap();
        assert!(twice.join("sub/t.txt").exists());
        assert!(quoted.exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_stored_name_warning() {
        assert_eq!(stored_name_warning("normal.txt"), None);
        assert_eq!(stored_name_warning("☃ nieve.txt"), None);
        let w = stored_name_warning("foto 😀.jpg").unwrap();
        assert!(w.contains("it is kept as foto .jpg"), "{w}");
        // The whole name it is kept as, quotes off too; quotes alone are
        // said before uploading, not here.
        let w = stored_name_warning("\"foto 😀.jpg\"").unwrap();
        assert!(w.contains("it is kept as foto .jpg"), "{w}");
        assert_eq!(stored_name_warning("\"foto.jpg\""), None);
        assert_eq!(stored_name_warning("foto."), None);
    }

    #[test]
    fn test_resume_needs_the_same_version() {
        let opts = |update| UploadOptions {
            skip_existing: true,
            jobs: 1,
            part_size: 100,
            whole_max: 100,
            update,
            dry_run: false,
            on_conflict: OnConflict::Skip,
            trash_duplicates: false,
            not_these: Vec::new(),
        };
        let t = 1_600_000_000_000u64;
        let mut existing = ExistingFiles::new();
        existing.insert((1, "half.001".into()), vec![(100, 51)]);
        existing.dates.insert(51, t);
        let mdates: HashMap<u64, u64> = [(51, t)].into_iter().collect();
        let none = HashSet::new();
        let d = |local, update| {
            decide(
                "half",
                250,
                local,
                Some(1),
                &existing,
                &mdates,
                &none,
                &opts(update),
            )
        };
        // Part 1 of this very file (its date): the rest is uploaded.
        assert_eq!(d(t, true), Decision::Resume);
        assert_eq!(d(t + 1000, false), Decision::Resume);
        // The file changed since part 1 went up: not resumed, since the
        // old part 1 would be joined with the new parts 2 and 3.
        assert_eq!(d(t + 60_000, true), Decision::Changed { old: vec![51] });
        assert_eq!(
            d(t + 60_000, false),
            Decision::Differs {
                cloud: vec![51],
                parts: true,
                size: 100
            }
        );
        // Older locally than the part: left alone with --update.
        assert_eq!(d(t - 60_000, true), Decision::Older { cloud: vec![51] });
    }

    #[test]
    fn test_decide() {
        let opts = |update| UploadOptions {
            skip_existing: true,
            jobs: 1,
            part_size: 100,
            whole_max: 100,
            update,
            dry_run: false,
            on_conflict: OnConflict::Skip,
            trash_duplicates: false,
            not_these: Vec::new(),
        };
        let mut existing = ExistingFiles::new();
        existing.insert((1, "same.txt".into()), vec![(10, 11)]);
        existing.insert((1, "dup.txt".into()), vec![(10, 21), (10, 22)]);
        existing.insert((1, "sized.txt".into()), vec![(5, 31)]);
        // A file in 3 parts of 100 + 100 + 50.
        existing.insert((1, "big.001".into()), vec![(100, 41)]);
        existing.insert((1, "big.002".into()), vec![(100, 42)]);
        existing.insert((1, "big.003".into()), vec![(50, 43)]);
        existing.insert((1, "half.001".into()), vec![(100, 51)]);
        // Someone's own volumes, of other sizes (7-Zip's), and a set
        // that doesn't start at 001: not parts of a local `vol.7z`/`gap`.
        existing.insert((1, "vol.7z.001".into()), vec![(30, 61)]);
        existing.insert((1, "vol.7z.002".into()), vec![(30, 62)]);
        existing.insert((1, "gap.002".into()), vec![(100, 71)]);
        existing.insert((1, "gap.003".into()), vec![(100, 72)]);
        let t = 1_600_000_000_000u64;
        let none = HashSet::new();
        let mdates: HashMap<u64, u64> = [(11, t), (21, t), (22, t), (31, t), (41, t), (51, t)]
            .into_iter()
            .collect();
        let d = |name, size, local, update| {
            decide(
                name,
                size,
                local,
                Some(1),
                &existing,
                &mdates,
                &none,
                &opts(update),
            )
        };

        assert_eq!(d("new.txt", 10, t, true), Decision::New);
        // Not this CLI's parts: a new file, whatever --update says; they
        // are never replaced or trashed.
        assert_eq!(d("vol.7z", 250, t + 60_000, true), Decision::New);
        assert_eq!(d("vol.7z", 25, t - 60_000, true), Decision::New);
        assert_eq!(d("gap", 250, t + 60_000, true), Decision::New);
        assert_eq!(
            decide("x", 1, t, None, &existing, &mdates, &none, &opts(true)),
            Decision::New
        );
        assert_eq!(d("same.txt", 10, t, true), Decision::Unchanged);
        // Within the 2 s window either way: unchanged.
        assert_eq!(d("same.txt", 10, t + 2000, true), Decision::Unchanged);
        assert_eq!(d("same.txt", 10, t - 2000, true), Decision::Unchanged);
        assert_eq!(
            d("same.txt", 10, t + 3000, true),
            Decision::Changed { old: vec![11] }
        );
        // A date in the future here: not newer, as O2 Cloud doesn't keep
        // it; another size still is.
        let future = (crate::config::now_unix() + 86_400) * 1000;
        let mut later = mdates.clone();
        later.insert(11, crate::config::now_unix() * 1000);
        later.insert(31, crate::config::now_unix() * 1000);
        let at = |name, size| {
            decide(
                name,
                size,
                future,
                Some(1),
                &existing,
                &later,
                &none,
                &opts(true),
            )
        };
        assert_eq!(at("same.txt", 10), Decision::Unchanged);
        assert_eq!(at("sized.txt", 10), Decision::Changed { old: vec![31] });
        // --update with on_conflict = "overwrite" (config.toml): an
        // older local file of another size still doesn't replace it.
        let overwrite = UploadOptions {
            on_conflict: OnConflict::Overwrite,
            ..opts(true)
        };
        assert_eq!(
            decide(
                "sized.txt",
                10,
                t - 5000,
                Some(1),
                &existing,
                &mdates,
                &none,
                &overwrite
            ),
            Decision::Older { cloud: vec![31] }
        );
        let overwrite = UploadOptions {
            update: false,
            ..overwrite
        };
        assert_eq!(
            decide(
                "sized.txt",
                10,
                t - 5000,
                Some(1),
                &existing,
                &mdates,
                &none,
                &overwrite
            ),
            Decision::Changed { old: vec![31] }
        );
        // Without --update a newer file of the same size is left alone.
        assert_eq!(d("same.txt", 10, t + 3000, false), Decision::Unchanged);
        assert_eq!(
            d("same.txt", 10, t - 3000, true),
            Decision::Older { cloud: vec![11] }
        );
        // Another size but older locally: never put over the newer copy.
        assert_eq!(
            d("sized.txt", 10, t - 3000, true),
            Decision::Older { cloud: vec![31] }
        );
        // Without --skip-existing everything is uploaded.
        let plain = UploadOptions {
            skip_existing: false,
            ..opts(false)
        };
        assert_eq!(
            decide(
                "same.txt",
                10,
                t,
                Some(1),
                &existing,
                &mdates,
                &none,
                &plain
            ),
            Decision::New
        );
        assert_eq!(
            d("sized.txt", 10, t, true),
            Decision::Changed { old: vec![31] }
        );
        // Without --update another size is left alone (not a `name (1)`
        // copy), older or not; the same size is unchanged, whatever its date.
        assert_eq!(
            d("sized.txt", 10, t, false),
            Decision::Differs {
                cloud: vec![31],
                parts: false,
                size: 5
            }
        );
        assert_eq!(
            d("sized.txt", 10, t - 3000, false),
            Decision::Differs {
                cloud: vec![31],
                parts: false,
                size: 5
            }
        );
        assert_eq!(d("same.txt", 10, t - 3000, false), Decision::Unchanged);
        // Duplicates: both replaced.
        assert_eq!(
            d("dup.txt", 10, t + 5000, true),
            Decision::Changed { old: vec![21, 22] }
        );
        // Parts: all there, by the first part's date.
        assert_eq!(d("big", 250, t, true), Decision::Unchanged);
        let mut changed = match d("big", 250, t + 5000, true) {
            Decision::Changed { old } => old,
            other => panic!("{:?}", other),
        };
        changed.sort();
        assert_eq!(changed, [41, 42, 43]);
        assert!(matches!(d("big", 260, t, true), Decision::Changed { .. }));
        assert_eq!(d("half", 250, t, true), Decision::Resume);

        // Crossing the part size: one file now, parts in the cloud…
        let mut old = match d("big", 90, t, true) {
            Decision::Changed { old } => old,
            other => panic!("{:?}", other),
        };
        old.sort();
        assert_eq!(old, [41, 42, 43]);
        // Crossing the part size without --update: left alone too.
        assert_eq!(
            d("big", 90, t, false),
            Decision::Differs {
                cloud: vec![41, 42, 43],
                parts: true,
                size: 250
            }
        );
        // Parts of another size: left alone, older or not, with the parts'
        // IDs in order.
        assert_eq!(
            d("big", 260, t, false),
            Decision::Differs {
                cloud: vec![41, 42, 43],
                parts: true,
                size: 250
            }
        );
        assert_eq!(
            d("big", 260, t - 5000, false),
            Decision::Differs {
                cloud: vec![41, 42, 43],
                parts: true,
                size: 250
            }
        );
        // Complete parts and resuming are as with --update.
        assert_eq!(d("big", 250, t, false), Decision::Unchanged);
        assert_eq!(d("half", 250, t, false), Decision::Resume);
        // Duplicates of another size: one ID (the first), not `parts`.
        assert_eq!(
            d("dup.txt", 11, t, false),
            Decision::Differs {
                cloud: vec![21],
                parts: false,
                size: 10
            }
        );
        // --on-conflict overwrite: the cloud's copy is replaced, whatever
        // the dates, and every copy under the name goes.
        let overwrite = UploadOptions {
            on_conflict: OnConflict::Overwrite,
            ..opts(false)
        };
        let o = |name, size, local| {
            decide(
                name,
                size,
                local,
                Some(1),
                &existing,
                &mdates,
                &none,
                &overwrite,
            )
        };
        assert_eq!(
            o("sized.txt", 10, t - 9000),
            Decision::Changed { old: vec![31] }
        );
        assert_eq!(o("dup.txt", 11, t), Decision::Changed { old: vec![21, 22] });
        assert!(matches!(o("big", 260, t), Decision::Changed { .. }));
        // The same size is still unchanged, and a new file new.
        // The same size but newer locally: replaced too.
        assert_eq!(
            o("same.txt", 10, t + 9000),
            Decision::Changed { old: vec![11] }
        );
        assert_eq!(o("same.txt", 10, t), Decision::Unchanged);
        assert_eq!(o("new.txt", 10, t), Decision::New);
        // Only `name.001` in the cloud: taken for old parts…
        assert!(matches!(
            d("half", 10, t, false),
            Decision::Differs { parts: true, .. }
        ));
        // …unless `name.001` is a local file next to it: then it's that
        // file, and `half` is new (and never trashes it with --update).
        let siblings: HashSet<String> = ["half".to_string(), "half.001".to_string()].into();
        for update in [false, true] {
            assert_eq!(
                decide(
                    "half",
                    10,
                    t,
                    Some(1),
                    &existing,
                    &mdates,
                    &siblings,
                    &opts(update)
                ),
                Decision::New
            );
        }
        // …and parts now, one file in the cloud.
        existing.insert((1, "grown".into()), vec![(90, 61)]);
        let mdates: HashMap<u64, u64> = mdates.into_iter().chain([(61, t)]).collect();
        assert_eq!(
            decide(
                "grown",
                250,
                t,
                Some(1),
                &existing,
                &mdates,
                &none,
                &opts(true)
            ),
            Decision::Changed { old: vec![61] }
        );
        // Without --update: left alone, the whole file being the copy.
        assert_eq!(
            decide(
                "grown",
                250,
                t,
                Some(1),
                &existing,
                &mdates,
                &none,
                &opts(false)
            ),
            Decision::Differs {
                cloud: vec![61],
                parts: false,
                size: 90
            }
        );
    }

    #[test]
    fn test_mtime_ms() {
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_millis(1_600_000_000_999);
        assert_eq!(mtime_ms(t), 1_600_000_000_000);
        assert_eq!(
            mtime_ms(std::time::UNIX_EPOCH - std::time::Duration::from_secs(5)),
            0
        );
    }

    #[test]
    fn test_files_the_cloud_stores_as_one_are_left_out() {
        let root = PathBuf::from("/tmp/o2t-clash");
        let f = |n: &str| (root.join(n), false);
        let mut entries = vec![
            (root.clone(), true),
            f("a.txt"),
            f("a\u{1F600}.txt"),
            f("\"b.txt\""),
            f("b\u{1F600}.txt"),
            // Only the encoding of their accents differs: the same name.
            f("canci\u{f3}n.txt"),
            f("cancio\u{301}n.txt"),
            f("c.txt"),
        ];
        let rejected = keep_within_o2_limits(&mut entries, &root, 1);
        let left_out: Vec<String> = rejected
            .iter()
            .map(|(p, _, _)| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        // `a.txt` is stored as it is: it goes up; the one with an emoji,
        // kept as `a.txt` too, doesn't. Two that would both change: both
        // left out.
        assert!(
            left_out.contains(&"a\u{1F600}.txt".to_string()),
            "{left_out:?}"
        );
        assert!(left_out.contains(&"\"b.txt\"".to_string()), "{left_out:?}");
        assert!(
            left_out.contains(&"b\u{1F600}.txt".to_string()),
            "{left_out:?}"
        );
        assert_eq!(left_out.len(), 3, "{left_out:?}");
        assert!(
            rejected[0].2.contains("under the same name as"),
            "{}",
            rejected[0].2
        );
        let kept: Vec<String> = entries
            .iter()
            .filter(|(_, d)| !d)
            .map(|(p, _)| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert!(kept.contains(&"a.txt".to_string()));
        assert!(kept.contains(&"c.txt".to_string()));
        assert!(kept.contains(&"canci\u{f3}n.txt".to_string()));
        assert!(kept.contains(&"cancio\u{301}n.txt".to_string()));
    }

    #[test]
    fn test_keep_within_o2_limits() {
        let root = Path::new("/r");
        let long_dir = "d".repeat(256);
        let long_file = format!("{}.txt", "ñ".repeat(126)); // 256 bytes
        let mut deep = String::from("/r");
        for i in 0..20 {
            deep.push_str(&format!("/l{}", i));
        }
        let mut entries: Vec<(PathBuf, bool)> = vec![
            ("/r".into(), true),
            ("/r/ok.txt".into(), false),
            (format!("/r/{}", "ñ".repeat(125) + ".txt").into(), false), // 254 bytes
            (format!("/r/{}", long_file).into(), false),
            (format!("/r/{}", long_dir).into(), true),
            (format!("/r/{}/in.txt", long_dir).into(), false),
            (format!("/r/{}", "é".repeat(255)).into(), true), // 255 chars, 510 bytes
        ];
        // `/r` becomes level 1; l0 is level 2 … l18 is level 20, l19 is 21.
        let mut path = String::from("/r");
        for i in 0..20 {
            path.push_str(&format!("/l{}", i));
            entries.push((path.clone().into(), true));
        }
        entries.push((format!("{}/deep.txt", deep).into(), false));
        let rejected = keep_within_o2_limits(&mut entries, root, 1);
        let kept: Vec<String> = entries
            .iter()
            .map(|(p, _)| p.display().to_string())
            .collect();
        assert!(kept.contains(&"/r/ok.txt".to_string()));
        assert!(kept.iter().any(|k| k.ends_with(&"é".repeat(255))));
        assert!(kept.iter().any(|k| k.ends_with("/l18")));
        assert!(!kept
            .iter()
            .any(|k| k.contains("/l19") || k.contains(&long_dir) || k.contains(&long_file)));
        let why = |end: &str| {
            rejected
                .iter()
                .find(|(p, _, _)| p.display().to_string().ends_with(end))
                .map(|(_, d, r)| (*d, r.clone()))
        };
        assert!(why(&long_file).unwrap().1.contains("256 bytes"));
        assert!(why(&long_dir).unwrap().1.contains("256 characters"));
        assert!(why("/in.txt").unwrap().1.starts_with("in "));
        assert!(why("/l19").unwrap().1.contains("levels"));
        assert!(!why("/deep.txt").unwrap().0);
        assert_eq!(rejected.iter().filter(|(_, d, _)| !d).count(), 3);
    }

    #[test]
    fn test_folder_level() {
        let f = |id, name: &str, parentid| crate::api::FolderEntry {
            id,
            name: name.into(),
            parentid,
        };
        let folders = vec![f(1, "/", 0), f(2, "a", 1), f(3, "b", 2)];
        assert_eq!(folder_level(1, &folders), 0);
        assert_eq!(folder_level(3, &folders), 2);
    }

    /// Paths longer than Windows' old 260-character limit (MAX_PATH):
    /// walked, measured and opened the way `upload-dir` does, from a
    /// relative root as users type it. Run on Windows in CI with
    /// `LongPathsEnabled` off.
    #[test]
    fn test_long_local_paths() {
        use std::io::{Read, Seek};
        let root = PathBuf::from(format!("target/longpath-test-{}", std::process::id()));
        let mut dir = root.clone();
        for i in 0..8 {
            dir.push(format!("{:02}-{}", i, "x".repeat(48)));
        }
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(format!("{}.txt", "f".repeat(60)));
        std::fs::write(&file, b"hello long path").unwrap();
        assert!(std::path::absolute(&file).unwrap().as_os_str().len() > 400);

        let mut entries = Vec::new();
        let mut skipped = 0;
        walk_dir(&root, &mut entries, &mut skipped).unwrap();
        let found: Vec<&PathBuf> = entries.iter().filter(|(_, d)| !d).map(|(p, _)| p).collect();
        assert_eq!(found, [&file]);
        assert_eq!(local_stats(&entries).values().map(|s| s.0).sum::<u64>(), 15);
        assert!(local_path_in(&root, &file).ends_with(&format!("{}.txt", "f".repeat(60))));
        let meta = std::fs::metadata(found[0]).unwrap();
        assert_eq!(meta.len(), 15);
        assert!(meta.modified().is_ok());
        let mut f = std::fs::File::open(found[0]).unwrap();
        f.seek(std::io::SeekFrom::Start(6)).unwrap();
        let mut rest = String::new();
        f.read_to_string(&mut rest).unwrap();
        assert_eq!(rest, "long path");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn test_is_empty_image() {
        assert!(is_empty_image("IMG-20220829-WA0008.jpg", 0));
        assert!(is_empty_image("a.HEIC", 0));
        assert!(!is_empty_image("a.jpg", 1));
        assert!(!is_empty_image("a.txt", 0));
        assert!(!is_empty_image("a.heif", 0));
        assert!(!is_empty_image("jpg", 0));
    }

    #[test]
    fn test_keep_extensions() {
        let wanted =
            normalize_extensions(&[".MP4".into(), " jpg ".into(), "".into(), "*.tar.GZ".into()]);
        assert_eq!(wanted, ["mp4", "jpg", "tar.gz"]);
        let root = Path::new("/a");
        let mut entries: Vec<(PathBuf, bool)> = [
            ("/a", true),
            ("/a/x.JPG", false),
            ("/a/doc.pdf", false),
            ("/a/b", true),
            ("/a/b/c", true),
            ("/a/b/c/v.mp4", false),
            ("/a/empty", true),
            ("/a/pdfs", true),
            ("/a/pdfs/y.pdf", false),
            ("/a/noext", false),
            ("/a/jpg", false),
            ("/a/xjpg", false),
            ("/a/t", true),
            ("/a/t/b.TAR.gz", false),
            ("/a/t/c.gz", false),
        ]
        .iter()
        .map(|(p, d)| (PathBuf::from(p), *d))
        .collect();
        keep_extensions(&mut entries, root, &wanted);
        let kept: Vec<&str> = entries.iter().map(|(p, _)| p.to_str().unwrap()).collect();
        assert_eq!(
            kept,
            [
                "/a",
                "/a/x.JPG",
                "/a/b",
                "/a/b/c",
                "/a/b/c/v.mp4",
                "/a/t",
                "/a/t/b.TAR.gz"
            ]
        );
    }
}
