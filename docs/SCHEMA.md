# JSON output, schema 2

This is what `o2cloud` prints for programs: with `--format json` (alias `--json`) one JSON object per run, and with `--format jsonl` (alias `--json-lines`) one JSON object per line as things happen. Every command has both. Human text and progress go to stderr; stdout carries only this. 2.0 introduced schema 2; schema 1 (1.x) is gone (see `MIGRATING.md`).

## `--format json`

One compact object (use `jq` for indentation), keys in this order:

```json
{"schema":2,"command":"upload-dir","run":"3fa9c1d2","dry_run":false,
 "items":[ ... ],"summary":{ ... },"error":{ ... }}
```

- `schema`: `2`.
- `command`: the command as typed, subcommand included: `ls`, `upload-dir`, `trash empty`…
- `run`: the run's ID, which also finds its log (`o2cloud debug-report`).
- `dry_run`: only on commands with `--dry-run`.
- `items`: what the command listed or did, one object per file, folder, link… (`[]` if none).
- `summary`: counts and totals (`{}` if none).
- `error`: only if the run failed, last. A run that fails halfway still gives the items it got through.

Items are written as they come, so a large listing doesn't wait for (or hold in memory) the whole account, and a run that is cancelled (Ctrl-C, SIGTERM) or crashes still ends its output, with the error. A run that is killed (SIGKILL) leaves, with `jsonl`, every line written so far; with `json` the object is buffered (64 KB at a time), so use `jsonl` to follow a long run.

## `--format jsonl`

```
{"event":"start","schema":2,"command":"upload-dir","run":"3fa9c1d2","dry_run":false,"files":120,"bytes":5242880}
{"event":"progress","rel":"fotos/a.jpg","bytes":1048576,"size":4194304}
{"event":"item","kind":"file","action":"uploaded","ids":[1636579324], ...}
{"event":"retry","reason":"busy","attempt":1,"wait_ms":1200,"status":503,"sapi_code":null}
{"event":"end","summary":{ ... },"error":{ ... }}
```

- `start`: first, with `files` and `bytes` when known beforehand (null otherwise: `upload-zip` starts with its `zipping` phase, before the zip exists). A `retry` before the run knows its totals comes right after `start`.
- `item`: an item, as in `items` above.
- `progress`: a transfer's bytes so far (at most every 250 ms per file): `rel` (directory commands) or `local` (absolute), the same as the file's item, then `bytes`, `size`.
- `retry`: a request tried again: `reason` (`busy`, `server`, `connection`, `validating`, `outage`), `attempt`, `wait_ms`, `status` and `sapi_code` (null when not known), and `name` for a file's transfer.
- `waiting`: waiting for a file the server hasn't confirmed: `name`, `reason` (`unanswered`, `validating`), `patience_s`.
- `phase`: a step of `upload-zip`: `phase` (`zipping`, `zipped`, `zip_kept`; the first two for each zip when there are several), with `files`, `bytes`, `local`, `size` as they apply.
- `end`: always last, also when the run failed before `start`: `summary`, and `error` if it failed.

## Errors

```json
{"code":"server_error","message":"Upload failed (status 502): ...","retryable":true,
 "exit_code":7,"run":"3fa9c1d2","status":502,"sapi_code":null}
```

- `code`: `network`, `auth_failed`, `config`, `login_window`, `invalid`, `io`, `server_error`, `api_error`, `not_found`, `ambiguous`, `session_expired`, `not_logged_in`, `conflict`, `partial_failure`, `bad_response`, `cancelled`; `crash` (exit 101) for a bug. An item's error may also be `not_done`: a file the run never got to, because it stopped (the run's own error says why).
- `retryable`: whether running the same command again may well work.
- `exit_code`: the process's exit status (below).
- `status`, `sapi_code`: the HTTP status and SAPI code (e.g. `MED-1017`) the server answered, null when there was none.
- An item's `error` (with `action` `failed` or `conflict`) is the same object without `exit_code` and `run`.
- With `--format json|jsonl`, a mistake in the command line (an unknown option, a missing value) is an error too (`invalid`, exit 2), in the same shape.

Exit status: `0` done, `1` other error, `2` invalid request, `3` not found, `4` not logged in or session expired, `5` conflict, `6` some items failed, `7` network or server failure (worth trying again), `130` cancelled (Ctrl-C, SIGTERM, or a confirmation answered no).

## Items

One meaning per name, in every command:

