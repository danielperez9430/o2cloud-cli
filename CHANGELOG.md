# Changelog

All notable changes to o2cloud-cli will be documented in this file.

## [2.9.1] — 2026-12-28

### Security
- `zbus` 5.19.1, which fixes RUSTSEC-2026-0724: on Linux, another program
  on the same D-Bus bus could cut o2cloud off from the keychain (the
  Secret Service). The headless builds don't use it, nor do macOS and
  Windows.

### Changed
- Updated dependencies: `tokio` 1.55.0, `thiserror` 2.0.24, `zip` 9.10.1
  and `libc` 0.2.192.

## [2.9.0] — 2026-12-27

### Added
- `upload-zip` sends a directory whose zip could pass 4 GiB in several
  zips (`name.001.zip`, `name.002.zip`…), each made, uploaded and deleted
  before the next: the disk needs room for one, not for all (#118). Each
  opens by itself. A run that fails goes on from the zip that failed.
  `--single` makes one zip, as before. In JSON, an item for each zip, and
  `not_done` and `zip.volumes` in the summary.
- `--dest` is another name for `--folder` in `upload`, `upload-dir` and
  `upload-zip`.

### Changed
- An upload that needs more folders than the account can have says that
  the limit is on the whole account, not on each upload, and `upload-dir`
  points to `upload-zip`, whose zips take no folders (#118).

## [2.8.0] — 2026-12-22

### Changed
- The Linux downloads are named for what they are for, not their target
  triple: `o2cloud-x86_64-linux-desktop.tar.gz` (with the login window;
  was `o2cloud-x86_64-unknown-linux-gnu.tar.gz`), and
  `o2cloud-x86_64-linux-headless.tar.gz` and
  `o2cloud-aarch64-linux-headless.tar.gz` (static, without the login
  window, for a NAS or a server; were `…-unknown-linux-musl.tar.gz`).
  "gnu" next to "musl" read as only the C library, and the desktop one
  doesn't start without WebKitGTK (#115). Scripts that download a Linux
  file by name need the new one. The macOS and Windows files keep their
  names.
- The README's installation section lists every download, what it is
  for and what it needs, with the headless ones for a NAS up front.

## [2.7.1] — 2026-12-21

### Fixed
- A file of exactly 4 GiB (4,294,967,296 bytes, as `split -b 4G` makes
  them) went up in two parts, as files went up in parts from 4,000 MiB
  on (#113). Files now go up whole up to O2 Cloud's limit, 4 GiB, and
  in parts of 4,000 MiB only above it (checked live on O2 Cloud and
  Movistar Cloud: a file of exactly 4 GiB goes up whole, one byte more is
  refused). A file between 4,000 MiB and 4 GiB that an earlier version
  uploaded in parts stays so: found as up already, or resumed in parts,
  not uploaded again whole next to them.
- `upload` run again right after an upload could send a file (or the
  parts of one) again, as a new copy: the folder's listing can show a
  new upload later than the change log, and only the change log was
  waited for. What this CLI uploaded to the folder in the last minutes
  now counts as there (unless deleted since).

## [2.7.0] — 2026-12-10

### Added
- `cp -r` copies a folder with everything in it, on the server (nothing is
  downloaded): it creates the folders a level at a time, then copies each
  file into its folder's copy, `-j` at a time (4 by default, up to 8).
  Before anything it refuses a copy into the folder itself or a subfolder,
  of the root, under a name taken there (`--name` gives another), beyond
  the 20 levels or the 10,000 folders, and of a folder holding one that
  can't be created again (one O2 Cloud keeps with no name); it waits for
  files uploaded to it moments ago to be listed. If a folder or file
  fails, the copy so far goes to the trash; Ctrl-C says where the copy so
  far is left. O2 Cloud's own folder copy (`/sapi/media/folder?action=copy`)
  isn't used: checked live, after a few copies it answers "Folder copied
  successfully" having made the folders and none of the files.

### Changed
- `cp` of a folder without `-r` says to use `-r`, instead of that copying
  folders isn't supported.

### Fixed
- The README said unsharing a file wasn't supported; it has been since 2.2.0.

## [2.6.0] — 2026-12-10

### Added
- The mobile-app login (`--oauth-client-id` / `--oauth-client-secret`, the
  session that renews itself without SMS) now works for **Movistar Cloud**
  too, not only O2 Cloud. Each service's app has its own OAuth client,
  Telefónica endpoints and redirect URI; pick the service with `--service`
  before logging in. The CLI still ships no credentials — you supply your
  app's own. Both authorize endpoints require PKCE (checked live), so the
  flow is the same bar the endpoints. Verified end to end against a real O2
  account; against a real Movistar account the login page loads, but the
  token exchange and SAPI session are not confirmed yet.

### Fixed
- The login window on macOS aborted when it lost focus (Cmd+Tab away,
  clicking the terminal): wry's `build` replaces the window's content
  view, and the next time the window resigned key winit's delegate cast
  that view to its own and panicked inside AppKit ("tried to access
  uninitialized instance variable") — a panic that cannot unwind, so it
  aborted. The WebView is now a child view, which leaves winit's content
  view in place.

## [2.5.0] — 2026-12-09

### Added
- `file:<id>` and `folder:<id>`, each where that kind is taken: `rm`,
  `mv`, `rename`, `share` (either), `cp` and `download` (a file),
  `unshare` and wherever a folder is taken (`ls`, destinations,
  `upload --folder`…, also as a path's first part: `folder:12/a.txt`),
  as `trash` already took them. A
  folder and a file can have the same ID, and a plain number is taken for
  the folder first: the prefix names only that kind, and fails (not
  found) if there is none, without trying names.
- `unshare link:<id>`: only a link's ID (to a folder or to files), never
  the folder with that ID; a link that is gone is an error. A plain
  number still removes a link, or else the folder's links.

### Changed
- A bare `file:12`, `folder:12` or `link:12` is now that ID, no longer a
  file or folder of that name, which is reached by its path (`/file:12`).

## [2.4.2] — 2026-12-09

### Fixed
- A file whose name ends in `.tmp` (any case) is refused by the service
  (`MED-1000`, checked on O2 Cloud): `upload` says so before sending it,
  and `upload-dir` leaves it out with the files beyond the limits. One
  with `.tmp` inside its name, and a large one that goes up in parts,
  still go.

## [2.4.1] — 2026-12-09

### Fixed
- An upload refused for its name said the file might be damaged: a name
  ending in `.tmp` (`MED-1000`) and one starting with a dot (`COM-1011`)
  now say that the service doesn't take such names.
- `MED-1048` (Movistar Cloud limits an account's upload size for a while
  after a lot of uploading) says so; and an upload to Movistar Cloud that
  stalls before it was all sent says that it may be that limit, as
  Movistar stops reading rather than refusing.

## [2.4.0] — 2026-12-09

### Changed
- `rm -r` that fails partway says what went to the trash before it
  failed: the folder's item is `action: "failed"` with `trashed` (files
  and folders) and its `error`, and the run ends `partial_failure` (6).
  Before, it said nothing was deleted.
- `command` in `--json` names the subcommand of `labels` and `faces` too
  (`labels rename`, `faces off`), as SCHEMA.md said.

### Fixed
- Listings stopped at the first page shorter than 1000: a server giving
  smaller pages (another service's) showed part of a folder, cached it,
  and `upload-dir` uploaded the rest again. A short page of a round size
  is now followed by one more request; a file listed twice while paging
  counts once.
- `upload-dir` without `--delete` uploaded two local files the cloud
  stores under one name (`a😀.txt` and `a.txt`): each run took one for
  the other's copy, and `--update` replaced it. The one stored as it is
  goes up; the others are left out and said why.
- `download` resumed into whatever file was at the path if a stale
  marker of a cut download was next to it: a file put there later was
  overwritten or appended to. The marker now names its file.
- `trash empty`: a request that failed (a timeout, a gateway's error)
  while the server emptied it all the same was an error; what is left is
  checked first. What an empty leaves is listed once, not once per 100.
- An error with context added (replacing a file's old version, deleting
  what `--delete` found) lost its kind: a dropped connection became an
  API error (exit 1, not worth retrying) rather than a network one (7).
- A redirect sent the URL it came from as `Referer`, `validationkey`
  included; and could go to plain HTTP. Neither now.
- `upload-zip` kept no date or permissions: every file of a restored
  backup had the zip's date and lost `+x`. Each keeps its own (the
  exact time in UTC, too). A zip kept by an earlier version isn't reused.
- `upload-dir` and `upload-zip` read pipes and devices as files (a FIFO
  hung the run; a link to `/dev/zero` filled the disk): skipped now.
- `mkdir` took a folder ID given as a string for a failure, so a retry
  could make the folder twice; `labels` asked for more pages forever if
  the server always said there was more (now at most 500,000 labels).
- `--service movistar logout` with an O2 Cloud session logged that one
  out: it is left, as it isn't that service's.
- Lookups after a large upload were quadratic in the files waited for.

## [2.3.2] — 2026-12-09

### Fixed
- A panic on another thread (a blocking task, a ticker) left the process
  running forever after its JSON said exit code 101: it now exits 101.
  The panic's message is redacted as every other one.
- `status` said "not logged in" for any trouble reading the session (a
  locked keychain, a damaged file, another service's session): only no
  session is that now; the rest is an error. The login it suggests
  names `--service` when one was given.
- `upload`/`upload-dir` took someone's own `name.001`, `name.002`… (7-Zip
  volumes uploaded from the website) for the parts of a local `name`, and
  `--update` or `--on-conflict overwrite` could send them to the trash.
  Only the CLI's own parts count now, as `download` already told them
  apart.
- `rm`, `share`, `unshare`, `mv`, `rename` and `cp` took a folder whose
  name differs only in case when there was no exact one (`rm -r
  /Fotos/viaje` trashed `/Fotos/Viaje`), and the first of two (`Docs`,
  `DOCS`). Now they take names as they are and say which one differs;
  two that differ only in case are ambiguous everywhere (exit 2).
- An upload answered 503 once all of it was sent was sent again, which
  could store it twice: it is now looked for first, as after a 502 or
  504.
- `login --jsessionid --validationkey` saved cookies it couldn't check (a
  5xx, a firewall's 403 or an HTML page counted as valid), over a session
  that worked; it saves nothing then. With no `--service`, it logs in to
  the stored session's service.
- An argument that isn't valid UTF-8 (a Latin-1 file name on Linux)
  crashed the run before any output: it is an invalid command line now
  (exit 2, with its JSON).
- `faces off` answered no exits 130 (`cancelled`), as every confirmation.
- `rm -r` asked its question with stderr in a file, and waited for an
  answer no one saw: it needs `--yes` then, as without a terminal.

## [2.3.1] — 2026-12-09

### Fixed
- With Movistar Cloud, every message names it: the warnings about names
  it changes, its limits, uploads it is still checking, the trash and the
  rest said "O2 Cloud". Only the mobile-app login, O2 Cloud's alone,
  still does.

## [2.3.0] — 2026-12-09

### Added
- Movistar Cloud, experimental: `--service movistar` (or
  `O2CLOUD_SERVICE`, or `service = "movistar"` in config.toml, at the top
  or in a profile). It is the same platform as O2 Cloud on its own hosts
  (`micloud.movistar.es`), and logs in through Telefónica's own page for
  it. Tried with a real account, the login window included.
- A session remembers its service, and a run without `--service` uses
  it; one is never sent to the other service. Each service has its own
  cache. `status` and `login --json` say `service`, and `capabilities`
  lists `services`.
- `faces` says whether face recognition (people) is on; `faces on` and
  `faces off` turn it on or off, as the website's settings do. Turning it
  off deletes the people it found and their names, as the website warns:
  it asks first (`-y` without a terminal).

## [2.2.1] — 2026-12-07

### Security
- `serde_json` 1.0.157, for RUSTSEC-2026-0650: a JSON nested deep enough
  could overflow the stack while it was read, and the CLI reads O2's
  answers with it. (RUSTSEC-2026-0649, also fixed there, is in a part the
  CLI doesn't use.)
- `sha2` 0.11.3 and `zip` 9.9.0: hashes on big-endian ARM fixed; nothing
  else changes.

## [2.2.0] — 2026-12-07

### Added
- `shares` lists links to files too, as O2 Cloud's website does (`share
  <file>` makes them): how many files each has, its first one and its
  thumbnail. `unshare <link ID>` removes them, and `share <file>` now says
  its link's ID too.

### Changed
- `shares --json`: every item has `target_kind` (`folder` or `file`);
  those of links to files have `count`, `created`, `name`, `cover` and
  `thumbnail` instead of `uses`, `folderid` and `path`. The summary has
  `folders` and `files` besides `links`. `unshare` items have
  `target_kind` too.
- `shares` as text: the last column is `SHARED` (it was `FOLDER`), and with
  nothing shared it says "Nothing shared." (it was "No shared folders.").
- `unshare <file>` says a file's link is removed by its ID (see `shares`).
- An ID that is a link to files' and also a shared folder's or a link to a
  folder's is refused: nothing is removed.

## [2.1.0] — 2026-12-07

### Added
- `labels rename <label> <name>` names a person face recognition found
  (or renames an album) in O2 Cloud, as its website does; an empty name
  takes a person's away.
- `labels merge <people>… --into <person>` joins people it took for
  different ones. O2 has no way back: its "That's someone else" isn't
  offered by its website and the API refuses it (LAB-1021).
- `labels add`, `labels remove` and `labels cover`: put photos in a label
  or take them out (they stay in their folders), and pick its cover.
- `labels --json` gives a person's `face`: where it is in its cover, to
  show the face rather than the whole photo; and every label's `preview`,
  its cover at about 1440 px, to cut it out of.

## [2.0.1] — 2026-12-06

### Fixed
- `rm` (and `mv`, `rename`, `share`…) of a file uploaded moments ago
  said "Not found" when a public link had been made or removed in the
  account meanwhile: the change log listed the link, which the CLI didn't
  know, so it listed everything again, and the server's listing doesn't
  have a new upload for 10–60 s. Links are known now, and listing
  everything again keeps the files just uploaded, as sent, until the
  server returns them.
- Such a file is also found when its name is typed with the accents
  apart (as macOS may give it) or the other way round.
- `upload-dir --update` with `on_conflict = "overwrite"` in config.toml
  replaced a newer copy in the cloud with an older local one of another
  size. With `--update`, `--on-conflict` doesn't apply, as its help says.
- A command started while another renewed the session could fail with
  "the keychain no longer has it": it reads the session again now.

## [2.0.0] — 2026-12-06

### Breaking (for programs reading the JSON; see MIGRATING.md)
- JSON output, schema 2 (`docs/SCHEMA.md`): every command prints one
  object, `{"schema":2,"command","run","items","summary","error"}`, with
  the same names meaning the same everywhere: `ids` always a list (no
  `id`/`parts`), `path` always in the cloud, `local` absolute and `rel`
  inside the directory, `skipped` with a `reason` instead of `differs`,
  `older`, `empty`, `unchanged`, and a dry run in the real run's words.
  A run that fails halfway gives its items and then its error; a failed
  file's error is an object. Compact, not indented.
- Items are written as they come: `ls -a --json` on 300,000 files takes
  0.4 s and 124 MB (1.9: 0.7 s and 458 MB). A run that is cancelled or
  crashes still closes its output, with the error.
- `--format human|json|jsonl` on every command (`--json` and
  `--json-lines` are its aliases, and now global). Events: `start`,
  `item`, `progress`, `retry` (one shape: `reason`, `attempt`,
  `wait_ms`, `status`, `sapi_code`), `waiting`, `phase` (the zip's) and
  `end`, always the last line.
- Errors say the HTTP status and SAPI code O2 Cloud answered (`status`,
  `sapi_code`). A mistake in the command line is an `invalid` error in
  JSON when a JSON format was asked for.
- Ctrl-C and SIGTERM end the run with `cancelled`, exit 130, closing the
  JSON (within 2 s even when the program reading it stopped reading);
  so does answering no to a confirmation (`rm -r`, `trash rm`,
  `trash empty`, Quit at an upload conflict), which exited 0 or 2.
- `rename` to the name a file already has sends nothing and says
  `skipped` (as for a folder).
- Removed: `upload --skip-existing` (use `--on-conflict skip`),
  `download-dir --skip-existing`, the `fix-jpeg` alias (`fix`),
  `ls -s uploaded` (`-s added`) and `login --phone`.

### Added
- `o2cloud capabilities`: the version, JSON schema, formats and commands
  of the binary, for apps.
- `find` filters: `-n` pattern, `--type` (folder, photo, video, music,
  document), `--min-size`/`--max-size`, `--after`/`--before` (date taken)
  and `--added-after`/`--added-before` (`2024`, `2024-06` or
  `2024-06-15`), `--in <folder>`, and `-s`, `-r`, `-l`, `--limit` as in
  `ls`. The text is now optional; results are sorted (folders by path).
- The session's secrets are kept in the system's keychain (macOS
  Keychain, Windows Credential Manager, the Secret Service on Linux),
  with `auth.json` holding the rest; where there is none (a NAS, a
  server, `O2CLOUD_KEYCHAIN=0`, a `--no-default-features` build), all in
  `auth.json` as before. A 1.x session moves there by itself. `status`
  says where it is (`stored` in `--json`).
- `config.toml`: defaults for `jobs`, `bwlimit` and `on_conflict`, for
  every run or a profile's. `--profile <name>` (or `O2CLOUD_PROFILE`)
  uses another account, with its own session and cache.
- `download -o <folder>`: a folder that exists gets the file inside,
  under its name (it refused, as if it were a file there).
- `download-dir --update`: a local file of another size, or older than
  the cloud's, is replaced by the cloud's copy (one newer here is kept,
  `reason: "older"`; one with no date to tell, `"differs"`); the
  replaced copy is kept in `.o2cloud-trash/<date>/`. With `--delete` as well, the local folder mirrors
  the cloud's: what it has and the cloud doesn't is moved into
  `.o2cloud-trash/<date>/` inside it (never deleted), with the same
  safeguards as `upload-dir --delete`: two plans that must agree,
  `--delete-max`, the half rule, and nothing if a download failed.
- `o2cloud du [folder]`: what each folder holds (size, files, folders),
  biggest first, `-d` levels deep, and how many folders the account has
  of the 10,000 O2 Cloud allows, counting those in the trash.
- Builds without the login window (`--no-default-features`), which need
  no WebView or GTK: static Linux binaries for x86_64 and aarch64
  (`-musl`) in each release, for a NAS or a server. They log in with a
  browser's cookies, or with a session copied from a computer.
  `capabilities` lists `login_app` and `login_web` only when the window
  is there.
- Each release has `SHA256SUMS` and build provenance attestations
  (`gh attestation verify`).
- `o2cloud completions <shell>`: completion scripts for bash, zsh, fish,
  PowerShell and elvish.

### Changed
- `-j` is 4 by default (it was 2) for `upload-dir` and `download-dir`,
  and plain `upload` has it too: several files go up at once, with one
  progress bar. They go one at a time when two would have the same name
  in the cloud, and at a terminal when the folder already has one of
  their names (to ask about it). Its JSON items come as each file ends.
- `upload-dir` creates the folders of each level 4 at a time, and reads
  the local disk once (it walked it twice, which is slow on a network
  share).
- `upload-dir --delete` plans first on the listing of the cloud folder
  it mirrors and its subfolders, not the whole account's, when that
  takes fewer requests: on a large account, a few requests instead of
  hundreds. What it deletes is still checked on the whole account's
  listing (a folder's own can take longer to show a change), and
  mirroring into the root lists everything, as the phone app's photos
  are only in that listing.
- Faster and lighter on large accounts: the file list cache is now two
  files, its state (`media-cache.json`) and the files (`media-list.json`,
  one compact row each, kept in listing order). Checks for pending
  uploads read only the state, a run that changed nothing writes
  nothing, and the list is read as it is shown, without converting or
  sorting it. On a mock account of 300,000 files, `ls` of one folder and
  `find` take a third of the time and half the memory, and
  `upload-dir --update` a third less of both. The old cache is ignored,
  and the account listed once again.
- A folder list O2 Cloud answers with an outage (`FOL-1000`), still
  there after the retries, is a server error (exit 7, worth trying
  again), no longer a malformed answer.
- The cache no longer lists the whole account again when the command
  after an upload comes more than 10 minutes later: it gives up on a
  file only if the server still doesn't return it.
- Requests that only read are also tried again when the connection
  drops before the answer (up to 3 times) or can't be made (once); a
  timeout isn't, nor a request that changes something. `quota` counts
  as one that only reads, here and on a server error.

### Fixed
- `upload-dir --update` uploaded a file dated in the future (a camera
  with its clock set wrong) again on every run: O2 Cloud doesn't keep
  such a date and puts the upload's, so the local copy always looked
  newer. Of the same size, it is now left alone.

### Internal
- `src/ops.rs` (10,000 lines) is split into a module per group of
  commands (`src/ops/list.rs`, `upload.rs`, `upload_dir.rs`, …); the
  code moved as it was.
- API errors carry the HTTP status and SAPI code (e.g. `MED-1017`) the
  server answered, taken from the response, including a 4xx's error
  body: whether an error is the server's (`server_error`, exit 7) or a
  file is still being validated is told by them, no longer by searching
  the message's text. Messages are as before. Two consequences: a
  folder deleted while O2 Cloud still validates it is waited for when
  the server says so with an error status too, and a SAPI code means
  the same with any status (`MED-1022`, already in the trash;
  `MED-1025`, too many at once).
- Integration tests (`tests/`) run the binary against a mock O2 Cloud:
  listings, quota, folders, uploads (a 504 that was stored all the
  same), retries, the folder limit, and every kind of login (app
  renewal, session cookies; no login window in a test). In debug builds
  only, `O2CLOUD_TEST_SERVER` (loopback only) and `O2CLOUD_TEST_DIR`
  point the binary at the mock and a temporary session; together or not
  at all, and a request anywhere else stops the run. Release builds
  ignore them.

## [1.9.1] — 2026-12-06

### Fixed
- Windows: the CLI asks for an 8 MB main stack, as Linux and macOS give,
  instead of Windows' 1 MB, which its async code could overflow (a debug
  build did so on most commands; release builds had less room to spare).
- Windows: a run waiting for another to finish renewing the session
  gave up as that one let go, as Windows refuses for a moment to create
  a file still being deleted ("access denied"); it now waits as meant.

## [1.9.0] — 2026-12-06

### Added
- `ls -s added` (or `-s uploaded`) sorts files by when they were added to
  the account, as the web gallery's "added date" view does (#87):
  `o2cloud ls -a -l -s added -r --limit 20` lists the last 20 files
  added. A rename or move doesn't change it (checked live); a copy is
  added when it's made. With it, `-l` shows that date (`ADDED (UTC)`).
  `ls --json` and `find --json` give it as `added` next to `date`
  (`null` if O2 Cloud didn't say).

### Changed
- `upload-dir --update` (and `--delete`) lists what it changed as it
  goes: `+ path` for a file uploaded (`(N parts)`, or how many it
  resumed), `↻ path` for one updated, as it already listed what
  `--delete` moved to the trash (#86). Files already there aren't
  listed; `-v` adds them. Without `--update` the lines come with `-v`, so
  a first upload of many files stays quiet. `--dry-run` lists the same
  without `-v`, and with it the files it would leave alone (`=`). The `-v` lines and the warnings for a file (failed, empty,
  session expired) name it by its path inside the folder, not just its
  name. A file replaced by `--on-conflict overwrite` (without `--update`)
  is listed too.
- `ls -s`'s help says it sorts oldest (smallest, A) first, and `-r`
  reverses it.
- The local copy of the file list is listed again once, to learn when
  each file was added.

## [1.8.2] — 2026-12-03

### Fixed
- Local names are matched with the cloud's however their accents are
  encoded (#84). macOS gives some disks' names decomposed (`e` + U+0301),
  Windows, phones and the website send them composed (`é`), and O2 Cloud
  keeps each as it came, so `upload-dir --update` took a decomposed local
  tree for a new one and would have uploaded it all again next to the
  cloud's. Now folders and files are found under either form (case still
  counts), and what is already there is skipped, replaced and resumed
  under its cloud name; new ones are named composed. Where the cloud has
  both forms, the very one is taken, else the composed one, else the
  oldest. Two local names that differ only so (Linux, Windows) are each
  matched and uploaded as they are, and stop `--delete`, as names O2
  Cloud stores as one do.
- Cloud paths given to `download`, `rm`, `mv`, `rename`, `share`, `ls`
  and `-f` find a file or folder whatever the encoding of their accents
  (a path pasted from macOS); `mkdir -p` reuses a folder so, and names
  new ones composed. Two files in one `upload` that differ only so are
  one name to the cloud, as they are.
- `upload-dir --delete` compares names the same way. Before, a composed
  cloud folder against a decomposed local one was kept on macOS only
  because the disk finds either form, and what was inside it wasn't
  mirrored; on Linux and Windows it would have gone to the trash.
- Renaming a file to a name with accents or `ñ` garbled it (`maÃ±ana`
  for `mañana`), in `rename` and in the replacements of `upload --update`
  and `upload-dir --update`: O2 Cloud read that request as Latin-1. It is
  now sent as plain ASCII. Folders were not affected.

## [1.8.1] — 2026-12-02

### Fixed
- An upload O2 Cloud didn't answer is no longer taken as failed straight
  away (#79: O2 Cloud answered `504` at the end of 4 GB parts and listed
  them minutes later; the run stopped, and running it again too soon sent
  the part twice). When the whole file or part was sent and the answer
  was a `502`/`504`, a dead connection, or one that couldn't be read,
  the upload waits for it to show up in its folder (2 min plus 4 per GB,
  up to 20; `O2CLOUD_LANDED_WAIT`): with its name, size and date,
  uploaded since it was sent, and never an old copy being replaced (or
  the server's `name (1)`, where it renames). Found, the run carries on;
  not found, it fails as before, saying to wait before running again.
  After two waits in vain, the rest of the run doesn't wait. The time
  bound is the server's, not the local clock's.

## [1.8.0] — 2026-12-02

### Changed
- `upload-zip` keeps its zip when the upload fails, and the next run of
  the same directory, unchanged, uploads that zip again, skipping the
  parts already up (#79: O2 Cloud answered `504` at the end of 4 GB
  parts; the zip was deleted on failure, so the next run zipped again,
  with another date, and the part already up was "another version",
  exit 5). The zip is built in a folder of its own (`O2CLOUD_ZIP_DIR`, or
  the user's cache folder), next to what it was made of (the files'
  names, sizes and dates), and goes once uploaded. A changed directory
  is zipped again, saying so. `--discard` deletes a kept zip; one kept
  over 30 days goes on the next run. Two runs of one directory at once
  are refused. A zip being written is never taken for a kept one.
- Files already compressed (photos, videos, music, archives, Office
  documents) are stored in the zip as they are, not deflated again:
  much faster, about the same size.
- A bar shows the zipping's progress; the session is checked (and
  renewed, if it can be) after zipping, before the upload.

### Fixed
- A file just under 4 GiB that doesn't compress could make `upload-zip`
  fail ("large_file(true) option has not been set"): such files are now
  written as ZIP64.

## [1.7.1] — 2026-12-01

### Added
- `upload-dir` counts the folders an upload needs before it starts: an
  account can have 10,000 folders (measured; the root aside), counting
  those in the trash, and one that needs more would stop at the
  10,000th (`FOL-1035`) with part of it done. It now doesn't start,
  saying how many it needs and how many there are; `--dry-run` warns
  (discussion #76: a backup with 34,803 folders passed a dry run). The
  `--json-lines` dry-run summary has `new_folders`. The `FOL-1035` hint
  gives the exact limit.

### Fixed
- `trash empty` could leave some of what was in the trash (seen with an
  89 GB trash: 66 big parts stayed) and still exit 0, saying only how many
  were left (#79). What O2 Cloud's empty leaves of what was there before
  is now deleted for good one by one, as `trash rm` does (checked first
  not to be in use), and anything still there is listed, with exit 6
  (`--json`: `purged` and `not_deleted`). What was moved to the trash
  meanwhile is left, as before.

## [1.7.0] — 2026-12-01

### Added
- `trash`: what is in O2 Cloud's trash, which until now only its website
  showed (#79). `o2cloud trash` lists the folders and files there, with
  when each was moved there and when O2 Cloud deletes it for good (60
  days later); `trash restore <id>…` brings them back where they were (a
  folder with everything in it; one whose place has a folder of its name
  again comes back as `name (1)`, said in a warning); `trash rm <id>…`
  deletes them for good and `trash empty` all of it, both asking first
  (`-y` for scripts) as they can't be undone. Folders in the trash still
  count toward the account's folder limit, so these free it. As O2 Cloud
  would delete for good anything given to it, in the trash or not,
  `trash rm` takes only what the trash lists right then (listed again
  after the question) and isn't in use; an ID that isn't there makes it
  do nothing. IDs only, as names there have no path: `folder:<id>` or
  `file:<id>` when a folder and a file share one. With `--json` for apps.
- `quota --json` has `limits`, as O2 Cloud gives them: how long the trash
  keeps things, the most items a folder move or delete takes, and the
  largest upload; `quota` says how long the trash keeps things.
- `FOL-1035` (the account's folder limit, about 10,000) and `FOL-1036`
  (too many items for one folder move or delete) say what they mean and
  what to do.

## [1.6.4] — 2026-11-30

### Changed
- The warnings about names O2 Cloud changes (the quotes around them, a
  final dot), about the copies `--delete` keeps for them, and about files
  there more than once under their name now list each file, as the one
  about emoji does, followed by a line on what to do. They said only how
  many, listing them with `-v`, where they were lost among a line for
  every file (#70).

## [1.6.3] — 2026-11-30

### Added
- `upload-dir --update --delete` moves to the trash the extra copies of a
  file the folder has more than once under its very name (two uploads at
  the same time can leave them, and `download` then refused the file as
  ambiguous), keeping the oldest (#70). Only when every copy is like the
  local file: the same size, the same date as the local one, and the
  same creation date, checked again on a fresh listing of the folder
  (one per folder for the run); otherwise they're all left. Without
  `--delete` they're only said (one line; `-v` lists them, with their
  IDs); `--dry-run` lists them as `duplicates`, a real run as
  `duplicates_trashed` (and `duplicates` for those left).

### Changed
- What a run moves to the trash itself (those copies, a replaced
  version) is never taken for a change made meanwhile by someone else,
  which would keep `--delete` from deleting folders.

## [1.6.2] — 2026-11-30

### Fixed
- Files and folders whose names O2 Cloud changes in more than emoji were
  sent again by every `upload-dir`, with a `name (1)` copy each time (a
  whole new folder, for a folder), and `--delete` then trashed one of the
  copies (#70). O2 Cloud takes off the quotes wrapping a name (`"a.jpg"`
  and `'a.jpg'` are kept as `a.jpg`, a folder `"fotos"` as `fotos`) and
  one final dot of a file name (`a.` is kept as `a`), checked live.
  - `upload-dir` and `upload` now say which names those are and what O2
    Cloud keeps them as, with the command to fix them.
  - `--delete` keeps O2 Cloud's copy of such a file or folder (not its
    `(1)` copies), and refuses to mirror a directory whose own name has
    quotes around it. `"a.jpg"` next to `a.jpg` (or `'a.jpg'`) stops the
    deletions, as for emoji.
  - `fix` lists them too, and `fix --apply` renames them to the name O2
    Cloud keeps (and to the right extension, if it was wrong), keeping
    their dates; it refuses a name that is taken, that two would get, or
    that would be hidden or empty, and only reports the paths given to it
    and files big enough to go up in parts (whose parts keep their
    names). After that, `upload-dir --update --delete` finds them and
    trashes the `(1)` copies.
  - A name O2 Cloud would leave empty (`""`) is refused before uploading.
- Names are still compared as before, so nothing that matched stops
  matching.

### Changed
- Dependencies updated (clap, wry, sha2, zip).

## [1.6.1] — 2026-11-29

Fixes from a second review of 1.6.0.

### Fixed
- `download name` (a bare name, not a path) still said "ambiguous" when
  part 1 of a file in parts was in the folder twice; it now takes the
  oldest copy, as with a path (#69).
- When a part is in the folder twice and its copies aren't all of this
  file, `upload` and `upload-dir` said the file had "another size",
  whose `--on-conflict overwrite` would replace every part. They now say
  which part is there twice and the copies' IDs, to move the wrong one
  to the trash (#69).
- `upload-dir --dry-run` listed the extra copies of a part it would trash
  (`duplicates`) only for a file it would resume, not for one already
  complete, whose real run trashes them too.
- If the extra copies of a part are listed but with another date than the
  copy kept, the warning said O2 Cloud didn't list them yet, and repeated
  it on every run. It now says they may not be the same part, and to
  check them.
- `--delete-max` no longer lifts the check that the folder a drive or a
  network share is mirrored into holds its copy: a script that always
  passes it could otherwise empty a wrong folder up to its limit (#71).
- `upload-dir --delete` kept a folder O2 Cloud has with no name, but by
  chance, and warned about it with an empty path on every run. It's now
  kept on purpose and named by its ID, with how to remove it.
- `--bwlimit`: two transfers reading the clock in one order and taking
  their turn in the other could count a few microseconds twice.

## [1.6.0] — 2026-11-29

### Added
- `--bwlimit <rate>` caps how fast a run uploads or downloads, as
  rsync's does: KiB a second, or with K, M or G (`500K`, `10M`, `1.5M`;
  `KB`, `MB`, `GB` are 1000-based). With `-j`, the transfers share it.
  At least `16K` (slower could pass for a dead connection); `0` is no
  limit (#68).
- The README says why many small photos upload slowly (O2 Cloud
  processes each before it answers) and how much `-j` helps, measured
  (#68).

### Fixed
- One folder O2 Cloud keeps with no name (one created with a name of
  only emoji, which it drops) made every command fail on that account
  ("missing field `name`"). Such a folder is now listed with an empty
  name, and `upload-dir` and `mkdir` refuse to make one.
- `upload-dir --update --delete` refused a drive or a network share
  (`\\NAS\share`, `D:\`), which has no name of its own ("needs a named
  directory"). It now mirrors it into the `--folder` given, where its
  contents already go, never into the account's root, with the half
  limit applying however few files there are, and stopping if nothing
  in that folder has a name the share has (#71).
- A file in parts with a part in the folder twice (a run cut between
  sending a part and O2 Cloud listing it sent it again) could no longer
  be resumed, and `--update` replaced all its parts; `download` refused
  it as ambiguous. Copies of a part with the same size and date are now
  taken as one: the upload resumes with the oldest, the extra copies go
  to the trash once a fresh listing shows them (`duplicates_trashed`),
  and `download` takes the oldest. Copies that differ get a message
  naming the part and their IDs (#69).
- `upload` of a file whose parts are all in the cloud, with another date
  locally and without `--update`, failed as if its parts didn't match;
  it is now already uploaded, as a whole file of the same size is.
- The warning that O2 Cloud drops emoji from a name was shown again for
  files already in the cloud, which read as if they were uploaded again.
  It's now shown only when a file is sent (#70).

## [1.5.1] — 2026-11-28

Fixes from a full review of the code, and the Linux login window.

### Fixed
- On Linux, `login` crashed as it opened the login window ("GDK has not
  been initialized"), and on Wayland it couldn't open at all (#66). The
  window is now a GTK one, which works on X11 and Wayland.
- On every system, if the login window can't open (no graphical session,
  a missing or broken WebView, or the window library failing), `login`
  now says so and how to log in from the terminal with a browser's
  cookies, instead of crashing.
- Resuming a file uploaded in parts took the parts already in the cloud
  by their size alone. Every part but the last always has the same size,
  so if the file changed between runs (a virtual disk, a database, or an
  `upload-zip`, whose zip is made again each time), part 1 of the old
  version was joined with parts 2… of the new one: a corrupt file,
  reported as uploaded. Parts are now resumed only if they have the
  file's date; otherwise the parts are another version (`--update`
  replaces them, and without it they're left alone, as for any file).
- Uploads and downloads had no time limit once connected: a connection
  that went dead without being closed (a laptop asleep, a Wi-Fi change)
  left the command waiting for ever. A transfer that moves no data for
  2 minutes is now given up with a network error (exit 7, `network`,
  retryable), and running the command again carries on.
- `fix --apply` renamed some real audio and video files wrongly:
  - An M4A with a generic MP4 brand (Android recorders, downloads) was
    renamed `.mp4`.
  - A FLAC or WAV with an ID3 tag in front was renamed `.mp3`.
  - A 3GP-branded `.mp4` was renamed `.3gp`, which O2 Cloud keeps as a
    plain file.
  - An HEVC `.mp4` was renamed `.heic`.
  - Any file starting with `BM` was renamed `.bmp`.
- On Windows, `download` saved cloud names as they were. A name with `:`
  was written into a hidden stream of another file, `D:x` onto another
  drive, and `CON.txt` into a device. Names are now made safe as
  `download-dir` makes them.
- `download-dir` into a folder uploaded from there put a subfolder that
  was new in the cloud, under a folder with emoji in its name, into a
  second folder under the cloud's name (`Viaje /2025` next to
  `Viaje 🌍`). It then downloaded that folder's files again on every run.
- `download-dir` gave two cloud files whose names differ only in how their
  accents are encoded (`canción` typed on Windows and on a Mac) the same
  local name, which macOS takes for one file: one of them was never
  saved. They now get different names, as names that differ only in case
  already did.
- The session file (`auth.json`) is now written all at once. A crash, a
  full disk or another run reading it at the wrong moment could leave it
  empty, losing the session and its renewal token, and needed a new SMS
  login.
- Several runs started together once the session expired (an app asking
  for several things at once) each renewed it. Now one renews it and the
  others use the session it got.
- A network or server failure while renewing the session was reported as
  an expired session (exit 4, log in again). It is now reported as the
  failure it is (exit 7), and the stored session can still be renewed on
  the next run.
- The message of a failed renewal is now redacted like every other
  message.

### Changed
- The README is reorganised, with the details in sections that open on
  click, and the Spanish one is up to date again. It lists the Linux
  packages for Debian/Ubuntu, Arch and Fedora, and projects built on the
  CLI, starting with [o2cloud-app](https://github.com/dcarnicer/o2cloud-app).

## [1.5.0] — 2026-11-28

### Added
- `thumbnails <id>... --json`: the thumbnail (about 320 px) and preview
  (about 1440 px) of the files with these IDs, as `ls --json` gives them,
  for apps that show a folder a page at a time (#64). Photos, videos and
  PDFs have them; other files come with `null`. One request per 1,000
  IDs; IDs that don't exist are left out, and so is a file O2 Cloud is
  still processing (a document for some 5–10 s after its upload), without
  waiting for it.
- `media music --json` has each song's tags, as O2 Cloud reads them from
  the file: `title`, `artist`, `album`, `track` and `genre` (#64).

## [1.4.3] — 2026-11-28

### Fixed
- `download-dir` took files whose names hold characters U+0080–U+009F
  for missing, and would download them again next to the originals.
  Such names come from accents decoded twice (`CORRECCIÓN` saved as
  `CORRECCIÃ` + an invisible U+0093 + `N`, as WhatsApp sometimes does).
  It made them safe by changing those characters to `_`, though every
  system allows them; now only U+0000–U+001F and U+007F are changed (#24).
- On macOS and Linux, `download-dir` took a `\` in a name for a folder
  separator (`back\slash.txt` came down as `slash.txt`), and didn't find
  a file whose name has a tab, which it downloads as `_`, under its own
  name. `\` is now an ordinary character there (on Windows, where names
  can't hold it, it becomes `_`), and a name that comes down changed is
  looked for under the one it came from, as names with emoji already
  were. Checked with 45 files and folders with accents (also decomposed),
  CJK, Arabic, symbols, emoji, flags, invisible characters, characters
  Windows forbids and more: uploading, mirroring and downloading over
  them find nothing to do.

## [1.4.2] — 2026-11-27

### Fixed
- `download-dir` into a folder uploaded from there took files and folders
  with emoji in their names for missing: O2 Cloud stores `foto 😀.jpg` as
  `foto .jpg`, so it would download a second copy under that name. It
  now finds them under their own name, and puts what's new in a folder
  such as `Viaje 🌍` there too, rather than in a new `Viaje ` next to it.
- `download-dir --dry-run -v` lists the files it would download.

## [1.4.1] — 2026-11-27

### Changed
- `fix-jpeg` is now `fix` (`fix-jpeg` still works), and besides photos it
  checks videos (MP4, MOV, 3GP, AVI, MKV, WebM), audio (MP3, M4A, WAV,
  FLAC, Ogg/Opus) and PDFs: a QuickTime video named `.mp4`, an M4A named
  `.mp3`, a voice note named `.m4a` that is Ogg… The computer opens such
  files with the wrong program or not at all; `--apply` gives them the
  right extension. Where O2 Cloud keeps the right extension as a plain
  file without a preview or player (`.avif`, `.bmp`, `.tif`, `.3gp`,
  `.flac`, `.ogg`), it says so. Documents other than PDF aren't checked:
  a `.docx` and a `.zip` start the same.
- "a AVIF image" now reads "an AVIF image".

### Fixed
- A symlink pointing at nothing (a Python venv whose interpreter was
  removed, say) aborted `upload-zip`, and failed in `upload-dir` (which
  holds back `--delete`) and `fix`. Such links are now skipped with a
  warning, as links to folders already were (#61).
- `rm`, `mv`, `download` & co. given a path (`/folder/file`) said "Not
  found" for a file uploaded moments before, though `ls` already listed
  it: the folder's own listing takes 10–60 s to include it, and the
  parts of a split file one by one. They now find what this CLI uploaded
  there in the last few minutes, even without the local file list
  (first use, a week-old list, `O2CLOUD_CACHE=0`), and not once it's
  deleted.

### Documented
- What O2 Cloud shows as photos, videos and music, by extension (checked
  live): `.avif`, `.bmp`, `.tif`, `.3gp`, `.flac`, `.ogg` and `.opus` are
  kept as plain files; a video or song with the wrong extension is still
  shown and played as what it is.

## [1.4.0] — 2026-11-27

### Added
- `fix-jpeg` also finds images whose extension doesn't match what they
  are, by their first bytes (JPEG, PNG, GIF, WebP, HEIC, AVIF, BMP,
  TIFF): Instagram's WebP photos named `.jpg`, an iPhone's HEIC photo
  renamed `.jpg`, a PNG named `.jpg`. Windows can't open them, and O2
  Cloud rejects a HEIC named `.jpg` (`MED-1050`; WebP and PNG named
  `.jpg` go up but download with the wrong name). `--apply` renames them
  to the right extension (a name already taken is left alone and said).
  Checked live: once renamed, all of them upload and get thumbnails.
- An upload rejected with `MED-1050` or `MED-1000` because of this says
  what the file really is and how to rename it.

### Changed
- `upload-dir --delete` no longer warns about local folders with no
  files whose cloud folders hold no files either (nothing to keep).

## [1.3.1] — 2026-11-27

### Fixed (`upload-dir --update --delete`, from a second independent review)
- A folder renamed or moved locally to a name or depth beyond O2 Cloud's
  limits wasn't uploaded, yet its old cloud copy was deleted. Nothing is
  deleted now if anything was left out for those limits.
- Inside a local folder named with emoji, the check for something still
  on the local disk looked at the wrong path; it uses the real one now.
- A local folder with only empty subfolders had its cloud files deleted;
  a folder with no file anywhere in it now keeps its cloud contents.
- A cloud folder to delete holding hidden or system files or a
  replacement's copy went whole; it is kept now, and said.
- A file moved or renamed on the web during the run could be deleted
  on the old plan, or go with a folder it was moved into: what the change
  log shows changed (besides this run's uploads) isn't deleted, and if
  anything changed no folder is.
- Deletions held back (changes meanwhile, limits, failed uploads, local
  names O2 Cloud stores as one) end the run as partial (exit 6), with the
  reasons in the summary's `delete_withheld`; they ended with exit 0.
  Names O2 Cloud stores as one no longer stop the uploads, only the
  deletions.
- Deleting in batches reports each batch as it goes, so a failure or an
  expired session partway no longer reports done deletions as failed.

## [1.3.0] — 2026-11-26

### Added
- `upload-dir --update --delete`: mirror a directory. Once the uploads
  are done, what the cloud folder has and the directory no longer has
  (files and whole folders: copies named `name (1)`, folders moved or
  deleted locally, files uploaded from the web) goes to O2 Cloud's trash.
  Only inside the uploaded folder. Never deleted: hidden and system
  names, the parts of a file uploaded in parts, a replacement's temporary
  copy, anything whose local path still exists, names that only differ
  from a local one in case, spaces or emoji, and what an empty local
  folder holds. Safeguards: planned on the server's own listing before
  anything is uploaded and again just before deleting (only what both
  agree on goes); nothing deleted if an upload failed or was a conflict;
  folders deleted like `rm -r` and only if the change log shows nothing
  unlisted added moments ago; over 1,000 files and folders, or without
  `--delete-max` over half the folder's files, stops the run with nothing
  changed; local names O2 Cloud would store as one, an empty directory or
  one named with emoji are refused; not with `--ext`. `--dry-run -v` lists
  what it would delete; `--json` / `--json-lines` have `deleted` entries
  and counts. Reviewed by an independent pass and tested live (23 checks:
  nested folders, emoji and NFD names, parts, same-run changes, failed
  uploads, empty folders, `--folder`, limits, dry run against real run, a
  file uploaded elsewhere during the run).

## [1.2.2] — 2026-11-26

### Fixed
- `--on-conflict overwrite` (and `upload-dir --update`) could fail when
  the cloud copy was uploaded moments before and O2 Cloud was still
  checking it (`MED-1017`), and leave the new version as `name (1)`
  (#55). Since 1.2.0 an upload no longer waits for O2 Cloud to list the
  previous one, so the replacement reached it sooner; renaming and
  deleting it gave up after about 12 s, and O2 Cloud can take longer.
  Each step of a replacement, and taking it back if something fails, now
  waits up to 2 minutes for O2 Cloud, saying so (and with a `waiting`
  event in `--json-lines`).

## [1.2.1] — 2026-11-26

### Fixed
- Files and folders with emoji in their names (😀, 📷, flags…) were
  uploaded again on every `upload-dir --update` / `--skip-existing`, and
  O2 Cloud kept each copy as `name (1)`, `name (2)`… O2 Cloud drops every
  character outside Unicode's Basic Multilingual Plane from names (`foto
  😀.jpg` becomes `foto .jpg`; checked live), so the local name never
  matched the cloud's. Names are now compared as O2 Cloud stores them,
  the upload says how a name will be kept, and a name left with nothing
  before its extension (`😀.jpg`) is reported instead of failing.
- Right after an upload, `ls` showed such a file under the name sent
  rather than the one O2 Cloud keeps.

## [1.2.0] — 2026-11-26

### Added
- `o2cloud media photos|videos|music|documents`: the account's files of
  one kind, wherever they are, as O2 Cloud's website groups them
  (Música, Documentos…). `--json` gives each file's `path`, `type`,
  `thumbnail` and `preview`, `location`, a song's `duration`, and a
  signed `url` that opens or streams it (with ranges) without the session.
- `labels --json`: each label's `thumbnail` (its cover's) and, for
  places, a `location` (`{"lat", "lon"}`, where its cover was taken, from
  the photo's GPS data). `labels <label> --json` gives each file its
  `type`, `location`, `thumbnail` (about 320 px) and `preview` (about
  1440 px). Thumbnail URLs are signed: they open without the session, for
  a while, so treat them as private.

### Changed
- A file shows up in `ls` (and `media`) as soon as it's uploaded, instead
  of 10–60 s later when O2 Cloud lists it: the CLI keeps what it sent
  until the server returns it. Uploading again right after no longer
  waits for O2 Cloud to list the previous upload, and still sees it (a
  conflict, or skipped), never uploading a twin.
- Listing doesn't wait (up to 12 s) for a file O2 Cloud is still
  validating: it stays listed as uploaded.
- `labels --json`: a label's `thumbnail` and `location` come from its
  cover, or its first photo if the cover is gone, for any kind of label.

### Fixed
- `labels <label> --json` gave every file a `null` path: O2 Cloud sends no
  folder for files asked for by ID, so it now comes from the listing.
  Files with no folder (the phone app's photos) get `/name`; `null` now
  means a file not in the listing yet.
- Error messages from a response that couldn't be read no longer carry
  O2 Cloud's signed download links.

## [1.1.0] — 2026-11-26

### Added
- `o2cloud labels`: the moments ("A day like today, 1 year ago"…),
  places and people O2 Cloud groups photos into by itself, and albums,
  with how many photos each has and its date (`--kind
  moments|places|people|albums`, `--json`). People appear only once face
  recognition is turned on in O2 Cloud's website. `labels <id or name>`
  lists a label's photos and videos.
- `download-dir --label <id or name>`: downloads a label's photos and
  videos into a folder of its name, with everything `download-dir` does
  (resume, skip what's there, safe names, `--dry-run`, `--json`,
  `--json-lines`).

## [1.0.1] — 2026-11-26

### Changed
- Replacing a file (`--on-conflict overwrite`, `upload-dir --update`) takes
  about a second instead of 7–10: the old copy is renamed out of the way
  first (to `name.o2-replacing-<id>.ext`), the new one goes up under the
  real name, and then the old one goes to the trash. Before, the new one
  went up as `name (1)` and had to wait for O2 to validate it before it
  could be renamed. If anything fails, the old copy gets its name back.
  Where the temporary name would be over O2 Cloud's limit, it works as
  before.

## [1.0.0] — 2026-11-26

The first stable version: safer defaults (uploading twice never makes
copies; conflicts are asked about or reported), exit codes and JSON
errors that scripts and apps can rely on, live progress for apps
(`--json-lines`), a progress bar, and logs plus `debug-report` for bug
reports, with session keys and personal names kept out of them. See
[MIGRATING.md](MIGRATING.md) for what to change in scripts and apps.

### Added
- `upload` takes several files, and the folder to put them in as the
  last argument (`upload a.jpg b.jpg /Photos/2024`); `--folder` of
  `upload`, `upload-dir` and `upload-zip` takes a path as well as an ID.
  With `--json`, one file still gives one object, several a list;
  entries have `local`, and a single file that fails gives the JSON
  error instead of an entry.
- `rm` takes several files or folders, and goes on past one it can't
  delete (exit code 6).
- `--json-lines` for `upload`, `upload-dir`, `upload-zip`, `download` and
  `download-dir`: events as they happen, one JSON object per line
  (`start`, `progress`, `file`, `retry`, `summary`, `error`), for apps
  that want real progress. Upload `file` events have the file's
  `sha256`, computed while it's read to be sent (when all of it was
  sent in this run).
- `--json` entries of `upload`, `upload-dir`, `download` and
  `download-dir` have `ids`, always a list (one ID, or the parts'), next
  to `id` / `parts`.
- `o2cloud debug-report`: a zip to attach to bug reports, with the
  version, system, settings (no keys), session kind and age, cache
  stats and the logs of the last 3 runs, with file and folder names
  replaced by stand-ins (`--include-names` keeps them, `--stdout` prints
  it). Nothing is sent anywhere.
- A log of each run of a command that changes or transfers something
  (JSON lines, last 10 runs, 5 MB each; a log written to in the last
  hour is never removed) in the cache folder, removed by `logout`;
  `O2CLOUD_LOG_FILE=0` turns it off. Failed files are logged with their
  error. Errors
  end with the run's ID (`[run 3fa9c1d2]`), also in the JSON error as
  `run`.
- `--debug` (and `O2CLOUD_LOG=debug|info|warn|error`): each request,
  retry, the session and cache, and the decision for each file of
  `upload-dir`, on stderr (as `[debug] …` lines) and in the run log.
- A crash leaves a report next to the logs and says where.
- Session keys, tokens, the phone number, OAuth client and signed links
  are removed from everything shown or logged, error messages included;
  so are the values of `--jsessionid`, `--validationkey` and the OAuth
  options in the logged command line.

### Changed (breaking)
- `download-dir` always skips files already there with the same size
  (and resumes cut downloads); `--skip-existing` is still accepted.
- `upload --json` entries always have `action` (`uploaded`, `skipped`,
  `updated`, `differs`, `conflict`), and `download --json` has
  `"action": "downloaded"`.
- Long transfers show a progress bar (files, bytes, speed, time left) on
  one line at a terminal, or a status line a minute in a log file,
  instead of a line per file. `-v` / `--verbose` brings back a line for
  each file (uploaded, skipped, each part…), and `-q` / `--quiet` shows
  only warnings and errors. Warnings (failures, conflicts, files left
  out) always show.
- Exit codes say what went wrong: 2 a request it won't carry out as
  given, 3 not found, 4 not logged in or session expired, 5 conflict
  (something with that name is already there), 6 some files of a run
  failed, 7 the network or O2 Cloud failed, 1 anything else. Before,
  every error exited with 1.
- With `--json`, an error is also printed to stdout as
  `{"error": {"code", "message", "retryable", "exit_code"}}`, with a
  stable `code` (unless the command's result was already printed).
- When the session has expired, the login window only opens by itself at
  a terminal; scripts and apps get exit code 4 ("Session expired") and
  log in with `o2cloud login`. `O2CLOUD_LOGIN_WINDOW=1` opens it anyway.
- Not having logged in is its own error ("Not logged in: run `o2cloud
  login`", code `not_logged_in`).
- `download-dir` that stops because the session expired says so (exit
  4), and one that stops because the disk is full says that.
- Uploading never makes a second copy by default. `upload`, `upload-dir`
  and `upload-zip` always skip what's already there with the same name
  and size, and a file there with another size is a conflict, settled by
  the new `--on-conflict ask|skip|overwrite|fail|duplicate`: `ask` at a
  terminal (both copies' size and date, then overwrite / skip / all /
  quit; `upload-dir` asks before uploading anything), `fail` otherwise
  (not uploaded, exit code 5, and `--json` entries with
  `"action": "conflict"` and the cloud copy's `id`/`parts`, `size` and
  `modified`). `duplicate` is the old behaviour (O2 Cloud names the new
  one `name (1)`). `--skip-existing` stays, as `--on-conflict skip`.
  `overwrite` also replaces a file of the same size that is newer
  locally.
- `upload --json` of a file replaced with `--on-conflict overwrite` has
  `"action": "updated"` and `replaced`.

## [0.15.4] — 2026-11-26

### Security
- A failed request (a timeout, a cut connection) printed its full URL in
  the error message, and with `O2CLOUD_TRACE=1` in the trace: for SAPI
  requests that includes the session's `validationkey`, and for
  downloads a signed link to the file. Those messages end up in logs
  people attach to bug reports. Errors no longer carry the URL. If you
  posted such a log, log out and in again (`o2cloud logout`, then
  `o2cloud login`) to end that session.

### Changed
- The message when a session expires in the middle of a command now
  starts with "Session expired", the words apps look for (the Tauri app
  didn't notice it and didn't ask to log in again).

## [0.15.3] — 2026-11-26

### Fixed
- `upload-dir --skip-existing` and `--update` on large accounts: finding
  each file's parts went through every file in the cloud, so a folder of
  hundreds of thousands of files took minutes before uploading anything.
  The parts are now indexed by name.
- `--skip-existing` never leaves two versions of a file: a file that
  crossed the part size (whole in the cloud, in parts now, or the other
  way round) is left alone as `differs` in `upload-dir` (before, both
  versions stayed), and `--update` replaces it.
- A local `name.001` next to `name` is that file, never a part of
  `name`: `--update` no longer moves it to the trash as an old version.
- `upload --skip-existing` and `upload-zip --skip-existing` stop with an
  error when the folder has the file with another size, instead of
  uploading it as `name (1)`.
- `upload-zip` of a folder with a file of 4 GiB or more failed after
  zipping it all ("Large file option has not been set").
- Running `upload-dir --skip-existing` again right after a run (as the
  "session expired" message suggests) uploaded again, as `name (1)`, the
  files of the last minute, which listings didn't include yet. What
  `upload`, `upload-zip` and `upload-dir` upload is now noted in the
  cache, and `upload-dir` waits (up to 2 minutes) for it to be listed
  before deciding.
- A file over the part size whose name is 252–255 bytes long is refused
  before uploading: its parts' names (`name.001`) would be over O2
  Cloud's limit.
- The last line of `upload-dir` says "⚠" when files failed, names the
  local folder as "from", and counts updated files.
- `download` wrote straight to the final name, so a cut download left a
  file that looked complete, which the next run refused to overwrite. It
  still writes in place (an app may follow the file's size as progress),
  with a hidden `.<name>.o2dl` marker while incomplete: the same command
  now resumes it (by the part it stopped in, for a file in parts), and
  the finished file gets its original date.
- `download-dir --dry-run` now looks at the disk: it says what it would
  download, resume, skip or leave alone, and `--json` entries have
  `action` (`download`, `resume`, `skipped`, `failed`).
- `download-dir` joined any `x.001`, `x.002`… set, including someone's
  own volumes uploaded as files. It now joins only the parts this CLI
  makes (recognised by their size).
- `rm`, `mv`, `rename`, `cp` and `share` didn't know files in parts:
  the file's own name gave "not found", and a part's name acted on that
  part alone, breaking the file. They now take the file by its name and
  act on all its parts (put back as they were if one fails), and refuse
  a single part by name (its ID still works). `cp --json` of a file in
  parts has `parts` and `source_parts`.
- Requests that only read (`action=get`: listings, the change log) are
  tried again on any server error, and the folder list on `FOL-1000`,
  for about 30 s: a short O2 Cloud outage (500s for about a minute and a
  half) made any command fail.

## [0.15.2] — 2026-11-26

### Fixed
From a review and more tests of 0.15.1's `upload-dir --skip-existing`:
- A file in parts whose parts in the cloud don't match (it changed size
  but still has the same number of parts) failed to upload, or was left
  alone only if older locally. It is now left alone and reported like
  any file of another size (`differs`), older or not; `--dry-run` no
  longer says it would upload it.
- A file is `differs` only when uploading it would take a name already
  in use: a small file with only `name.001`… in the cloud (or a file
  that crossed the part size) is uploaded as before 0.15.1.
- `--json`: a `differs` entry has `parts` only when the cloud copy is in
  parts; duplicates of the name give the first one's `id`.
- `--skip-existing --dry-run` (without `--update`) counts a file of the
  same size that is older locally as `unchanged`, which is what the real
  run does, instead of `older`.

## [0.15.1] — 2026-11-26

### Changed
- `upload-dir --skip-existing` (without `--update`) no longer uploads a
  file the cloud has under the same name with another size: the server
  would keep both, the new one as `name (1)`. It is left alone and
  reported (`≠ … has another size than in the cloud`), with a count at
  the end; `--update` replaces it. `--json` entries for it have
  `"action": "differs"`, `"skipped": true` and the cloud copy's `id` (or
  `parts`); `--dry-run` counts them as "of another size".

## [0.15.0] — 2026-11-26

### Added
- `upload-dir --update`: also uploads files that changed locally (another
  size, or a modification date more than 2 s newer than the cloud copy's
  `modificationdate`) and replaces the cloud's copy (#24). The server
  renames an upload whose name is taken (`a (1).txt`, `a.dat (1).001`),
  so the new version is uploaded first, and only once that worked the
  old one goes to the trash and the new one gets its name: a failed
  upload leaves the old version alone. Files older locally are left
  alone. Implies `--skip-existing`. Files in parts are compared by their
  parts. Nothing is deleted that wasn't replaced.
- `upload-dir --dry-run`: says what it would upload, update or resume,
  and what is unchanged or older locally, without creating, uploading or
  moving anything; with `--json`, one entry per file with `dry_run` and
  the `action` it would take.
- `upload-dir --json` entries have an `action` field.

### Fixed
From a review of the new commands:
- `download-dir` of files uploaded in parts would fail on Windows: the
  partial file was opened in a mode Windows can't truncate. Parts now
  resume from the one a cut stopped in (Range within it), each retried
  once with a fresh URL, instead of starting over with URLs that could
  expire during a long file. The partial file is now `.<id>.o2part`, so a
  leftover from another version of the file is never resumed into this
  one (and long names still fit), and one larger than the file is
  started over. A session that expires while asking for URLs says so.
- `upload-dir --update` never replaces a newer cloud copy with an older
  local one of another size; replaces the parts of a file that is now
  under the part size (and the whole file of one now over it), instead
  of leaving the old version next to the new; and if a replacement fails
  halfway it takes back what it had uploaded, so it doesn't leave
  `name (1)` copies that pile up on each run. An expired session there
  stops the run as elsewhere.
- `upload-dir --dry-run` without `--skip-existing` reports every file as
  to upload, as the real run does, and lists files beyond O2 Cloud's
  limits; `older` entries carry the cloud copy's `id`.

### Changed
- Less memory on large folders: `upload-dir` and `download-dir` keep
  their per-file results only with `--json` (about 200 MB fewer for
  288,000 files), and listings no longer keep or ask for fields they
  don't use (the first full listing of such an account takes about a
  third of the memory).
- `upload-dir` asks for the folder list once instead of twice.
- `download-dir` joins files in parts looking only in their folder,
  not the whole account.
- `fix-jpeg` and the `MED-1000` explanation read only a JPEG's header
  (the first 256 KB), not the whole file.

## [0.14.1] — 2026-11-26

### Fixed
- `download-dir /` (the whole account) failed for every file in the root,
  such as the phone app's photos, when the `-o` folder didn't exist yet
  and nothing else created it: with `--ext`, or with no subfolders to
  download. The output folder is now always created first.

## [0.14.0] — 2026-11-26

### Added
- `download-dir <folder> [-o dir]`: downloads a folder and everything in
  it, or with `/` the whole account (which needs `-o`), the reverse of
  `upload-dir` (#24). Subfolders are recreated, empty ones too, files
  uploaded in parts are joined, and each file gets the modification date
  it had when uploaded. Files are written to `name.o2part` and renamed
  when complete; with `--skip-existing`, files already there with the
  same size are skipped without asking the server anything, and a cut
  download resumes where it stopped (O2 answers Range requests). Nothing
  local is overwritten. Names the local system can't use are adjusted,
  and names that clash ignoring case get the file's ID. `-j` downloads
  several at once, `--ext` keeps some extensions, `--dry-run` only counts,
  and `--json` lists every file. Download URLs are asked for 200 files at
  a time, just before downloading them; a session that expires stops the
  run cleanly. Tested with a round trip (nested, empty and accented
  folders, a file in parts): identical contents and dates.

### Changed
- Listings and the file cache now carry each file's `modificationdate`
  (the date sent at upload, which O2 keeps as is, while it replaces
  `creationdate` with a photo's EXIF date). The cache format changed, so
  the first command after updating lists the whole account once.

## [0.13.3] — 2026-11-26

### Added
- `fix-jpeg <files or folders> [--apply]`: finds JPEGs whose colour
  profile is split into chunks all labelled "1 of 1", which O2 Cloud
  rejects with `MED-1000`, and with `--apply` relabels the chunks in
  place (about 12 bytes; the image, the file's date and permissions are
  kept; written to a temporary file, checked, then renamed over it). A
  profile whose chunks don't add up is reported, not touched. Works on
  local files, without logging in. An upload rejected this way now says
  why and suggests the command. Found with photos from #24: 16 of 16
  repaired ones uploaded, all had failed before.
- O2 Cloud's limits, measured live, are checked before sending: a file
  name can be up to 255 bytes in UTF-8, a folder name up to 255
  characters, and folders can go 20 levels below the root. `upload-dir`
  leaves out the folders (with what's in them) and files that exceed
  them, says why, lists them in `--json` with an `error`, and uploads the
  rest instead of stopping at the first folder it can't create (#24).
  `mkdir`, `rename` and `upload` say which limit was hit, before any
  request where possible, and the server's `COM-1010`, `FOL-1015` errors
  get an explanation.
- Tests run on Windows in CI, with long path support turned off as on
  most PCs, including one with a local path of over 400 characters:
  paths over 260 characters work without `LongPathsEnabled` (#24).

### Fixed
- The Linux binary in the releases is built on Ubuntu 24.04 instead of
  the newest runner, so it runs on Ubuntu 24.04 LTS and other systems
  with glibc 2.39 or later. Recent ones needed glibc 2.43 and failed to
  start there (`GLIBC_2.43 not found`). The release now checks it.

### Maintenance
- Dependabot opens a weekly PR for the Rust dependencies and one for the
  GitHub Actions, and CI also runs weekly, so a new security advisory
  (`cargo audit`) shows up before a release instead of stopping it.
- Dependencies updated, among them `wry` 0.57 (the login window) and
  `dirs` 7 (same session and cache locations as before).

## [0.13.2] — 2026-11-25

### Fixed
- A session from the mobile-app login (the one that renews without SMS)
  no longer turns into a web session when a silent renewal fails: the
  login window that opens then uses the mobile-app login again, so the
  session keeps renewing itself. The OAuth client id and secret are now
  stored with the session in `auth.json` (readable only by the user,
  deleted by `logout`), so this works without the environment variables;
  `o2cloud login` also keeps using that login until `logout`. Without
  them, it now says it is falling back to the web login.
- The login says which kind it is, before the window opens and in the
  window's title: `app` (the session renews itself without SMS) or `web`
  (it ends after a while without use). `status` shows it too, and
  `status --json` has a new `login` field (`app` or `web`). The kind is
  still chosen as before, by `--oauth-client-id`/`--oauth-client-secret`
  (or their environment variables) or the stored session, never by
  asking. Logging in again after an app session no longer suggests the
  browser-cookie login, which would give a web session.

### Changed
- `upload-dir` skips empty `.jpg`, `.jpeg`, `.png`, `.gif`, `.webp` and
  `.heic` files instead of sending them: O2 Cloud rejects every one
  (`MED-1050`, or `MED-1000` for HEIC), so they used to show up as
  failures. They are listed as `∅ … is empty: skipped`, counted in the
  summary, and in `--json` have `"skipped": true, "empty": true` and no
  `id`. `upload` of one fails at once with a clear message. Other empty
  files, which O2 Cloud accepts (`.txt`, `.pdf`, `.mp4`, `.heif`, `.svg`,
  RAW…), are still uploaded (#24).
- The README, `status` and error messages no longer say a session lasts
  about 24 hours: a web login ends after a while without use (it was
  gone after two hours idle in our tests), while one in constant use
  lasts much longer. The README also explains what O2 Cloud rejects
  (`MED-1050`/`MED-1000`).

## [0.13.1] — 2026-11-25

### Changed
- If the session expires in the middle of a command (web logins last
  about 24 hours), the command stops with "the session has expired"
  instead of a generic API error. `upload-dir` stops starting new files,
  lists the ones it didn't upload, and exits with an error; running it
  again with `--skip-existing` logs in and carries on (#24).
- Upload rejections `MED-1050` and `MED-1000` say what they mean: the
  server checks the file's content, so an empty or damaged file, or one
  whose format doesn't match its extension (a HEIC photo named `.jpg`),
  is rejected every time (#24).

## [0.13.0] — 2026-11-24

### Added
- `upload-dir --ext jpg,mp4` uploads only the files with those
  extensions (comma-separated or repeated, any case, with or without
  the dot; `tar.gz` and `*.jpg` work too), and creates only the
  subfolders that hold some. If no file matches it says so and creates
  nothing. The "Uploading" line says which extensions it is limited to.
  Contributed by @pinta101 in #24.

### Fixed
- `upload` and `upload-dir` no longer crash (`SystemTimeError`) on a file
  whose modification date is before 1970, which some files carry as an
  invalid date; it is sent as 1970-01-01 (#24, reported and fixed by
  @pinta101). A date after the year 9999 is sent as the end of 9999.

### Security
- Updated `cookie` to 0.18.3 (RUSTSEC-2026-0594) and `url` to 2.5.9
  (RUSTSEC-2026-0592).

## [0.12.1] — 2026-11-20

### Changed
- A numeric ID that isn't listed yet (a file uploaded a moment ago) is
  asked for less often while waiting for it: after 1 s, then 1.5 times
  longer each time up to 8 s, instead of every 2 s (#18). A file that is
  never found takes 16 requests instead of about 33 to give up.

### Fixed
- A file ID deleted since the latest upload (for example a second `rm`
  of the same ID) is reported as not found at once, from the server's
  change log, instead of after waiting 60 s for it to appear.

## [0.12.0] — 2026-11-19

### Added
- A cache of the account's file list (#20). Commands that need every
  file (`ls`, `find`, a bare file name, `rm` of a folder,
  `upload-dir --skip-existing`) list the whole account once, then only
  ask the server's change log (`/sapi/profile/changes`) what was added,
  changed, moved, renamed or deleted since, and fetch those files by ID:
  two requests for a `ls` instead of one per 1,000 files. The whole
  account is listed again once a week, or whenever the cache can't be
  brought up to date (unreadable, another account, an unknown kind of
  change, or a file the change log reported that the server never
  returns). It is readable only by the user, `logout` deletes it, and
  `O2CLOUD_CACHE=0` turns it off. Download URLs aren't cached.

### Changed
- Every file is listed in the same order (by name, ignoring case),
  whether it comes from the cache or the server.

## [0.11.0] — 2026-11-18

### Added
- `ls --folder-only` lists only the files directly in a folder, without
  listing the whole account: about a second instead of a minute or more
  on a large one (#20). Subfolders then show no file count or size
  (`null` in JSON), and the root leaves out the photos and videos the
  phone app uploaded, which have no folder.
- `ls --no-folder` lists only those photos and videos, which `ls` shows
  in the root (it still lists the whole account: the API can't filter
  them).

### Changed
- `ls`, `ls -t`, `ls -a` and `find` take time in proportion to the files
  and folders in the account, not their product: a root `ls` on an
  account with 46,000 files and a few hundred folders spent a minute of
  CPU adding up each subfolder's files (#20). The output is unchanged.
- The full file listing asks for four pages of 1,000 at a time after
  the first, instead of one after another.

## [0.10.0] — 2026-11-18

### Added
- `O2CLOUD_TRACE=1` logs each request a command sends to stderr
  (method, host, path, SAPI action, status and time; never the query
  string, headers or body, which hold the session keys) and how many
  there were.

### Changed
- Commands list far less of a large account (#18). Listing every file
  takes one request per 1,000 files, about 14 s on an account with
  46,000 of them, and every command given a file or folder did it:
  - A file ID is asked for on its own, and a file path (`/docs/a.txt`)
    lists only its folder (`download`, `rm`, `mv`, `rename`, `cp`,
    `share`).
  - A folder ID or path lists no files (`mv`, `rename`, `share`,
    `unshare`).
  - `mv`, `rename` and `cp` of a file check for a file with the same
    name by listing only the folder it goes to (O2 Cloud itself accepts
    duplicate names on a move or rename).
  - `upload --skip-existing`, and an upload in parts, list only the
    target folder.

  A bare file name, `ls`, `upload-dir --skip-existing`, `rm` of a folder
  and renaming a photo or video the phone app uploaded (those have no
  folder) still list the whole account.
- The session is checked with the folder list the command needs anyway
  instead of a request of its own, one request less per command.

## [0.9.0] — 2026-11-14

### Added
- Files over 4 GB, the most O2 Cloud takes in one upload, go up in
  parts of just under 4 GB named `name.001`, `name.002`, … (`upload`,
  `upload-dir` and `upload-zip`); the last part is always the smallest.
  `download name` joins them again, and refuses to if any part is
  missing (an upload cut short, or one not listed yet) or doesn't
  belong with the others; `cat name.0* > name` or 7-Zip join them too.
  Uploading a split file where parts of one with that name already are
  is refused, unless `--skip-existing` resumes the same file. A split
  upload that fails says which parts made it.
- `--skip-existing` for `upload`, `upload-dir` and `upload-zip`: files
  (and parts) already in the target folder with the same name and size
  are skipped, so an interrupted upload can be resumed without making
  `name (1)` copies. Only name and size are compared, not contents.
- `upload-dir -j <n>` uploads several files at a time (default 2, as
  the website does; up to 8).

### Changed
- `upload-dir` also skips the files the OS keeps for itself:
  `Thumbs.db`, `ehthumbs.db`, `desktop.ini`, `$RECYCLE.BIN`,
  `System Volume Information` and macOS's `Icon\r`.
- `--json` of the upload commands adds `skipped`, and `parts` instead
  of `id` for a file uploaded in parts; `download --json` gives
  `parts` for a joined file.

### Fixed
- `rm`, `mv`, `rename`, `cp`, `share` and `download` accept the ID of a
  file uploaded a moment ago. The server lists a new upload only after
  10–40 s, so they used to say "Not found"; now an ID newer than every
  listed file is asked for directly, waiting up to a minute for it.
- `mv` and `rename` work on photos, music and videos: the server wants
  a different request for each kind of file and refused the generic
  one (`MED-1005`). Other errors are shown as the server sent them.
- `rename` refuses to change a file's extension instead of saying it
  renamed the file: the server accepts the request but keeps the old
  extension (renaming `notes.pdf` to `notes.txt` leaves `notes.pdf`,
  and `a.JPG` to `a.jpg` leaves `a.JPG`).
- `rm`, `mv`, `rename` and `cp` wait and retry while the server is
  still processing a file uploaded a moment ago (`MED-1017`) instead of
  failing.
- `download` of a file uploaded a moment ago no longer fails with
  "has no download URL": the URL is asked for by ID.
- `download` checks it received the whole file, and no longer saves
  the server's JSON error as the downloaded file; either way the
  partial file is removed.
- `rm` of a folder reports the server's refusal instead of success.
- Calls the server answers with 429 (too many requests) or 503 are
  retried up to three times with a growing wait, uploads included, so
  large `upload-dir` runs and scripts don't stop on a busy server.
  Requests that create something (a folder, a copy, a link) aren't
  retried on 503, which can come after the server acted.

## [0.8.0] — 2026-10-30

### Added
- `--json` for `find`, `upload`, `upload-dir`, `upload-zip`, `download`,
  `mkdir`, `cp`, `share`, `shares`, `status` and `quota`: one JSON value
  on stdout (search results, new IDs, links, where a download was saved,
  storage figures, the session state), so scripts and other apps don't
  have to parse the messages. Progress stays on stderr. (#9)

### Fixed
- `ls`, `find`, `download`, `rm`, `mv`, `rename`, `cp`, `share` and
  `unshare` no longer fail on accounts with a file that has a negative
  creation date (some old phone videos). That date is treated as unknown,
  so the upload date is shown instead. (#7)

## [0.7.0] — 2026-10-24

### Added
- `mkdir <folder>` creates a folder; `-p` also creates missing parent
  folders and doesn't fail if the folder already exists.
- `mv` and `rename` work on folders too, with everything inside them.
  Moving a folder into itself or one of its subfolders, and moving or
  renaming the root folder, are refused.
- `cp <file> <folder>` copies a file on the server, without downloading
  it; `--name` gives the copy another name. Folders can't be copied yet.
- `quota` shows the storage used, free and in the trash, and `status`
  shows the storage used too.

### Changed
- `mkdir`, `mv`, `cp` and `rename` refuse to create a second file or
  folder with a name already used in the same place. The server would
  allow two folders with the same name, or rename the new one to
  `name (1)` without saying so.

## [0.6.0] — 2026-10-24

### Added
- `ls` sorts files by name (case-insensitive) instead of the server's
  order; `-s size` / `-s date` sort by size or date, and `-r` reverses.
- `ls` ends with a summary (`2 folders, 4039 files, 12.1 GB in total`),
  and each folder shows how many files it holds and their size,
  subfolders included.
- `ls -l` adds each file's date: when it was taken or created, or else
  when it was uploaded (UTC). `-t -l` shows it in the tree too.
- `ls -n <pattern>` shows only names matching a `*`/`?` pattern
  (case-insensitive), e.g. `-n '*.heic'`.
- `ls --limit <n>` shows at most `n` files; the summary still counts all
  of them and says how many were left out.
- `ls --json` prints the listing as JSON for scripts.

### Changed
- `ls -a <folder>` lists every file under that folder; before, `-a`
  ignored the folder and listed the whole account (still the default
  without one).
- The ID column widens to fit the IDs shown, so long file IDs no longer
  push the columns out of line.

### Fixed
- `rm -r` failed on folders with many files with "Number of items in the
  request is over the limit (MED-1025)": batches of 1000 IDs are too
  many for the server. It now halves the batch and retries until the
  server accepts it.
- `rm -r` stopped with "File already soft deleted (MED-1022)" when a
  file in a batch was already in the trash; it now skips those files and
  deletes the rest.
- Piping output into a command that exits early (`o2cloud ls | head`)
  no longer crashes with "failed printing to stdout: Broken pipe".

## [0.5.0] — 2026-10-23

### Added
- **Advanced: silent session renewal (no repeated SMS).** `login
  --oauth-client-id <id> --oauth-client-secret <secret>` — or the
  `O2CLOUD_OAUTH_CLIENT_ID` / `O2CLOUD_OAUTH_CLIENT_SECRET` environment
  variables — logs in through the mobile app's OAuth flow and stores a
  refresh token, so the session renews itself without a new SMS code for
  as long as the token is valid (about 60 days). You still enter the phone
  number and SMS code once in the login window. The default web login and
  the browser-cookie login are unchanged and still can't be renewed.

### Security
- The CLI does **not** ship the mobile app's OAuth client credentials — you
  supply them — and this mode makes the CLI identify to Telefónica as the
  official app, so it is advanced and use-at-your-own-risk: it may stop
  working if the credentials or the flow change. Pass the credentials via
  the environment variables rather than the flags so they don't land in
  your shell history, and never commit them.

## [0.4.0] — 2026-10-23

### Added
- `login --jsessionid <value> --validationkey <value>` logs in with the
  session cookies of a logged-in browser, for machines where the login
  window can't open (headless, some Wayland setups) (#4, thanks
  @juliokarl). The values can also come from `O2CLOUD_JSESSIONID` and
  `O2CLOUD_VALIDATIONKEY`, are checked against O2 Cloud before they're
  saved, and stray whitespace from copying them is ignored.
- When a session expires, the message before the login window opens
  points to the cookie login.

### Security
- Updated `ctutils` 0.4.3 → 0.4.5 (used by `zip`) to clear
  RUSTSEC-2026-0385.

## [0.3.0] — 2026-10-23

**Upgrading:** run `o2cloud login` again. The phone number and SMS code
are now entered in the login window (the old login no longer works on
O2's side), and sessions last about 24 hours.

### Added
- `share <file|folder>` creates a public link and prints its URL (the
  root folder is refused); `shares` lists shared folders with their link
  ID, uses and URL; `unshare <folder|link-id>` removes a folder's link.
- `mv <file> <folder>` moves a file and `rename <file> <name>` renames
  it; both refuse to overwrite a file with the same name.
- `status` checks the session against the server ("active" / "expired")
  and shows when it was created; it no longer prints part of the
  validation key, which is a session credential.
- Folders aren't supported yet by `mv`/`rename`, nor files by `unshare`:
  the CLI says so instead of guessing at the requests.

### Fixed
- **`login` was broken** (#2): O2 Cloud retired the Mobile Connect login
  the CLI used, so `mobileconnect?action=start` failed with
  `PAPI-0000 Unknown exception` for every number. The CLI now uses the
  same OAuth2 login as the O2 Cloud website (`/sapi/oauth/pkce/authorize`
  → Telefónica login → `/sapi/login/oauth`), with PKCE handled by the
  server. The phone number and SMS code are now entered in the login
  window; `--phone` is accepted but ignored.
- `upload-zip` uploaded a corrupt archive: the zip's central directory was
  only written when the writer was dropped, after the upload had already
  happened. The archive is now finalized before uploading.
- `upload-zip .` (or `..`) panicked; the archive is now named after the
  resolved directory.
- `upload-zip` left the temporary zip behind when the upload failed, and
  built it at a predictable path in the shared temp dir. It now uses a
  fresh private (0700) temp directory that is always removed.
- `upload-zip` no longer reads each file fully into memory while zipping.
- `download` without `-o` used the server-supplied media name as a local
  path, so a name like `../../.bashrc` could write outside the current
  directory. Only the final file-name component is used now.
- `download` could overwrite a file created between the existence check
  and the download; the file is now created with `create_new`.
- `ls` and `ls -t` never showed files the server returns without a folder
  (or with an unknown one), e.g. a large upload still being processed;
  `find` showed them under `/`. They are now listed in the root too.
- `upload-dir ./my-folder` uploaded the folder's contents straight into
  the target instead of into a `my-folder/` folder (only subfolders were
  created). It now creates `my-folder/` in the target, or reuses it if a
  folder with that name already exists.
- `upload-dir` and `upload-zip` recursed forever on a symlink pointing
  back to an ancestor directory. Symlinked directories are now skipped
  (with a warning); symlinked files are still followed.

- `rm` could trash the whole account: `rm / -r` resolved to the root
  folder. Deleting the root folder is now refused.
- `rm <name>` deleted the first file with that name found anywhere in
  the account. If several files share the name it now errors and lists
  their IDs and folders instead of guessing.
- `rm` on a non-empty folder without `-r` printed a hint but exited 0;
  it now fails with a non-zero exit code.
- `rm <id>` with an ID that matched no file or folder still sent a delete
  request; it now reports "not found".
- Numeric names like `2024` couldn't be used as folder names in `ls`/`rm`
  (always parsed as an ID). If no folder has that ID, the name is used.
- Being offline (or any network error) during the session check was
  treated as an expired session and opened the login window; the network
  error is now reported instead.
- Uploads now use the website's single multipart request
  (`/sapi/upload?action=save`), and file deletes its batch endpoint
  (`/sapi/media/file?action=delete&softdelete=true`), so `rm -r` sends one
  request per 1000 files instead of one per file.
- Errors the server returns inside a 200 response (`{"error": …}`) are
  now reported with the server's message and code.
- `login` without a graphical session (no `DISPLAY`/`WAYLAND_DISPLAY`)
  panicked; it now reports a clear error. Same for a missing config
  directory.

### Changed
- Refusals and argument errors (e.g. "refusing to delete the root
  folder", "already has a file named …") no longer carry a misleading
  "I/O error:" prefix. `shares` puts the folder in the last column so
  long paths don't break the table.
- README (EN/ES) rewritten: command reference, file/folder naming rules,
  example output, and placeholder IDs and names instead of real ones.
- `download` accepts a file path or a unique file name as well as an ID
  (`o2cloud download /docs/a.txt`), resolved like `rm`.
- `rm` accepts file paths (`o2cloud rm /docs/a.txt`), and the recursive
  delete prompt now shows which folder will be moved to the trash (it
  previously said "permanently delete", but deletes are soft).
- Sessions from the new login last ~24 h and are not renewed silently
  (the server no longer hands the client a renewable token); the login
  window opens again when they expire. Existing sessions from the old
  login keep their silent renewal. When silent renewal fails, the reason
  is printed.
- Directory walking, zipping, and file metadata reads now run off the
  async runtime (`spawn_blocking` / `tokio::fs`), and `upload-dir` reads
  each file's metadata once instead of twice.
- More accurate upload content types for video (`mov`, `avi`, `mkv`,
  `webm`), audio (`wav`, `flac`, `aac`, `ogg`, `m4a`), `zip`/`gz` and
  `heic`; previously all video was sent as `video/mp4` and all audio as
  `audio/mpeg`.

### Security
- `auth.json` is created with mode 0600 from the start (it was previously
  written with default permissions and chmod'ed afterwards), and the config
  directory is restricted to 0700.
- Updated dependencies to clear RUSTSEC advisories: `zip` 2 → 9, plus
  lockfile updates for `rustls`, `rustls-webpki`, `webpki-roots`,
  `quinn-proto` and `quick-xml`.
- CI: the workflow token is now read-only except for the release job, and
  `cargo audit` runs on every push/PR.

## [0.2.0] — 2026-07-14

### Added
- `rm --recursive` now prints how many files/subfolders it's about to
  destroy and asks for confirmation before deleting anything. Pass
  `-y`/`--yes` to skip the prompt (required when stdin isn't a TTY,
  e.g. in scripts).
- HTTP request timeouts: a 15s connect timeout on the client, plus a
  60s per-request timeout on metadata/listing/login calls (uploads and
  downloads of file bytes are intentionally exempt).

### Changed
- Uploads and downloads are now streamed to/from disk instead of being
  buffered fully in memory, so peak memory use no longer scales with
  file size.
- Errors are no longer all reported as "Authentication failed: ...".
  `O2Error` now distinguishes API failures, not-found resources,
  malformed responses, and local I/O errors from genuine login/session
  failures.
- `main.rs`'s per-command error handling was collapsed from nine
  repeated match/eprintln/exit blocks into a single `run()` function
  using `?`.

### Fixed
- Error-body previews in `api.rs` could panic when truncated mid multi-byte
  UTF-8 character (server responds in Spanish).
- User-facing messages referenced the command as `o2cli`; the binary is
  actually `o2cloud`.
- `upload-dir`/`upload-zip` could panic on non-UTF-8 file names.
- ZIP entries used the host OS path separator instead of `/`, producing
  broken archives when zipping on Windows.
- `upload-dir` now skips hidden **directories** as well as hidden files
  (previously `.git/`, `.venv/`, etc. had their contents uploaded).
- `upload-dir`'s final success count no longer reports files that failed
  mid-upload as successful; the command now exits non-zero if any file
  failed.
- `rm --recursive` fetched the full media list at every level of folder
  recursion; it's now fetched once per invocation.
- `ls`/`find` on a folder ID that doesn't exist now errors instead of
  silently printing an empty folder.
- `download` without `-o` now saves the file under its real name (was
  `<id>.downloaded`); it also refuses to overwrite an existing local file.

### Removed
- The local file cache (`~/.config/o2cli/file_cache.json`) has been
  removed — it was written on every upload but never read anywhere. Any
  existing cache file on disk is harmless and can be deleted manually.

## [0.1.0] — 2026-06-22

### Added
- `login` — WebView-based OAuth2 authentication via Telefónica Mobile Connect
- `ls` — list files and folders with path navigation (`ls /path`, `ls <id>`)
- `ls -t` — hierarchical tree view
- `ls -a` — flat list of all files across folders
- `find` — case-insensitive search by file or folder name
- `upload` — upload a single file
- `upload-dir` — recursive directory upload with folder auto-creation and progress counter
- `upload-zip` — zip a directory and upload as a single file
- `download` — download a file by media ID
- `rm` — soft-delete files and folders (move to trash) with `-r` recursive flag
- `status` — show login status
- `logout` — clear stored credentials
- Silent session renewal when `JSESSIONID` expires via stored `pat` token
- Automatic re-login fallback when silent renewal fails
- Pagination for accounts with >1000 items (`limit`/`offset` query params)
- Dotfile filtering in `upload-dir` (O2 Cloud blocks `.` prefixed files)
- Token persistence in OS config directory
- CI pipeline: test → build → release → publish on tag
- Release binaries: macOS (ARM + Intel), Linux x86_64, Windows x86_64
- Publish to crates.io on tag via `CARGO_REGISTRY_TOKEN`
