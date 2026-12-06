<p align="center"><img src="docs/banner.png" alt="o2cloud-cli" width="720"></p>

<p align="center">
  <a href="https://crates.io/crates/o2cloud-cli"><img src="https://img.shields.io/crates/v/o2cloud-cli" alt="Crates.io"></a>
  <a href="https://github.com/danielperez9430/o2cloud-cli/actions/workflows/release.yml"><img src="https://github.com/danielperez9430/o2cloud-cli/actions/workflows/release.yml/badge.svg" alt="CI"></a>
  <a href="./LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="License: MIT"></a>
</p>

<p align="center">
  <b>Manage your O2 Cloud (Telefónica Spain) storage from the terminal.</b><br>
  <a href="README.es.md">Español</a>
</p>

---

## ✨ Features

- 🔐 **Log in** with your phone number and SMS code, in the same login window the O2 Cloud website uses
- 📂 **Browse** folders as a list or a tree, and **search** by name
- ⬆️ **Upload** files, whole folders or a folder as a `.zip`. Files over 4 GB go up in parts, and cut uploads resume
- 🔁 **Keep a folder in sync** with `upload-dir --update`, or mirror it with `--delete`, with safety checks
- ⬇️ **Download** a file, a folder or the whole account, resuming where it stopped
- 🗂️ **Organize**: create, move, rename and copy (on the server), delete to the trash, and restore from it or empty it
- 🔗 **Share** files and folders with a public link, and remove it again
- 🖼️ **Photos, videos and music** wherever they are, O2 Cloud's moments and places, and thumbnails
- 🩹 **Fix** files whose extension lies (a HEIC photo named `.jpg`) and JPEGs O2 Cloud rejects
- 🧩 **For scripts and apps**: `--json`, `--json-lines` events and stable exit codes

## 📦 Installation

