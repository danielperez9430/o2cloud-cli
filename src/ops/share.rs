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
    if is_folder {
        crate::info!(
            "  (link {}; remove it with `o2cloud unshare {}`)",
            link.id,
            link.id
        );
    }
    Ok(())
}

/// List public folder links.
pub async fn list_shares(client: &O2Client, auth: &AuthConfig, json: bool) -> Result<(), O2Error> {
    let links = client.list_links(auth).await?;
    if links.is_empty() && json {
        crate::output::summary(serde_json::json!({ "links": 0 }));
        return Ok(());
    }
    if links.is_empty() {
        println!("No shared folders.");
        return Ok(());
    }
    let folders = client.get_all_folders(auth).await?;
    let folder_name: HashMap<u64, String> =
        folders.iter().map(|f| (f.id, f.name.clone())).collect();

    let folder_of = |link: &crate::api::PublicLink| match link.folderid {
        Some(fid) if folder_name.contains_key(&fid) => {
            Some(resolve_path(fid, &folder_name, &folders))
        }
        _ => None,
    };

    if json {
        for link in &links {
            crate::output::item(&serde_json::json!({
                "kind": "link",
                "ids": [link.id],
                "url": link.url,
                "uses": link.usages,
                "folderid": link.folderid,
                "path": folder_of(link),
                "name": link.foldername,
            }));
        }
        crate::output::summary(serde_json::json!({ "links": links.len() }));
        return Ok(());
    }

    // The folder goes last: its length varies, the URLs' doesn't.
    println!("{:<10} {:>5}  {:<88}  FOLDER", "LINK ID", "USES", "URL");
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
    Ok(())
}

/// Remove the public link(s) of a folder, or a link by its ID (as shown
/// by `o2cloud shares`).
pub async fn unshare(client: &O2Client, auth: &AuthConfig, target: &str) -> Result<(), O2Error> {
    let links = client.list_links(auth).await?;

    // A link ID from `o2cloud shares`.
    if let Ok(id) = target.parse::<u64>() {
        if links.iter().any(|l| l.id == id) {
            client.delete_links(&[id], auth).await?;
            crate::info!("✓ Removed public link {}", id);
            crate::output::item(&serde_json::json!({
                "kind": "link", "action": "unshared", "ids": [id],
            }));
            return Ok(());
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
            "unsharing files isn't supported yet; remove the link from the O2 Cloud website".into(),
        )),
    }
}
