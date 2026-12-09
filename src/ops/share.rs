use super::*;

// ------------------------------------------------------------------
// Share
// ------------------------------------------------------------------

/// Create a public link to a file or folder and print its URL (to stdout,
/// alone, so it can be captured by scripts).
pub async fn share(
    client: &O2Client,
    auth: &AuthConfig,
    target: &str,
    json: bool,
) -> Result<(), O2Error> {
    let folders = client.get_all_folders(auth).await?;
    let Lookup { media, .. } =
        media_for_target(client, auth, target, &folders, Needs::Item).await?;
    let folder_name: HashMap<u64, String> =
        folders.iter().map(|f| (f.id, f.name.clone())).collect();

    let (link, what, is_folder, target_ids) =
        match resolve_item(target, &folders, &folder_name, &media)? {
            Item::Folder(id) => {
                if is_root_folder(id, &folders) {
                    return Err(O2Error::Invalid(
                        "refusing to share the root folder (it would publish the whole account)"
                            .into(),
                    ));
                }
                let path = resolve_path(id, &folder_name, &folders);
                (client.share_folder(id, auth).await?, path, true, vec![id])
            }
            Item::File(item) => (
                client.share_files(&[item.id], auth).await?,
                file_path(item, &folders, &folder_name),
                false,
                vec![item.id],
            ),
            Item::Parts(name, parts) => {
                let ids: Vec<u64> = parts.iter().map(|p| p.id).collect();
                let path = file_path(parts[0], &folders, &folder_name);
                let path = path.strip_suffix(".001").unwrap_or(&path).to_string();
                crate::info!(
                    "  {} is in {} parts: the link has them all, to download and join \
                 (`cat {}.0* > {}`, or 7-Zip)",
                    name,
                    ids.len(),
                    name,
                    name
                );
                (client.share_files(&ids, auth).await?, path, false, ids)
            }
        };

    crate::info!(
        "✓ Public link created for {}{} — anyone with it can access it:",
        what,
        if is_folder { "/" } else { "" }
    );
    if json {
        crate::output::item(&serde_json::json!({
            "kind": "link",
            "action": "shared",
            "ids": [link.id],
            "url": link.url,
            "path": what,
            "target_kind": if is_folder { "folder" } else { "file" },
            "target_ids": target_ids,
        }));
    } else {
        println!("{}", link.url);
    }
    crate::info!(
        "  (link {}; remove it with `o2cloud unshare {}`)",
        link.id,
        link.id
    );
    Ok(())
}

/// List public links: to folders, and to files (as O2's website does).
pub async fn list_shares(client: &O2Client, auth: &AuthConfig, json: bool) -> Result<(), O2Error> {
    let links = client.list_links(auth).await?;
    let file_links = client.list_file_links(auth).await?;
    if links.is_empty() && file_links.is_empty() {
        if json {
            crate::output::summary(serde_json::json!({ "links": 0, "folders": 0, "files": 0 }));
        } else {
            println!("Nothing shared.");
        }
        return Ok(());
    }
    let folders = if links.is_empty() {
        Vec::new()
    } else {
        client.get_all_folders(auth).await?
    };
    let folder_name: HashMap<u64, String> =
        folders.iter().map(|f| (f.id, f.name.clone())).collect();

    let folder_of = |link: &crate::api::PublicLink| match link.folderid {
        Some(fid) if folder_name.contains_key(&fid) => {
            Some(resolve_path(fid, &folder_name, &folders))
        }
        _ => None,
    };

    if json {
        // The file each link to files shows first, to show it too.
        let covers: Vec<u64> = file_links
            .iter()
            .filter_map(|l| l.cover.as_ref().and_then(|c| c.id))
            .collect();
        // Only a picture: if O2 can't say (a file still being validated,
        // or gone), the links are listed without it.
        let mut thumbnail_of = HashMap::new();
        for chunk in covers.chunks(1000) {
            match client.get_media_details_by_ids_now(chunk, auth).await {
                Ok(found) => {
                    for (media, details) in found {
                        let (thumbnail, _) = details.thumbnail_and_preview();
                        if let Some(thumbnail) = thumbnail {
                            thumbnail_of.insert(media.id, thumbnail.absolute_url());
                        }
                    }
                }
                Err(e) => crate::info!("  (no thumbnails for the links to files: {})", e),
            }
        }
        for link in &links {
            crate::output::item(&serde_json::json!({
                "kind": "link",
                "ids": [link.id],
                "url": link.url,
                "uses": link.usages,
                "folderid": link.folderid,
                "path": folder_of(link),
                "name": link.foldername,
                "target_kind": "folder",
            }));
        }
        for link in &file_links {
            let cover = link.cover.as_ref();
            crate::output::item(&serde_json::json!({
                "kind": "link",
                "ids": [link.id],
                "url": link.url,
                "target_kind": "file",
                "count": link.numberofmedia,
                "created": crate::ops::list::format_date_iso(link.creationdate),
                "name": cover.and_then(|c| c.name.clone()),
                "cover": cover.and_then(|c| c.id),
                "thumbnail": cover.and_then(|c| c.id).and_then(|id| thumbnail_of.get(&id)),
            }));
        }
        crate::output::summary(serde_json::json!({
            "links": links.len() + file_links.len(),
            "folders": links.len(),
            "files": file_links.len(),
        }));
        return Ok(());
    }

    // What is shared goes last: its length varies, the URLs' doesn't.
    println!("{:<10} {:>5}  {:<88}  SHARED", "LINK ID", "USES", "URL");
    for link in &links {
        let folder = match folder_of(link) {
            Some(path) => format!("{}/", path),
            None => link.foldername.clone().unwrap_or_else(|| "?".into()),
        };
        let uses = link
            .usages
            .map(|u| u.to_string())
            .unwrap_or_else(|| "-".into());
        println!("{:<10} {:>5}  {:<88}  {}", link.id, uses, link.url, folder);
    }
    for link in &file_links {
        println!(
            "{:<10} {:>5}  {:<88}  {}",
            link.id,
            "-",
            link.url,
            files_shared(link)
        );
    }
    Ok(())
}