With [Rust](https://rustup.rs) installed:

```bash
cargo install o2cloud-cli
```

Or download a pre-built binary for macOS, Linux or Windows from the [releases](https://github.com/danielperez9430/o2cloud-cli/releases). The Linux one needs glibc 2.39 or later (Ubuntu 24.04, Debian 13, Fedora 40 or newer); on older systems, use `cargo install`.

| Platform | Needs |
|---|---|
| macOS | Nothing extra |
| Linux | WebKitGTK 4.1 and GTK 3, for the login window ([details](#linux-details)) |
| Windows | The [WebView2 runtime](https://developer.microsoft.com/microsoft-edge/webview2/) (preinstalled on Windows 11 and up-to-date Windows 10) |

You also need an O2 Cloud account (an O2 Spain mobile line).

<details id="linux-details">
<summary>🐧 Linux details</summary>

The login window works on X11 and Wayland. Install the libraries with:

| Distribution | Command |
|---|---|
| Debian, Ubuntu | `sudo apt install libwebkit2gtk-4.1-0 libgtk-3-0` |
| Arch | `sudo pacman -S webkit2gtk-4.1` |
| Fedora | `sudo dnf install webkit2gtk4.1` |

To build with `cargo install`, you also need the `-dev` packages (`libwebkit2gtk-4.1-dev libgtk-3-dev` on Debian and Ubuntu).

- **No display** (a server, SSH): log in from the terminal [with a browser's cookies](#️-logging-in-without-a-login-window). If the window can't open, `login` says so and tells you how.
- **The window opens blank** (some NVIDIA setups): run `WEBKIT_DISABLE_DMABUF_RENDERER=1 o2cloud login`.

</details>

<details>
<summary>🛠️ Build from source</summary>

```bash
git clone https://github.com/danielperez9430/o2cloud-cli
cd o2cloud-cli
cargo build --release
./target/release/o2cloud --help
```

</details>

## 🚀 Quick start

```console
$ o2cloud login
→ Opening login window (web login: the session ends after a while without use; enter your phone number there)...
✓ Login successful — tokens saved
Logged in as +34 600000000

$ o2cloud ls
📁 /

  12345679    📁 Documents/  8 files, 3.4 MB
  12345678    📁 Photos/     240 files, 610.2 MB

  1234567890     1.2 MB  notes.pdf

  2 folders, 1 file, 614.8 MB in total

$ o2cloud upload-dir ./holidays --folder 12345678
→ Uploading ./holidays (24.0 MB) — 12 files, 1 dirs...
  📁 holidays/ (created id:12345690)
  ...
✓ Uploaded 12 files to ./holidays
```

## 📖 Commands

| Command | What it does |
|---|---|
| 🔐 `login` | Log in (opens a login window) |
| ℹ️ `status` | Show the account and whether the session is still active |
| 🚪 `logout` | Remove the stored session |
| 📂 `ls [folder]` | List a folder (`-t` tree, `-a` every file, `-l` dates, `-s` sort, `-n` filter, `--folder-only`, `--no-folder`) |
| 🔍 `find <text>` | Search files and folders by name |
| ⬆️ `upload <file>… [/folder]` | Upload files to a folder (an ID or a path like `/Photos/2024`, which must exist) |
| 📁 `upload-dir <dir>` | Upload a folder and everything in it (`-j` files at a time, `--ext jpg,mp4`, `--update`, `--update --delete` to mirror, `--dry-run`) |
| 🗜️ `upload-zip <dir>` | Zip a folder and upload the `.zip` |
| ⬇️ `download <file>` | Download a file (`-o` to choose the local path) |
| 📥 `download-dir <folder>` | Download a folder, or `/` for the whole account (`-o <dir>`, `-j`, `--ext`, `--label`, `--dry-run`) |
| 🗑️ `rm <file or folder>…` | Move to the trash (`-r` for folders, `-y` to skip confirmation) |
| 🔗 `share <file or folder>` | Create a public link and print its URL |
| 📋 `shares` | List shared folders |
| 🚫 `unshare <folder>` | Remove a folder's public link |
| 📁 `mkdir <folder>` | Create a folder (`-p` to create missing parents too) |
| 📦 `mv <file or folder> <folder>` | Move a file or folder to another folder |
| 📑 `cp <file> <folder>` | Copy a file on the server (`--name` to name the copy) |
| ✏️ `rename <file or folder> <name>` | Rename a file or folder |
| 🩹 `fix <file or folder>` | Find local files whose extension doesn't match what they are, and JPEGs O2 Cloud can't read (`--apply` fixes them) |
| 🗂️ `media <kind>` | List the account's `photos`, `videos`, `music` or `documents`, wherever they are |
| 🏷️ `labels [label]` | List O2 Cloud's moments, places, people and albums, or one label's photos |
| 🖼️ `thumbnails <id>…` | Show the thumbnails of these files (photos, videos, PDFs) |
| ♻️ `trash` | List what is in the trash; `trash restore <id>…`, `trash rm <id>…` (delete for good), `trash empty` |
| 📊 `quota` | Show storage used, free and in the trash |
| 🐞 `debug-report` | Write a report to attach to an issue ([more](#-reporting-a-problem)) |

Run `o2cloud <command> --help` for all the options.

### 🎯 Naming files and folders

Wherever a command takes a file or folder, you can use any of these:

| Form | Example | Meaning |
|---|---|---|
| ID | `1234567890` | As shown by `ls` and `find` |
| Path | `/Documents/notes.pdf` | Starts with `/`: an exact path from the root |
| Name | `notes.pdf` | No `/`: searched in the whole account; must be unique |

If a name matches several files, nothing happens and the CLI lists the matches so you can pick one:

```console
$ o2cloud download notes.pdf
Error: 'notes.pdf' is ambiguous — 2 files have that name:
  1234567890    /notes.pdf
  1234567891    /Documents/notes.pdf
Use the ID or the full path.
```

## 💡 Examples

<details open>
<summary><b>📂 Browse and search</b></summary>

```bash
o2cloud ls                     # root folder
o2cloud ls /Photos/2024        # a folder by path
o2cloud ls 12345678            # a folder by ID
o2cloud ls -t                  # tree view
o2cloud ls -a                  # every file, flat
o2cloud ls -a /Photos          # every file under /Photos
o2cloud ls -l -s date -r       # with dates, newest first (-s sorts oldest first; -r reverses it)
o2cloud ls -a -l -s added -r --limit 20   # the last 20 files added to the account
o2cloud ls -s size -r --limit 10   # the 10 biggest files
o2cloud ls -n '*.heic'         # only names matching a pattern
o2cloud ls --json | jq '.files[].id'   # JSON for scripts
o2cloud ls /Photos --folder-only      # fast on a large account (no subfolder totals)
o2cloud ls --no-folder                # only the photos and videos the phone app uploaded
o2cloud find invoice           # case-insensitive search
```

</details>

<details>
<summary><b>⬆️ Upload</b></summary>

```bash
o2cloud upload ./report.pdf                      # to the root folder
o2cloud upload ./report.pdf --folder 12345679    # to a folder (by ID)
o2cloud upload ./a.jpg ./b.jpg /Photos/2024      # the last argument says where
o2cloud upload-dir ./holidays                    # creates holidays/ and uploads into it
o2cloud upload-dir ./holidays                    # again: skips what's already there
o2cloud upload-dir ./holidays --ext jpg,mp4      # only these extensions
o2cloud upload-dir ./holidays --update --dry-run # what changed since the last upload
o2cloud upload-dir ./holidays --update           # upload new and changed files
o2cloud upload-dir ./holidays --update --delete --dry-run  # what mirroring would upload, update and delete
o2cloud upload-dir ./holidays --update --delete  # mirror: also trash what is no longer local
o2cloud upload-zip ./project                     # uploads project.zip (run again to carry on if it fails)
o2cloud upload ./disk.iso                        # over 4 GB: disk.iso.001, disk.iso.002, …
```

</details>

<details>
<summary><b>⬇️ Download</b></summary>

```bash
o2cloud download /Documents/report.pdf           # saved as ./report.pdf
o2cloud download 1234567890 -o ~/Desktop/copy.pdf
o2cloud download /disk.iso                       # joins disk.iso.001, .002, … into disk.iso
o2cloud download-dir /Photos -o ~/backup         # ~/backup/Photos with every subfolder
o2cloud download-dir / -o ~/o2-account           # the whole account (e.g. before leaving)
o2cloud download-dir / -o ~/o2-account           # again: resumes after a cut
o2cloud download-dir --label 78778466 -o ~/Moments   # a moment's photos, by ID or name
```

</details>

<details>
<summary><b>🖼️ Photos, music and moments</b></summary>

```bash
o2cloud media photos                             # every photo, wherever it is
o2cloud media music --json                       # every song, with its tags
o2cloud labels --kind moments                    # O2 Cloud's moments ("A day like today…")
o2cloud labels --kind places                     # photos grouped by place
o2cloud thumbnails 1234567890 1234567891 --json  # thumbnails of these files
```

</details>

<details>
<summary><b>🔗 Share</b></summary>

```console
$ o2cloud share /Photos/2024
✓ Public link created for /Photos/2024/ — anyone with it can access it:
https://cloud.o2online.es/share/f/EXAMPLE-TOKEN
  (link 100001; remove it with `o2cloud unshare 100001`)

$ o2cloud shares
LINK ID     USES  URL                                            FOLDER
100001         3  https://cloud.o2online.es/share/f/EXAMPLE-TOKEN  /Photos/2024/

$ o2cloud unshare /Photos/2024
✓ /Photos/2024/ is no longer shared
```

The URL is printed alone on standard output, so scripts can capture it: `url=$(o2cloud share /notes.pdf)`.

</details>

<details>
<summary><b>🗂️ Organize and delete</b></summary>

```bash
o2cloud mkdir /Photos/2024              # create a folder
o2cloud mkdir -p /Photos/2024/Summer    # creating missing parents too
o2cloud mv /notes.pdf /Documents        # move a file...
o2cloud mv /Photos/2024 /Archive        # ...or a whole folder
o2cloud rename /Documents/notes.pdf notes-2024.pdf
o2cloud rename /Archive/2024 Photos-2024
o2cloud cp /Documents/notes.pdf /Backup                  # copy, on the server
o2cloud cp /Documents/notes.pdf /Backup --name old.pdf   # with another name

o2cloud rm /Documents/notes-2024.pdf    # a file
o2cloud rm /Photos/old -r               # a folder and its contents (asks first)
o2cloud rm /Photos/old -r -y            # same, without asking (for scripts)

o2cloud trash                           # what is in the trash, with IDs
o2cloud trash restore 38104027 1625561712   # bring them back where they were
o2cloud trash rm 1625561712             # delete one for good (asks first; -y for scripts)
o2cloud trash empty                     # delete everything in it for good (asks first)
```

</details>

<details>
<summary><b>🩹 Fix files</b></summary>

```bash
o2cloud fix ./photos            # list files whose extension lies, JPEGs O2 Cloud rejects, and names it changes
o2cloud fix ./photos --apply    # rename them and repair the JPEGs, keeping their dates
```

</details>

## ⚠️ Good to know

> [!NOTE]
> **A session ends when it goes unused for a while** (about two hours in our tests; one in constant use lasted over 14 hours), and the default login doesn't renew it. When it expires, the next command at a terminal opens the login window again. Without a terminal (a script or an app) it stops with exit code 4: run `o2cloud login`. `o2cloud status` tells you whether yours is still active. A long `upload-dir` that hits an expired session stops, and running it again carries on where it stopped. The [advanced login](#-advanced-staying-logged-in-without-sms) renews itself.

> [!WARNING]
> **Shared links are public**: anyone with the URL can open the file or folder. Sharing the root folder is refused, since it would publish the whole account.

- **Deletes go to the trash**, so they can be restored: `o2cloud trash` lists it and `o2cloud trash restore <id>` brings a folder (with everything in it) or a file back where it was. What is inside a trashed folder isn't listed on its own; it comes back with the folder. A folder comes back as `name (1)` if its place has a folder of that name again, and a file next to a newer one of its name (both kept). O2 Cloud deletes what is in the trash for good after a while (60 days; `quota` says it).
- **An account can have at most 10,000 folders**, the root aside (creating one more fails with `FOL-1035`), and **folders in the trash count too** until they're deleted for good. `upload-dir` counts the folders an upload needs before starting: if they don't fit, it doesn't start (with `--dry-run`, it says so; its `--json-lines` summary has `new_folders`). Folders in the trash are freed with `o2cloud trash rm <id>` or `o2cloud trash empty`. Both ask first (or take `-y`) and can't be undone. `trash rm` takes only IDs the trash lists right then and that aren't in use, as O2 Cloud would delete anything given to it; if the same ID is a folder and a file there, say `folder:<id>` or `file:<id>`.
- **Nothing is overwritten**: `download` never replaces a local file, and `mkdir`, `mv`, `cp` and `rename` refuse to make a second item with the same name in the same place.
- **Running a transfer again carries on**: uploads skip what's already there, and downloads resume where they stopped.
- **New uploads take up to a minute to show up** in listings. Their IDs work right away.
- **Many photos go faster with `-j`**: O2 Cloud processes each photo before it answers (about a second each), so with `upload-dir` they go one after another unless you send several at once. In our test, 24 photos of about 9 MB took 38 s with `-j 1` and 8.5 s with `-j 8` (files O2 Cloud doesn't process went from 18 s to 5 s).
- **`--bwlimit 10M`** caps how fast a run uploads or downloads, as rsync's does (in bytes a second: `10M` is about 84 Mbit/s; with `-j`, the transfers share it).
- **Not supported yet:** unsharing a file, and copying folders. Use the website for those.

<details>
<summary><b>⬆️ Uploading: files already there, <code>--update</code> and conflicts</b></summary>

- **Files already there:** `upload`, `upload-dir` and `upload-zip` skip a file (or part) the target folder already has with the same name and size (the contents aren't compared), so running them again carries on where they stopped. A file there with the same name but another size (whole, or in parts, also when it crossed the 4 GB part size) is a conflict, settled by `--on-conflict`:
  - `ask` (the default at a terminal): shows both copies' size and date and asks: overwrite, skip, overwrite all, skip all, or quit. `upload-dir` asks everything before uploading anything, so the run then goes on by itself.
  - `fail` (the default otherwise, e.g. in a script, an app, or with the messages sent to a file): doesn't upload it and ends with exit code 5. With `--json` the entry has `"action": "conflict"`, the local `size` and `modified`, and `cloud` with the cloud copy's `id` (or `parts`), `size` and `modified`, so an app can ask its user and run it again with `overwrite` or `skip`.
  - `skip` (or `--skip-existing`): leaves the cloud's copy alone (`"action": "differs"`).
  - `overwrite`: uploads the new version, and once that worked moves the old one to the trash and gives the new one its name (`"action": "updated"`, with `replaced`).
  - `duplicate`: uploads everything anyway, as before 1.0: O2 Cloud keeps both, naming the new one `name (1)`, and files already there are uploaded again.
- **`upload-dir --update`** also uploads files that changed locally: another size, or a modification date more than 2 seconds newer than the one the cloud's copy was uploaded with. It uploads the new version first, and only when that worked moves the old one to the trash and gives the new one its name, so a failed upload leaves the old version alone. A file older locally than in the cloud is left alone, even if its size differs: `--update` never puts an older version over a newer one. `overwrite` and `--update` also replace a file of the same size that is newer locally (a container or database that changed in place). Files are compared by name, size and date, not contents. `--dry-run` shows what it would do: worth running first on a large folder.
- **An upload O2 Cloud doesn't answer may still have gone up.** When O2 Cloud answers `502`/`504` once the whole file (or part) was sent, the connection dies waiting for the answer, or the answer can't be read, the file may be stored all the same (seen listed minutes after a `504`). Instead of failing, `upload`, `upload-dir` and `upload-zip` wait for it to show up in its folder: 2 minutes, plus 4 per GB, up to 20 (`O2CLOUD_LANDED_WAIT` sets it, in seconds). It's taken as the file only if it has its name, size and date and was uploaded after it was sent (never an old copy being replaced); then the run carries on. If it doesn't show up, the run fails as before, saying to wait a while before running again; after two such waits in vain in one run, the rest aren't waited for. `--json-lines` has a `waiting` event (`reason: "unanswered"`, `patience_s`).
- **`upload-zip` keeps its zip until the upload is done.** It builds the `.zip` in a folder of its own (`O2CLOUD_ZIP_DIR`, or the user's cache folder: `~/Library/Caches/o2cli/zips` on macOS, `~/.cache/o2cli/zips` on Linux, `%LOCALAPPDATA%\o2cli\zips` on Windows) and deletes it once it is up. If the upload fails (a big zip goes up in parts, and O2 Cloud can answer an error at the end of one), the zip is kept, and the message says where: running the same `upload-zip` again, with the directory unchanged (the same files, sizes and dates), uploads that very zip and skips the parts already up, instead of zipping again. If the directory changed, it zips again and says so; the parts of the old zip then are another version (a conflict, as for any file). `--discard` deletes the kept zip (even once the directory is gone); one kept over 30 days, or left half-written by a run cut short over 2 days ago, is deleted by the next `upload-zip`. A directory that holds that folder (`upload-zip ~`) is zipped without it. `O2CLOUD_ZIP_DIR` must be a folder only you can change. Files already compressed (photos, videos, music, archives, Office documents) are stored as they are instead of compressed again, which is much faster. In `--json`, `local` is the zip's path in that folder; `--json-lines` has `zipping` (`files`, `bytes`) and `zipped` (`path`, `size`) events, and `zip_kept` (`path`, `size`) when it's kept.
- **Uploaded moments ago:** `upload`, `upload-zip` and `upload-dir` remember what this computer uploaded and wait (up to 2 minutes) for it to be listed before deciding, so running them again right away, for example after the session expired, doesn't upload those files twice. Files uploaded from elsewhere moments ago may still not be seen.
- **Skipped:** `upload-dir` skips hidden files and folders (`.git`, `.DS_Store`…), because O2 Cloud rejects them, and the files the OS keeps for itself (`Thumbs.db`, `desktop.ini`, `$RECYCLE.BIN`…). `upload-zip` includes them inside the zip. It doesn't send empty `.jpg`, `.jpeg`, `.png`, `.gif`, `.webp` or `.heic` files either (O2 Cloud rejects empty images); other empty files are uploaded.
- **Symlinks:** links to files are followed; links to folders are skipped with a warning, so a link back to a parent folder can't cause an endless loop. A link to something that no longer exists is skipped.

</details>

<details>
<summary><b>🔁 Mirroring with <code>upload-dir --update --delete</code></b></summary>

Once the uploads are done, what the cloud folder has and the directory no longer has (files and whole folders, such as copies named `name (1)`, a folder moved or deleted locally, or files uploaded from the web) goes to O2 Cloud's trash, from where it can still be restored. Only inside the folder the directory is uploaded to, never above it. Names are compared as O2 Cloud keeps them.

**Copies under the very same name:** two uploads of a file at the same time can leave the folder with several copies under its exact name (not `name (1)`), which `download` then calls ambiguous. `--delete` moves the extra ones to the trash and keeps the oldest, but only if all of them are alike and like the local file: the same size, the same date as the local one, and the same creation date, checked again on a fresh listing of the folder (one per folder for the run). If any differs, they are all left (they may be different files). Without `--delete` they're only said, each with its IDs for `o2cloud rm <id>` (`--json` has them as `duplicates`).

**Never deleted** (and said, except the first): hidden and system files and folders (`.git`, `Thumbs.db`…, which `upload-dir` doesn't upload either), and a folder holding any; the parts of a file uploaded in parts; a replacement's temporary copy (`*.o2-replacing-*`), and a folder holding one; anything of that name on the local disk (a link, another case, a name beyond O2 Cloud's limits); a name that only differs from a local one in case, spaces or emoji; O2 Cloud's copy of a local file or folder whose name it changes (`"a.jpg"` is kept as `a.jpg`, see below), though its `name (1)` copies go; and what a local folder with no file anywhere in it holds in the cloud (a disk not mounted there would otherwise empty it).

**A drive or a network share** (`D:\`, `\\NAS\share`) has no name of its own, so its contents go straight into the `--folder` given, and `--delete` mirrors it into that folder itself. That folder can't be the account's root; the run says so before it starts, the half limit applies however few files there are, and if nothing in the folder has a name the share has, it stops, also with `--delete-max` (give the folder its copy is in, or an empty one).

**Safeguards:**
- What would be deleted is worked out from the server's own listing (not the cache) before anything is uploaded, and again just before deleting, with the directory read again: only what both agree on goes, so nothing changed meanwhile is deleted on an old plan.
- Nothing is deleted if an upload failed, was a conflict, or was left out for O2 Cloud's limits on names or depth (a renamed folder that didn't go up would otherwise lose both copies).
- Before deleting, it asks O2 Cloud's change log (after 10 s: it takes a few seconds to show a change) what changed in the account since the plan, besides this run's uploads. A file changed, moved or renamed meanwhile isn't deleted; and if anything changed, no folder is deleted, as a new or moved file could be inside. Folders are deleted like `rm -r`. Something uploaded elsewhere in the last seconds before a folder is deleted can still go with it, to the trash.
- More than 1,000 files and folders, or without `--delete-max` more than half the cloud folder's files, stops the run before anything is uploaded; `--delete-max <n>` allows up to `n` (and then the half rule doesn't apply). If the second plan is over the limit, nothing is deleted.
- Two local names O2 Cloud would store as one (`a😀.jpg` and `a.jpg`, or `"a.jpg"` and `a.jpg`), or that differ only in how their accents are encoded: the upload goes on, but nothing is deleted, as which cloud copy is which can't be told. A directory with no files, or whose own name has emoji or quotes around it, is refused.
- Whenever deletions are held back for one of these reasons, it says why and the run ends as partial (exit code 6); the `--json-lines` summary has the reasons in `delete_withheld`.
- `--delete` doesn't go with `--ext`. `--dry-run -v` lists what it would delete; each deletion is also said as it happens.

</details>

<details>
<summary><b>⬇️ Downloading</b></summary>

- **`download-dir`** recreates the folder inside `-o` (the whole account, `/`, goes straight into it, phone-app photos included), with empty subfolders, and joins the files this CLI uploaded in parts (someone's own `x.001`, `x.002`… volumes, uploaded as files, come down as they are). Each file is written to a hidden `.<id>.o2part` next to it and renamed when complete, with the date it had when it was uploaded. Files already there with the same size are skipped, and a cut download is resumed from where it stopped. `--dry-run` says what it would download, resume, skip or leave alone, without a request per file.
- **Names** your system can't use are adjusted (control characters; on Windows also `<>:"|?*`, trailing dots and spaces, and `CON`…). Two names that differ only in case or in how their accents are encoded get the file's ID added, so nothing is lost on a case-insensitive disk; `--json` marks those `renamed`. A folder uploaded from here with emoji in its name is found under its own name, not downloaded again next to it.
- **`download`** never overwrites an existing local file. Without `-o`, it only uses the file's name, never a directory sent by the server. It writes the file in place with a hidden `.<name>.o2dl` next to it while it's incomplete: if it's cut, the same command resumes it. The finished file gets the date it had when it was uploaded.
- **A connection that goes dead** (a laptop asleep, a Wi-Fi change) is given up after 2 minutes without data, with exit code 7; running the command again carries on.

</details>

<details>
<summary><b>📦 Files over 4 GB</b></summary>

4 GB is the most O2 Cloud takes in one upload, so bigger files go up in parts named `name.001`, `name.002`, … `download name` joins them, and so does `cat name.0* > name` (or 7-Zip) after downloading the parts some other way. `download` refuses to join them if a part is missing or doesn't belong with the others.

`rm`, `mv`, `rename`, `cp` and `share` also take the file by its own name and act on all its parts; naming one of its parts on its own (`name.002`) is refused, since it would break the file (its ID still works). Uploading a file in parts where parts of one with the same name already are resumes it if they are parts of this same file (same size and date), and is otherwise another version: a conflict, or replaced with `--update`. A part there twice (a run cut between sending it and O2 Cloud listing it sends it again) is resumed with its oldest copy, and once O2 Cloud lists both, the extra copy goes to the trash (`duplicates_trashed` in `--json`; `--dry-run` lists it as `duplicates`). Meanwhile `download` takes the oldest copy, and `download-dir` downloads the parts as they are. Copies that differ in date aren't taken for one part: the error names the part and their IDs, to move the wrong one to the trash. A file that grew past the part size (or shrank below it) replaces its old parts (or whole file) with `--update`. A `name.001` that is itself a local file next to `name` is never taken for a part of it.

</details>

<details>
<summary><b>🔤 Names, emoji and O2 Cloud's limits</b></summary>

- **Accents, however encoded:** macOS gives some disks' names with their accents decomposed (`e` + `´`), while Windows, phones and the website send them composed (`é`). O2 Cloud keeps each as it came, so they can be two names to it. Uploads match them anyway: a local `canción` finds the cloud's `canción` either way, and what is already there keeps its cloud name. New files and folders are named with their accents composed. `upload-dir --delete` compares them the same way.
- **Emoji in names:** O2 Cloud drops emoji and other characters outside Unicode's Basic Multilingual Plane from file and folder names (`foto 😀.jpg` is kept as `foto .jpg`). Uploads say so, and compare names as O2 Cloud keeps them, so such files aren't uploaded again. A name with nothing else before its extension (`😀.jpg`), or a folder named only with emoji, can't be uploaded: rename it first (O2 Cloud would keep such a folder with no name at all; the CLI now copes with one made elsewhere).
- **Quotes around a name, a final dot:** O2 Cloud also takes off the quotes wrapping a name (`"a.jpg"` and `'a.jpg'` are kept as `a.jpg`, a folder `"fotos"` as `fotos`) and one final dot of a file name (`a.` is kept as `a`); quotes inside a name (`a"b.jpg`) and other symbols are kept. Such names come from scripts or web backups that saved the quotes of a download's name. The CLI can't find them again under their own name, so each `upload-dir` sent them again and O2 Cloud kept a `name (1)` copy (a whole new folder, for a folder). `upload-dir` and `upload` now say so, and `--delete` keeps O2 Cloud's copy (not its `(1)` copies). The fix is renaming them: `o2cloud fix ./backup --apply` renames them to the name O2 Cloud keeps (with the right extension too, if it was wrong), unless that name is taken, two would get it, or it would be hidden or empty (the folder you give it is only checked, not renamed; files big enough to go up in parts are left as they are, as their parts keep their names); then a `upload-dir --update --delete` finds them and moves the `(1)` copies to the trash (if that is more than half the folder, `--dry-run -v` first and then `--delete-max <n>`). A name of only quotes (`""`) can't be uploaded.
- **Limits:** a file name can be up to 255 bytes in UTF-8 (255 plain letters, but only 129 `ñ` or 87 `日`), a folder name up to 255 characters, and folders can go 20 levels below the root. There is no limit on the whole path, since O2 Cloud stores names, not paths. `upload-dir` leaves out (and reports) what doesn't fit instead of stopping halfway, and `mkdir`, `rename` and `upload` say which limit was hit.
- **Long paths on Windows:** local paths over 260 characters work without turning on `LongPathsEnabled`.

</details>

<details>
<summary><b>🩹 File types, <code>fix</code> and what O2 Cloud rejects</b></summary>

- **O2 Cloud checks what it stores:** files that are empty or damaged, or whose content doesn't match their extension (a HEIC photo named `.jpg`), are rejected with `MED-1050` or `MED-1000`, every time, so retrying won't help. When an upload fails this way, the error says what the file is.
- **Extensions that lie:** Instagram saves its photos as WebP named `.jpg`, and a HEIC photo from an iPhone is often renamed `.jpg`. Windows and other viewers then can't open them, and O2 Cloud rejects a HEIC named `.jpg`. `o2cloud fix ./photos` finds them by their first bytes (photos: JPEG, PNG, GIF, WebP, HEIC, AVIF, BMP, TIFF; also videos, audio and PDFs), and `--apply` renames them to the right extension. One whose right name is taken is left alone and said. Files that could be either (an M4A in a generic MP4 container, a FLAC with an ID3 tag) are left alone.
- **JPEGs rejected with `MED-1000`:** some software splits a large colour profile into chunks all labelled "1 of 1"; viewers cope, O2 Cloud doesn't. `fix --apply` relabels the chunks in place (about 12 bytes; the image and the file's date are kept).
- **What O2 Cloud shows as photos, videos and music** (checked live; it goes by the extension): photos are `.jpg`/`.jpeg`, `.png`, `.gif`, `.webp` and `.heic`; videos `.mp4`, `.mov`, `.avi`, `.mkv` and `.webm`; music `.mp3`, `.m4a` and `.wav`. Everything else, `.avif`, `.bmp`, `.tif`, `.3gp`, `.flac`, `.ogg` and `.opus` among them, is kept as a plain file: no thumbnail, player or duration. An old phone's `.3gp` video, for instance, shows as a video only if named `.mp4`. `fix` says when the right name is one O2 Cloud keeps as a plain file.

</details>

## 🧩 For scripts and apps

Most commands take `--json` and print one JSON value to stdout; progress messages go to stderr. `upload`, `upload-dir`, `upload-zip`, `download` and `download-dir` can instead print events as they happen with `--json-lines`. Every error is `Error: …` on stderr and, with `--json`, also a JSON value on stdout:

```json
{ "error": { "code": "session_expired", "message": "Session expired: …", "retryable": false, "exit_code": 4, "run": "3fa9c1d2" } }
```

When the session has expired, the login window only opens by itself at a terminal. A script or an app gets exit code 4, and logs in with `o2cloud login` when it chooses (set `O2CLOUD_LOGIN_WINDOW=1` to open it anyway).

> **Upgrading from 0.x?** 1.0 changed exit codes, errors with `--json`, the login window and uploads of files already in the cloud: see [MIGRATING.md](MIGRATING.md).

<details>
<summary><b>🚦 Exit codes</b></summary>

| Code | Meaning | `code` in JSON |
|---|---|---|
| `0` | Done | |
| `1` | Anything else | `io`, `config`, `api_error`, `login_window`… |
| `2` | A request it won't carry out as given (bad arguments, an ambiguous name, a change O2 Cloud doesn't allow) | `invalid`, `ambiguous` |
| `3` | Not found | `not_found` |
| `4` | Not logged in or session expired: run `o2cloud login` | `not_logged_in`, `session_expired`, `auth_failed` |
| `5` | Conflict: something with that name is already there | `conflict` |
| `6` | Some files of a run failed and the rest were done: run it again, what's already there is skipped | `partial_failure` |
| `7` | The network or O2 Cloud failed: worth trying again later | `network`, `server_error`, `bad_response` |

`retryable` is `true` for 6 and 7. Exit codes are the same with `--json-lines`.

</details>

<details>
<summary><b>📡 <code>--json-lines</code> events</b></summary>

```json
{"event":"start","command":"upload-dir","files":3,"bytes":40000004,"schema":1,"run":"3fa9c1d2"}
{"event":"progress","local":"big.bin","bytes":8126464,"size":20000000}
{"event":"file","local":"big.bin","action":"uploaded","ids":[1615362889],"id":1615362889,"size":20000000,"sha256":"9f2c…"}
{"event":"summary","files":3,"uploaded":3,"skipped":0,"conflicts":0,"failed":0}
```

- `start` opens the run, with `files`, `bytes` and the format's version, `schema`.
- `progress` comes at most four times a second per file, with the bytes moved so far.
- `file` is the same entry `--json` gives. It has `ids` (always a list) and, for a file uploaded whole in this run, its `sha256`, computed while it's read to be sent.
- `retry` says the server was busy, failing or still processing a file, and the request (or an upload) goes again.
- `waiting` says a replacement is waiting for O2 Cloud to finish checking the cloud copy (one uploaded moments ago), up to 2 minutes, with the file's `name`.
- `summary` gives the counts.
- `error` closes a run that failed, as in `--json`.

</details>

<details>
<summary><b>📋 JSON fields of each command</b></summary>

```console
$ o2cloud upload ./movie.mkv --json 2>/dev/null
{ "id": 1234567890, "name": "movie.mkv", "folderid": 12345678, "size": 1048576 }
$ o2cloud mkdir -p /Backups --json 2>/dev/null
{ "id": 12345679, "path": "/Backups", "created": false }
```

- `ls`: `path`, `folders` (`id`, `name`, and the `files` and `size` they hold, `null` with `--folder-only`) and `files` (`id`, `name`, `size`, `date`, `added`). `date` is when the file was taken or created (else when it was uploaded), `added` when it was added to the account, as the web's "added date" (a rename or move doesn't change it; a copy is added when it's made). `ls -a --json` is a list of files with their `path`.
- `find`: `folders` (`id`, `name`, `path`) and `files` (`id`, `name`, `size`, `date`, `added`, `path`), as in `ls --json`.
- `upload` and `upload-zip`: one object for one file, a list for several: `local` (the path given), `name`, `folderid`, `size`, `action` (`uploaded`, `skipped` if it was already there, `updated` with `replaced`, `differs`, `conflict` with `cloud` and `modified`, or `failed` with `error` for one of several), `ids` (always a list), `skipped`, and `id` (or `parts`, one ID per part, for a file uploaded in parts). If a single file fails (other than a conflict), there's no entry: stdout has the JSON error instead. Use the IDs in scripts: a new upload takes up to a minute to show up in `ls`, `find` and paths, but `rm`, `mv`, `rename`, `cp`, `share` and `download` accept its ID right away (waiting a few seconds for the server if needed).
- `upload-dir`: an array with one object per file: `local` (its path inside the directory), `name`, `folderid`, `size`, `skipped`, and `id` (or `parts`), or `error` if that file failed. An empty image isn't sent: it has `"skipped": true, "empty": true` and no `id`. Each entry also has `ids` (always a list) and `action`: `uploaded`, `skipped`, `empty`, `failed`, `differs` (another size than in the cloud, left alone with `--on-conflict skip`), `conflict` (another size, not uploaded), `updated` (plus `replaced`, the IDs of the old version now in the trash) or, with `--update`, `older`. An `older` entry has the cloud copy's `id`, and a `differs` entry its `id`, or `parts` if it's in parts. With `--dry-run` the entries have `"dry_run": true`, no `skipped`, and `action` is what it would do: `upload`, `update` (plus `replaces`), `resume`, `unchanged`, `differs`, `conflict`, `older`, `empty`, or `failed` for a file beyond O2 Cloud's limits; `folderid` is `null` for a folder that doesn't exist yet. With `--delete`, each file or folder moved to the trash has an entry with `action` `deleted` (`delete` with `--dry-run`, `failed` with an `error`), `cloud` (its path inside the uploaded folder), `id`, `folder` (`true` for a folder), `files` (how many files it held) and `folders` (how many folders, itself included); the `--json-lines` summary adds `deleted`, `deleted_folders`, `delete_failed` and `delete_withheld` (why deletions were held back, if they were; `delete` and `delete_folders` with `--dry-run`). A file there more than once (its parts, or under its very name, all alike) has `duplicates` (the extra copies' IDs: with `--dry-run`, or those left in a real run) and `duplicates_trashed` when they went to the trash.
- `download`: `id` (or `parts`, for a file uploaded in parts), `ids`, `name`, `path` (where it was saved, absolute), `size` and `"action": "downloaded"`.
- `download-dir`: an array with one object per file: `id` (or `parts`), `name`, `cloud` (its path in the cloud), `local` (its path inside the output folder, with `/`), `path` (where it was saved), `folderid`, `size`, `action` (`downloaded`, `skipped` or `failed`), `error` if it failed, and `renamed: true` if its local name differs from the cloud one. `path` is relative if `-o` was. With `--dry-run`, the entries have `"dry_run": true` and `action` is what it would do with what's on disk: `download`, `resume` (a cut download it would carry on), `skipped` (already there) or `failed` (a local file of that name it won't overwrite).
- `labels`: an array of labels: `id`, `name`, `kind` (`moment`, `place`, `person`, `album`), `origin` (O2 Cloud's: `flashback`, `event`, `geolocalized`, `face`, `omh`, `shared_label`), `count`, `date`, `cover` (the ID of its cover photo), `thumbnail` (its cover's, or its first photo's), `location` (`{"lat", "lon"}`, where that photo was taken, if it has GPS data; otherwise `null`) and `items` (the IDs of its photos and videos). `labels <label> --json` is one label with `files` (`id`, `name`, `size`, `date`, `path` — `/name` for files with no folder, such as the phone app's photos, and `null` only for one not listed yet —, `type` — `picture` or `video` —, `location`, `thumbnail` of about 320 px and `preview` of about 1440 px).
- `media <kind>`: an array of files with `id`, `name`, `size`, `date`, `path`, `type` (`picture`, `video`, `audio`, `file`), `location`, `thumbnail`, `preview`, `url` (opens or streams the file; signed like the thumbnails) and, for music, `duration` in seconds and the song's tags: `title`, `artist`, `album`, `track` (a number) and `genre` (`null` where the file has none).
- `thumbnails`: an array with one entry per ID that exists, in the order given: `id`, `type` (`picture`, `video`, `audio`, `file`), `thumbnail` (about 320 px) and `preview` (about 1440 px), `null` for files without them (audio, documents other than PDFs, and files O2 keeps as plain files, such as `.bmp` or `.3gp`). A file uploaded seconds ago may be left out while O2 processes it (a document for some 5–10 s); ask again later.
- Thumbnail and file URLs (`thumbnail`, `preview`, `url`) are signed: they open without the session for a while (a request with no `User-Agent` gets a 403; browsers always send one). Treat them like the photos themselves.
- `fix`: an array with one object per file (or folder) with a problem: `path`, `problem` (`name`, `extension`, `mislabelled` or `damaged`), `fixed`, and `error` if renaming or repairing it failed. A `name` entry has `stored_as` (what O2 Cloud keeps it as) and `rename_to` (`null` if nothing would be left), plus `named_as` and `is` if its extension is wrong too; an `extension` entry has `named_as`, `is` and `rename_to`; the others have `chunks`.
- `mkdir`: `id`, `path`, and `created` (`false` when `-p` found it already there).
- `cp`: `id` of the copy, `name`, `folderid`, `path`, and `source` (the original's ID); for a file in parts, `parts` and `source_parts` instead of `id` and `source`.
- `share`: `id` and `url` of the link, `path`, and `folder` (`true` for a folder; its `id` is what `unshare` takes).
- `shares`: an array of links: `id`, `url`, `uses`, `folderid`, `path` and `foldername`.
- `quota`: `quota`, `used`, `free`, `softdeleted` (in the trash; `used` counts it too), in bytes, `nolimit`, and `limits`, as O2 Cloud gives them (`null` if it doesn't): `trash_expiry_minutes` (how long the trash keeps things), `folder_move_items` and `folder_delete_items` (the most items a folder move or delete takes) and `max_upload_mb`.
- `trash`: `items`, each with `id`, `kind` (`folder`, `file`, or `unknown` for something this version can't handle), `name`, `mediatype` (`picture`, `video`, `audio`, `file`; `null` for a folder), `size` (`null` for a folder), `deleted` and `deleted_ms` (when it was moved there), `expires` and `expires_ms` (when O2 Cloud deletes it for good, `null` if unknown) and `origin`; then `folders` and `files` (how many), `trash_size` (bytes, from `quota`: it includes what is inside trashed folders, so it isn't the sum of `size`), `trash_expiry_minutes` and `truncated` (`true` if the listing stopped early). O2 Cloud doesn't say where an item was.
- `trash restore`: `restored` (`id`, `kind`, `name` — the name it has now, `o2t (1)` for a renamed folder —, `folder_id` and `path` where it is now), `failed` (`id`, `kind`, `name`, `error`), `verified` (the trash was listed afterwards to check) and `warnings`. An ID not in the trash makes it do nothing (exit 3); some failing, exit 6.
- `trash rm`: `deleted` and `failed` (as in `restore`), `verified` and `aborted` (`true`, with nothing deleted, when the question was answered no).
- `trash empty`: `emptied`, `folders` and `files` (what the trash listed before: anything moved there meanwhile went too), `freed` and `trash_size` (bytes), `left` (items listed afterwards), `purged` (how many of those listed before O2 Cloud's empty left, then deleted one by one as `trash rm` does, each checked just before; `null` if the trash couldn't be listed again), `not_deleted` (those still there, with `id`, `kind`, `name` and `error`; exit 6 if any), `verified` and `aborted`.
- `status`: `logged_in`, `phone`, `since`, `session` (`active`, `expired` or `unknown`), `renews_silently`, `login` (`app` for the login that renews without SMS, `web` otherwise), and `storage` (as in `quota`, or `null`).

</details>

## 🖥️ Logging in without a login window

Normally `o2cloud login` opens a small window for your phone number and SMS code. On a machine without a display (a server, an SSH session), or wherever that window can't open (`login` then says so), log in with the session cookies of a browser instead:

1. Log in at [cloud.o2online.es](https://cloud.o2online.es) in any browser.
2. Open the developer tools (F12) → **Application** (Chrome/Edge) or **Storage** (Firefox) → **Cookies** → `https://cloud.o2online.es`.
3. Copy the values of the `JSESSIONID` and `validationKey` cookies (the browser shows the second one with a capital K), and pass them to `login`:

```bash
o2cloud login --jsessionid "<JSESSIONID>" --validationkey "<validationkey>"
```

To keep them out of your shell history, pass them as environment variables instead:

```bash
export O2CLOUD_JSESSIONID="<JSESSIONID>" O2CLOUD_VALIDATIONKEY="<validationkey>"
o2cloud login
```

The cookies are checked against O2 Cloud before they are saved. Treat them like a password: anyone who has them can reach your account until the session expires. Like any session, this one ends when it goes unused for a while; after that, copy fresh cookies and log in again.

## 🧪 Advanced: staying logged in without SMS

> [!WARNING]
> **Advanced, use at your own risk.** This logs in through the **mobile app's** OAuth flow instead of the web one. It needs the app's OAuth **client id and client secret** (the CLI does **not** ship them: you supply them) and makes the CLI identify to Telefónica as the official app. It relies on an undocumented flow that may stop working if Telefónica changes it or rotates the credentials. The default `login` above is the supported one.

<details>
<summary>How to use it</summary>

The upside: this login stores a refresh token, so the session **renews itself without a new SMS code** (for about 60 days). That makes scheduled and unattended jobs practical.

```bash
export O2CLOUD_OAUTH_CLIENT_ID="<client-id>"
export O2CLOUD_OAUTH_CLIENT_SECRET="<client-secret>"
o2cloud login
```

You still enter your phone number and SMS code once in the login window. After that, when the session expires the next command renews it silently:

```console
$ o2cloud ls
→ Session expired, trying silent re-login...
✓ Session refreshed silently
📁 /
...
```

The client id and secret are stored with the session in `auth.json` (readable only by you; `logout` deletes them), so if a renewal ever fails, the login window that opens uses this same login again and the session keeps renewing itself. `o2cloud login` does too, until you `logout`. `o2cloud status` shows whether your session renews on its own. Keep the client secret out of the repository and your shell history: prefer the environment variables over the `--oauth-client-id` / `--oauth-client-secret` flags, and never commit it.

</details>

## 🐞 Reporting a problem

If something goes wrong, run

```sh
o2cloud debug-report
```

and attach the `o2cloud-report-….zip` it writes to an [issue](https://github.com/danielperez9430/o2cloud-cli/issues). It has the version, your system, your settings (never the session keys) and the logs of the last 3 runs, with every file and folder name replaced by a stand-in that keeps what name bugs need (extension, length, accents, trailing dots). Nothing is sent anywhere; look it over before attaching it. `--stdout` prints it instead, and `--include-names` keeps the names.

<details>
<summary>Logs, <code>--debug</code> and what never appears in them</summary>

Every error ends with the run's ID (`… [run 3fa9c1d2]`), which finds its log. Each run keeps a small log in the cache folder (`~/Library/Caches/o2cli/logs` on macOS, `~/.cache/o2cli/logs` on Linux, `%LOCALAPPDATA%\o2cli\logs` on Windows): the last 10 runs of commands that change or transfer something (`ls`, `find`, `status` and the like keep none), at most 5 MB each (50 MB with `--debug`; past that, only warnings and errors), removed by `o2cloud logout`. `O2CLOUD_LOG_FILE=0` turns it off.

Long transfers show a progress bar (files, bytes, speed, time left); `-v` adds a line for each file, and `-q` shows only warnings and errors. `upload-dir --update` (and `--delete`) always lists what it changed: `+ path` for a file uploaded, `↻ path` for one updated, `🗑 path` for one moved to the trash; files already there aren't listed (`-v` adds them, as `=`). On a first `--update` of a large folder that is a line per file; `-q` hides them. Without `--update` those lines come with `-v` (a replacement is always listed). `--dry-run` lists what it would do: `+`, `↻`, `…` to resume, `−` to trash. To see what a command does step by step (each request, retries, and why each file is uploaded, skipped or left alone), add `--debug`: it shows it on stderr and keeps it in the run log in full. `O2CLOUD_LOG=debug` does the same for apps and scripts, and `O2CLOUD_TRACE=1` shows only the requests. Session keys, tokens and signed download links never appear, on screen or in the logs; nor does your phone number in logs, reports or error messages (`status` and `login` show it, as they're meant to).

</details>

## ⚙️ How it works

O2 Cloud runs on **Synchronoss OneMediaHub**. `o2cloud` talks to the same API as the O2 Cloud website, and by default logs in the same way: Telefónica's OAuth2 / OpenID Connect login, with PKCE handled by the O2 Cloud server, so the default login needs no client secret. You type your phone number and SMS code in the login window, never in the terminal.

<details>
<summary>Where it keeps the session and the file list, and speed on large accounts</summary>

The session is stored in `auth.json`, and a cache of the account's file list (names, sizes, dates and folders) in `media-cache.json` (its state) and `media-list.json` (the files):

| OS | Session | File list cache |
|---|---|---|
| macOS | `~/Library/Application Support/o2cli/auth.json` | `~/Library/Caches/o2cli/media-cache.json`, `media-list.json` |
| Linux | `~/.config/o2cli/auth.json` | `~/.cache/o2cli/media-cache.json`, `media-list.json` |
| Windows | `%APPDATA%\o2cli\auth.json` | `%LOCALAPPDATA%\o2cli\media-cache.json`, `media-list.json` |

On macOS and Linux these files are readable only by your user (`0600`). `o2cloud logout` deletes them.

**Speed on large accounts:** listing every file takes one request per 1,000 files, so commands avoid it where they can. A file or folder given by ID or path (`/docs/a.txt`) is looked up on its own, and only a bare file name (`a.txt`), `ls`, `upload-dir` and `rm` of a folder list the whole account. `ls --folder-only` lists just the folder, without its subfolders' totals; in the root it leaves out the photos and videos the phone app uploaded, which have no folder (`ls --no-folder` lists those). Those keep the file list in the cache above and, after the first time, only ask the server what changed since (two requests in all for a `ls`), and write the cache only when something changed; the whole account is listed again once a week, or whenever the cache can't be brought up to date. Set `O2CLOUD_CACHE=0` to always list everything and not touch the cache. Requests that only read (listings, the change log) are tried again for about 30 s on a server error, since O2 Cloud has short outages, up to 3 times when the connection drops before the answer (a Wi-Fi change), and once when it can't connect; a request that changes something isn't sent again, as it may have gone through. Set `O2CLOUD_TRACE=1` to see each request a command sends (method, path, status and time; never the session keys) and how many there were.

</details>

## 🤝 Built with o2cloud-cli

Community projects that use o2cloud-cli:

- **[o2cloud-app](https://github.com/dcarnicer/o2cloud-app)** by [dcarnicer](https://github.com/dcarnicer): an unofficial desktop client for O2 Cloud / Movistar Cloud, built with Tauri on top of this CLI. It has folder views with thumbnails and previews, downloads of whole folders, and music by album.

Building something on it? The `--json` and `--json-lines` output and the exit codes (see [For scripts and apps](#-for-scripts-and-apps)) are meant for apps. Open an issue or a pull request to have it listed here.

## 📄 License

[MIT](./LICENSE)