| Field | Meaning |
|---|---|
| `kind` | `file`, `folder`, `link`, `label`, `account`; `null` only for an `rm` target that failed (not found, or not known) |
| `action` | what was done (below); absent in listings |
| `reason` | why an item was skipped: `same`, `older`, `differs`, `empty` |
| `ids` | the cloud IDs, always a list: one for a file or folder, several for a file stored in parts; empty for what has none yet (a dry run's new files, a failed upload) |
| `name` | the name in the cloud |
| `path` | the path in the cloud, from `/` |
| `folderid` | the ID of the folder it is in |
| `local` | the local path, absolute |
| `rel` | the path relative to the directory transferred, with `/` (directory commands) |
| `size` | bytes |
| `date`, `added`, `modified`, `deleted`, `expires`, `created` | ISO 8601 UTC (`2024-05-01T10:00:00Z`) |
| `type` | `picture`, `video`, `audio`, `file` |
| `error` | an error object (above) |

Actions: `uploaded`, `updated`, `downloaded`, `resumed`, `skipped`, `conflict`, `failed`, `deleted` (to the trash), `purged` (for good), `restored`, `created`, `exists`, `copied`, `moved`, `renamed`, `shared`, `unshared`, `fixed`, `found`. A dry run (`dry_run: true`) uses the same words for what it would do; `resumed` is only a dry run's (a real run says `uploaded` or `downloaded` for a file it resumed).

## Summary

For commands that act on files, how many there were (`files`), a count for each action they can take (0 when none) and `bytes` (what was moved, where bytes move); then what is particular to the command.

## Per command

| Command | Items | Summary |
|---|---|---|
| `status` | one `account`: `logged_in`, `phone`, `since`, `session`, `renews_silently`, `login`, `stored` (`keychain` or `file`), `profile` (null for the default one), `service` (`o2` or `movistar`, 2.3) (`{"kind":"account","logged_in":false}` when not) | `storage` |
| `login`, `logout` | one `account`, `action` `logged_in`/`logged_out`; `login`'s has `status`'s fields but `session` (it was just made) | |
| `faces`, `faces on`, `faces off` | none | `feature` (`facerecognition`), `state` (`on`, `off`, `turning_on`, `not_offered`, or the service's own word), `status` (as the service gives it), and with `on`/`off`, `changed` |
| `quota` | none | `quota`, `used`, `free`, `trash`, `nolimit`, `limits` |
| `ls` | its folders, then its files: `kind`, `ids`, `name`, `path`, `folderid`, `size`, `date`, `added`; a folder has `files` (how many under it) | `path`, `folders`, `files`, `bytes`, `total` (matching, before `--limit`) |
| `ls -a` | every file under the folder, as `ls` | `files` (shown), `bytes` and `total` (all that match, before `--limit`) |
| `find` | the folders (by path; none when a file filter is given), then the files, as `ls` | `query`, `folders`, `files`, `bytes`, `total` (the files matched, before `--limit`) |
| `du` | each folder shown, biggest first, its subfolders after it: `ids`, `name`, `path`, `folderid`, `size`, `files` and `folders` (under it), `depth` | `path`, `bytes`, `files`, `folders` (under it), `folder_limit` (`used`, `max`, `account`, `trash`: folders the trash lists, null if it couldn't be listed, `at_least`: they may hold more) |
| `media` | files, with `type`, `url`, `thumbnail`, `preview`, `location`, `duration`; music adds `title`, `artist`, `album`, `track`, `genre` | `files`, `bytes`, `media` |
| `thumbnails` | `file`: `ids`, `type`, `thumbnail`, `preview` | `requested`, `found` |
| `labels` | `label`: `ids`, `name`, `label_kind`, `origin`, `count`, `date`, `cover`, `location`, `thumbnail`, `preview`, `face`, `items` | `labels` |
| `labels <label>` | its files | `files`, `bytes`, `label` (the label) |
| `labels rename` | — | `renamed` (its ID), `label` (as it is now) |
| `labels merge` | — | `merged` (the IDs that went), `label` (the one they went into) |
| `labels add`, `labels remove` | — | `added` / `removed` (file IDs), `label` |
| `labels cover` | — | `cover` (the file ID), `label` |
| `shares` | `link`: `ids`, `url`, `target_kind` (`folder` or `file`, as `share` says); a folder's, `uses`, `folderid`, `path`, `name`; one to files, `count`, `created`, `name` and `cover` (the name and ID of its first file; null if it is gone) and `thumbnail`. Each kind has only its own keys | `links`, `folders`, `files` (0 when none) |
| `share` | one `link`, `action` `shared`, with `url`, `path`, `target_kind` and `target_ids` | |
| `unshare` | each `link` removed, `action` `unshared`, with `target_kind` | |
| `mkdir` | each folder of the path, `action` `created`/`exists` | `created` |
| `cp` | the copy, `action` `copied`, with `source_ids`; with `-r` (2.7), each folder made, `action` `created`, then each file, `action` `copied`, with `size`, both with `source_ids` | with `-r`: `ids` and `path` (the copy), `folderid`, `source_ids`, `folders`, `files`, `bytes` |
| `mv`, `rename` | the item where it is now, `action` `moved`/`renamed`, with `from` (`path`, `name`); `skipped` (`reason` `same`) if it already was | |
| `rm` | each target, `action` `deleted`, or `failed` with `target` (as given) and `error`; a folder that failed partway (`rm -r`, 2.4): `kind: "folder"`, `action: "failed"`, `ids`, `name`, `path`, `trashed` (`files`, `folders`: what went to the trash before it failed) and `error`, and the run ends `partial_failure` (6) | `deleted`, `failed` |
| `upload`, `upload-zip` | each file, the same for one as for several: `action`, `reason`, `ids`, `name`, `path`, `folderid`, `local`, `size`, and `sha256`, `replaced`, `duplicates`, `duplicates_trashed`, `modified` and `existing` (`ids`, `size`, `modified`: what was already there, on a conflict) as they apply | `files`, `uploaded`, `updated`, `skipped`, `conflict`, `failed`, `bytes`; `upload-zip` adds `zip` (`local`, `size`, `kept`). A large directory goes up in several zips (2.9): an item for each, and in the summary `not_done` (zips not up, the failed one included) and `zip.volumes` (how many), with `zip.size` the size of those made or already up and `zip.local` the one kept, or null |
| `upload-zip --discard` | the zip deleted, if one was kept: `action` `deleted`, `local` (the directory), `size` | `discarded` |
| `upload-dir` | as `upload`, with `rel`; what `--delete` sent to the trash: `kind`, `action` `deleted` (or `failed`), `ids`, `name`, `path`, `files`, `folders` | `files` (every file, those beyond O2 Cloud's limits too), `uploaded`, `updated`, `resumed` (dry run), `skipped`, `conflict`, `failed`, `bytes` (null in a dry run), `not_done` (real run: files left when the session expired, `failed` items with code `session_expired`, not counted in `failed`), `beyond_limits`, `new_folders`; with `--delete`, `deleted`, `deleted_folders`, and in a real run `delete_failed`, `delete_withheld` |
| `download` | the file, `action` `downloaded`, with `local` | `downloaded`, `bytes` |
| `download-dir` | each file: `action` (`downloaded`, `updated`, `skipped`, `failed`), `reason` (`same`, `older`, `differs`), `ids`, `name`, `path` (with `--label`, the file's own; null for one not listed yet), `folderid`, `local`, `rel`, `size`, `renamed`; with `--delete`, each local file or folder moved aside: `kind`, `action: "deleted"` (or `"failed"`, with `error`, when it couldn't be moved), `name`, `local`, `rel`, `path: null`, `ids: []` | `files`, `downloaded`, `updated`, `resumed` (dry run), `skipped`, `failed`, `bytes`; with `--delete`, `deleted`, `deleted_folders`, `delete_failed`, `delete_withheld`, `trash` (absolute, or null if nothing was moved; with `--update` alone too, for the copies it replaced) |
| `trash list` | `kind`, `ids`, `name`, `type`, `size`, `deleted`, `expires`, `origin` | `folders`, `files`, `trash_size`, `trash_expiry_minutes`, `truncated` |
| `trash restore` | each, `action` `restored`/`failed`, with `folderid`, `path` | `restored`, `failed`, `verified`, `warnings` |
| `trash rm` | each, `action` `purged`/`failed` | `purged`, `failed`, `verified` |
| `trash empty` | those not deleted (`failed`) | `emptied`, `folders`, `files`, `freed`, `trash_size`, `left`, `purged`, `failed`, `verified` |
| `fix` | each local file with a problem: `local`, `problem`, `action` `found`/`fixed`/`failed`, and `rename_to`, `stored_as`, `named_as`, `is`, `chunks` as they apply | `checked`, `found`, `fixed`, `failed` |
| `debug-report` | the report, `action` `created`, with `local`, `size` (`--stdout` is text only) | |
| `capabilities` | none | `version`, `schema`, `commands`, `formats`, `features` |