/// What a link to files has: its first file's name, and how many more.
fn files_shared(link: &crate::api::FileLink) -> String {
    let count = link.numberofmedia.unwrap_or(1);
    let first = link.cover.as_ref().and_then(|c| c.name.clone());
    match (first, count) {
        (Some(name), 0 | 1) => name,
        (Some(name), n) => format!("{} (+{} more)", name, n - 1),
        (None, n) => format!("{} file{}", n, if n == 1 { "" } else { "s" }),
    }
}

/// Remove the public link(s) of a folder, or a link by its ID (as shown
/// by `o2cloud shares`). A plain number is a link's ID, else a folder's;
/// `link:<id>` is only a link's, and `folder:<id>` only a folder's.
pub async fn unshare(client: &O2Client, auth: &AuthConfig, target: &str) -> Result<(), O2Error> {
    let typed = typed_id(target);
    if let Some((IdKind::File, _)) = typed {
        return Err(O2Error::Invalid(
            "a file's link is removed by its ID: see `o2cloud shares` (link:<id>)".into(),
        ));
    }
    let links = client.list_links(auth).await?;

    // A link ID from `o2cloud shares`, to a folder or to files; with
    // `link:<id>`, only that (no folder of that ID), and it must exist.
    let link_id = match typed {
        Some((IdKind::Link, id)) => Some((id, true)),
        Some(_) => None,
        None => target.parse::<u64>().ok().map(|id| (id, false)),
    };
    if let Some((id, only_link)) = link_id {
        let to_folder = links.iter().any(|l| l.id == id);
        // A shared folder's own ID, too (`unshare 12345`).
        let shared_folder = !only_link && links.iter().any(|l| l.folderid == Some(id));
        let to_files = match client.list_file_links(auth).await {
            Ok(file_links) => file_links.iter().any(|l| l.id == id),
            // Links to folders don't need that list: as before 2.2.
            Err(e) if to_folder || shared_folder => {
                crate::info!("  (links to files not checked: {})", e);
                false
            }
            Err(e) => return Err(e),
        };
        if to_files && (to_folder || shared_folder) {
            return Err(O2Error::Invalid(format!(
                "{} is the ID of a link to files and of {}; \
                 remove it from the {cloud} website",
                id,
                if to_folder {
                    "a link to a folder"
                } else {
                    "a shared folder"
                },
                cloud = crate::service::name()
            )));
        }
        if to_folder || to_files {
            if to_files {
                client.delete_file_links(&[id], auth).await?;
            } else {
                client.delete_links(&[id], auth).await?;
            }
            crate::info!("✓ Removed public link {}", id);
            crate::output::item(&serde_json::json!({
                "kind": "link", "action": "unshared", "ids": [id],
                "target_kind": if to_files { "file" } else { "folder" },
            }));
            return Ok(());
        }
        if only_link {
            return Err(O2Error::NotFound(format!(
                "there is no public link with the ID {} (`o2cloud shares` lists them)",
                id
            )));
        }
    }

    let folders = client.get_all_folders(auth).await?;
    let Lookup { media, .. } =
        media_for_target(client, auth, target, &folders, Needs::Item).await?;
    let folder_name: HashMap<u64, String> =
        folders.iter().map(|f| (f.id, f.name.clone())).collect();

    match resolve_item(target, &folders, &folder_name, &media)? {
        Item::Folder(id) => {
            let path = format!("{}/", resolve_path(id, &folder_name, &folders));
            let ids: Vec<u64> = links
                .iter()
                .filter(|l| l.folderid == Some(id))
                .map(|l| l.id)
                .collect();
            if ids.is_empty() {
                return Err(O2Error::NotFound(format!("{} is not shared", path)));
            }
            client.delete_links(&ids, auth).await?;
            crate::info!("✓ {} is no longer shared", path);
            for link in ids {
                crate::output::item(&serde_json::json!({
                    "kind": "link", "action": "unshared", "ids": [link],
                    "path": path.trim_end_matches('/'), "target_kind": "folder", "target_ids": [id],
                }));
            }
            Ok(())
        }
        Item::File(_) | Item::Parts(..) => Err(O2Error::Invalid(
            "a file's link is removed by its ID: see `o2cloud shares`".into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{FileLink, FileLinkCover};

    fn link(count: Option<u64>, name: Option<&str>) -> FileLink {
        FileLink {
            id: 1,
            url: String::new(),
            creationdate: None,
            numberofmedia: count,
            cover: Some(FileLinkCover {
                id: Some(2),
                name: name.map(String::from),
            }),
        }
    }

    #[test]
    fn says_what_a_link_to_files_has() {
        assert_eq!(files_shared(&link(Some(1), Some("a.jpg"))), "a.jpg");
        assert_eq!(files_shared(&link(Some(0), Some("a.jpg"))), "a.jpg");
        assert_eq!(files_shared(&link(None, Some("a.jpg"))), "a.jpg");
        assert_eq!(
            files_shared(&link(Some(3), Some("a.jpg"))),
            "a.jpg (+2 more)"
        );
        assert_eq!(files_shared(&link(Some(3), None)), "3 files");
        assert_eq!(files_shared(&link(None, None)), "1 file");
    }
}
