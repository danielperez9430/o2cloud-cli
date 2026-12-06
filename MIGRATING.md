# Migrating

- [From 1.x to 2.0](#migrating-from-1x-to-20): the JSON output (schema 2), flags kept for old scripts removed.
- [From 0.x to 1.0](#migrating-from-0x-to-10): exit codes, errors with `--json`, the login window, files already in the cloud.

> Leer en español: [MIGRATING.es.md](MIGRATING.es.md)

# Migrating from 1.x to 2.0

2.0 changes little for people at a terminal: commands, options, messages and exit codes stay as they were (only `-j` is 4 by default), and so do the session and the files you uploaded (the cache is rebuilt once, by itself). It changes the JSON output, for programs: one shape for every command (schema 2), written as it goes. If a script or an app reads `--json` or `--json-lines`, read this page. The full format is in [docs/SCHEMA.md](docs/SCHEMA.md). 1.x keeps getting fixes on the `1.x` branch.

## Summary

| Area | 1.x | 2.0 | What to do |
|---|---|---|---|
| [Shape](#one-shape-for-every-command) | A value per command: an object, an array, or one object for one file | Always `{"schema":2,"command","run","items":[…],"summary":{…},"error"?}` | Read `items` and `summary` |
| [Which commands](#every-command-both-formats) | `--json` on most; `--json-lines` on transfers only | Both on every command (`--format json\|jsonl`) | Nothing; `--json` and `--json-lines` still work |
| [IDs](#ids-paths-and-actions) | `id`, or `parts` for a file in parts, plus `ids` | Only `ids`, always a list | Use `ids` (`ids[0]` for a whole file) |
| [Paths](#ids-paths-and-actions) | `path` was sometimes local (`download`, `download-dir`, `fix`) | `path` is always in the cloud; `local` is on this computer (absolute) and `rel` inside the directory | Read `local` for where a file is here |
| [Actions](#ids-paths-and-actions) | `differs`, `older`, `empty`, `unchanged` and `upload`/`update`/`resume`/`delete` in dry runs | `skipped` with `reason`; a dry run uses the real run's words | Map the old actions (table below) |
| [Errors](#errors) | A string per failed file; a run's error in place of its result | An object per failed file (`code`, `message`, `retryable`, `status`, `sapi_code`); the run's error after its items | Read `error.message`; check `error` in the object |
| [Events](#events) | `start`, `file`, `summary`, `error`, zip events | `start`, `item`, `end` (always last), `phase`; `retry` has one shape | Rename the events you read |
| [Cancelling](#cancelling) | Ctrl-C ended the run with no output; answering no exited `0` or `2` | `cancelled`, exit `130`, and the output is closed | Treat `130` as cancelled |
| [Files at once](#files-at-once) | `-j 2` for `upload-dir` and `download-dir`; `upload` one by one | `-j 4`, and `upload` has `-j` | Items of `upload` come as each file ends: match them by `local` |
| [Where the session is](#where-the-session-is) | All in `auth.json` | The secrets in the system's keychain, the rest in `auth.json` (moved by itself) | To copy a session to another machine, log in with `O2CLOUD_KEYCHAIN=0`; jobs with no desktop, the same |
| [Removed](#removed) | `--skip-existing`, `fix-jpeg`, `ls -s uploaded`, `login --phone` | Gone (exit `2`) | Use `--on-conflict skip`, `fix`, `-s added` |
| [Pretty output](#one-shape-for-every-command) | `--json` was indented | Compact | Pipe it through `jq` |

## One shape for every command

1.x printed what each command had: `ls --json` an object with `folders` and `files`, `ls -a --json` an array, `upload --json` an object for one file and an array for several, and nothing but the error when a single file failed. 2.0 prints one compact object for every command, keys in this order:

```json
{"schema":2,"command":"ls","run":"3fa9c1d2","items":[…],"summary":{"path":"/Fotos","folders":1,"files":2,"bytes":40,"total":2}}
```

- `items`: what was listed or done, one per file, folder, link, label… (folders first in `ls`, then files).
- `summary`: counts and totals; what 1.x had beside the list (`path` in `ls`, `trash_size` in `trash`…) is here. `quota` and `capabilities` have only a summary; `quota`'s `softdeleted` is `trash`.
- `error`: only on failure, last.
- `dry_run`: on commands with `--dry-run`.

Items are written as they come: `ls -a --json` on 300,000 files takes 0.4 s and 124 MB, where 1.9 took 0.7 s and 458 MB. A run that is cancelled or crashes still closes the object, with its error; to follow a long run as it goes, read `--format jsonl`, whose lines are written one by one.

```sh
# 1.x                                  # 2.0
o2cloud ls --json | jq '.files[].id'   o2cloud ls --json | jq '.items[] | select(.kind=="file") | .ids[0]'
o2cloud ls -a --json | jq '.[].path'   o2cloud ls -a --json | jq '.items[].path'
o2cloud quota --json | jq .used        o2cloud quota --json | jq .summary.used
```

## Every command, both formats

`--format json` (alias `--json`) and `--format jsonl` (alias `--json-lines`) work with every command, `rm`, `mv`, `login` and `status` included, where 1.x refused `--json-lines` outside transfers. `--json` is now a global option: it can go anywhere on the line. `o2cloud capabilities --json` says the schema and the commands of the binary at hand.

## IDs, paths and actions

| 1.x | 2.0 |
|---|---|
| `id`, `parts` | `ids` (always a list; several for a file in parts) |
| `source`, `source_parts` (`cp`) | `source_ids` |
| `folder_id` (`trash restore`) | `folderid` |
| `folder: true` (`share`, `--delete` entries) | `kind: "folder"` (`target_kind` in `share`) |
| `kind` of a label | `label_kind` (`kind` is `label`) |
| `mediatype` (`trash`) | `type` |
| `deleted_ms`, `expires_ms` (`trash`) | gone: `deleted`, `expires` (ISO 8601) |
| `cloud` path (`download-dir`, `--delete` entries) | `path` |
| `cloud` object of a conflict | `existing` (`ids`, `size`, `modified`) |
| `path` where a file was saved (`download`, `download-dir`), `path` of `fix` | `local` (absolute) |
| `local` relative to the directory (`upload-dir`, `download-dir`) | `rel`; `local` is absolute |
| `foldername` (`shares`) | `name` |
| `skipped: true/false` | gone: `action` says it |
| `replaces` (dry run) | `replaced` |
| `files` and `folders` arrays (`ls`, `find`), `restored`/`deleted`/`not_deleted` arrays (`trash`) | `items`, with `kind` and `action` |

| 1.x `action` | 2.0 `action` |
|---|---|
| `differs` | `skipped`, `reason: "differs"` |
| `older` | `skipped`, `reason: "older"` |
| `empty` (or `empty: true`) | `skipped`, `reason: "empty"` |
| `skipped` (already there) | `skipped`, `reason: "same"` |
| dry run `upload`, `update`, `resume` | `uploaded`, `updated`, `resumed` |
| dry run `unchanged` | `skipped`, `reason: "same"` |
| dry run `download`, `resume` | `downloaded`, `resumed` |
| `--delete` dry run `delete` | `deleted` |
| `trash rm`'s `deleted` | `purged` |
| `mkdir`'s `created: true/false` | `created` / `exists`, one item per folder of the path |

A dry run is said once, in `dry_run: true` at the top, no longer in each entry.

## Errors

The run's error keeps its fields (`code`, `message`, `retryable`, `exit_code`, `run`) and adds `status` (the HTTP status O2 Cloud answered) and `sapi_code` (its code, such as `MED-1017`), `null` when there was none. It comes after the items: a run that fails halfway (exit 6) has every file's outcome and then the error, where 1.x had only the array. A single `upload` that fails has its item too. A failed file's `error` is an object of the same fields, without `exit_code` and `run`: read `error.message` where 1.x had the string. A mistake in the command line (an unknown option) is an `invalid` error in the asked format, exit 2, where 1.x printed only clap's text on stderr.

## Events

| 1.x | 2.0 |
|---|---|
| `start` (`schema: 1`) | `start` (`schema: 2`, `dry_run` when the command has it) |
| `file` | `item` |
| `summary`, then `error` if it failed | `end`, with `summary` and `error`; always the last line, also when the run failed before starting or was cancelled |
| `progress` with `local` or `name` | `progress` with `rel` (directory commands) or `local` |
| `retry` in four shapes (`code`, `error`, `status`…) | `retry`: `reason`, `attempt`, `wait_ms`, `status`, `sapi_code` |
| `waiting` with `code` | `waiting` with `sapi_code` |
| `zipping`, `zipped`, `zip_kept` (`path`) | `phase` with `phase: "zipping"`… (`local`) |

## Cancelling

Ctrl-C or SIGTERM now ends the run with `cancelled`: the JSON object (or the `end` event) is closed with that error, and the exit code is `130`. Answering no to a confirmation (`rm -r`, `trash rm`, `trash empty`, Quit at an upload conflict) is a cancel too: exit `130`, where 1.x exited `0` (with `aborted: true`) or `2`.

## Files at once

`upload-dir` and `download-dir` transfer 4 files at a time by default (2 in 1.x), and plain `upload` now has `-j` too (4 by default; it sent one after another). The items of `upload` come in the order the files end, not the order given: match them by `local`. `-j 1` gives back the old order and pace. `upload` still goes one by one when two files would have the same name in the cloud, and at a terminal when the folder already has one of their names (to ask about it).

## Where the session is

2.0 keeps the session's secrets in the system's keychain (macOS Keychain, Windows Credential Manager, the Secret Service on Linux) and the rest in `auth.json`; the first run moves a 1.x session there by itself. Where there is no keychain (a NAS, a server, a `--no-default-features` build) it all stays in `auth.json`, as before. `auth.json` alone is no longer the whole session: to copy one to another machine, log in with `O2CLOUD_KEYCHAIN=0`. Jobs run with no desktop (cron over SSH) on a computer where you also use `o2cloud` yourself may not be able to open the keychain: set `O2CLOUD_KEYCHAIN=0` for both, which keeps (and moves back) the session in `auth.json`. A 1.x binary can't read a session moved to the keychain. `status` says where it is (`stored`). New too: `config.toml` with defaults for `-j`, `--bwlimit` and `--on-conflict`, and `--profile` for several accounts (see the README).

## Removed

| 1.x | 2.0 |
|---|---|
| `upload --skip-existing` | `--on-conflict skip` |
| `download-dir --skip-existing` (did nothing since 1.0) | nothing: files already there are skipped |
| `fix-jpeg` | `fix` |
| `ls -s uploaded` | `ls -s added` |
| `login --phone` (did nothing since 1.0) | nothing: the number goes in the login window |

The three kinds of login stay: the login window (web), the advanced login that renews without SMS (app), and `--jsessionid`/`--validationkey` (a session of your own).

# Migrating from 0.x to 1.0

1.0 changes a few defaults so that the CLI is safer and easier to drive from scripts and apps. Most people only notice that uploading twice no longer makes copies. If you call `o2cloud` from a script or another program, read this page: it lists every change that can break something, and what to do about it.

## Summary

| Area | 0.x | 1.0 | What to do |
|---|---|---|---|
| [Exit codes](#exit-codes) | Every error exits with `1` | `2`–`7` by kind of error, `1` for anything else | Treat any non-zero code as an error, as before, or use the new codes |
| [Errors with `--json`](#errors-with---json) | Only `Error: …` on stderr | Also `{"error": {…}}` on stdout | Check the exit code before reading stdout as a result |
| [Session expired](#session-expired-and-the-login-window) | Opens the login window in the middle of any command | Opens it by itself only at a terminal; otherwise exit code `4` | Run `o2cloud login` when you get `4` |
| [Messages](#fewer-lines-on-stderr) | A line per file on stderr | A progress bar and a summary | `-v` for a line per file; `--json` for results |
| [`download-dir` and local files](#download-dir-skips-what-is-already-there) | Without `--skip-existing`, a local file already there was an error | Skipped if it has the same size; a cut download is resumed | Nothing; `--skip-existing` is still accepted |
| [A file already in the cloud](#files-already-in-the-cloud) | Uploaded again; O2 Cloud names it `name (1)` | Same size: skipped. Another size: a conflict (`--on-conflict`) | Add `--on-conflict duplicate` for the old behaviour, or handle exit code `5` |

What doesn't change:

- **JSON fields:** the fields 0.x prints with `--json` are still there, with the same meaning (`id`, `parts`, `skipped`, `action`…). 1.0 only adds fields.
- **File formats:** files uploaded in parts are still named `name.001`, `name.002`…
- **Settings and session:** they stay where they were, so no new login is needed.
- **Local files:** they are never overwritten.

## Exit codes

In 0.x every error exited with `1`. In 1.0 the code says what went wrong:

| Code | Meaning | `code` in JSON |
|---|---|---|
| `0` | Done | — |
| `1` | Anything else | `api_error`, `io`, `config`, … |
| `2` | A request it won't carry out as given: bad arguments, an ambiguous name, a change O2 Cloud doesn't allow | `invalid`, `ambiguous` |
| `3` | Not found | `not_found` |
| `4` | Not logged in, or the session expired | `not_logged_in`, `session_expired`, `auth_failed` |
| `5` | Conflict: something with that name is already there | `conflict` |
| `6` | Some files of a run failed; the rest were done | `partial_failure` |
| `7` | The network or O2 Cloud failed | `network`, `server_error`, `bad_response` |

**What to do:**

- If your script only checks for zero vs non-zero, nothing changes.
- If it checks for `1` specifically, check for non-zero instead.
- Codes `6` and `7` are worth retrying: run the same command again; what's already there is skipped.

## Errors with `--json`

The `Error: …` line on stderr is the same as in 0.x. With `--json`, 1.0 also prints the error to stdout, as one JSON value in place of the result:

```json
{ "error": { "code": "session_expired", "message": "Session expired: …", "retryable": false, "exit_code": 4, "run": "3fa9c1d2" } }
```

`upload-dir` and `download-dir` print their result (one entry per file) before saying that some files failed. In that case the error isn't printed to stdout as well, so stdout always holds a single JSON value.

**What to do:**

- Don't take whatever JSON is on stdout as a result. Check the exit code first.
- If you look for the words of a message, match the `code` field instead: messages can be reworded, codes won't change.

## Session expired and the login window

In 0.x, when the session had expired, any command opened the login window and waited for it. An app or a script had no way to know, except by spotting `→ Opening login window` on stderr.

In 1.0, the window only opens by itself for someone at a terminal (stdin is a terminal). Otherwise the command stops with exit code `4` and `Session expired: …`. The mobile-app login still renews itself silently, as before.

**What to do:**

- On exit code `4` (or `code` `session_expired` / `not_logged_in`), run `o2cloud login` when it suits you, then the command again.
- To keep the 0.x behaviour, set `O2CLOUD_LOGIN_WINDOW=1`.

## Files already in the cloud

In 0.x, `upload`, `upload-dir` and `upload-zip` without `--skip-existing` uploaded everything, and O2 Cloud kept both copies, naming the new one `name (1)`. Running a command twice doubled the files.

In 1.0:

- **The same name and size:** skipped, always. Running a command again carries on where it stopped.
- **The same name, another size:** a conflict, settled by `--on-conflict`:
  - `ask` (the default at a terminal): shows both copies' size and date, and asks. `upload-dir` asks everything before uploading anything.
  - `fail` (the default otherwise: scripts, apps, or messages sent to a file): doesn't upload it, and ends with exit code `5`.
  - `skip`: leaves the cloud's copy alone (`--skip-existing` does the same).
  - `overwrite`: replaces the cloud's copy. The old one goes to the trash, but only once the new one is up.
  - `duplicate`: the 0.x behaviour.

With `--json` and `fail`, each conflict has everything an app needs to ask its user:

```json
{
  "local": "photos/a.jpg", "name": "a.jpg", "folderid": 123, "size": 2400000,
  "modified": "2024-06-02T10:00:00Z", "action": "conflict", "skipped": true,
  "cloud": { "id": 456, "size": 2100000, "modified": "2024-05-01T09:30:00Z" }
}
```

A file in parts has `parts` (a list of IDs) instead of `id`.

**What to do:**

- **For the 0.x behaviour,** add `--on-conflict duplicate`.
- **In an app,** don't pass `--on-conflict` the first time. On exit code `5`, show the user each `conflict` entry ("you have a.jpg, 2.4 MB, 02/06/2024; the cloud has 2.1 MB, 01/05/2024: overwrite or skip?"). Then run it again with `--on-conflict overwrite` or `--on-conflict skip`. You can run it once per file for answers that differ.
- **In a script** that relied on `--skip-existing`, nothing changes.

## `download-dir` skips what is already there

In 0.x, `download-dir` without `--skip-existing` counted a local file that was already there as a failure (and never overwrote it). In 1.0 it always skips a local file with the same size, and resumes a cut download, as `--skip-existing` did. A local file with another size is still never overwritten: it's reported and counted as failed.

**What to do:** nothing; `--skip-existing` is still accepted. A script that expected the failures should look at the `skipped` entries instead.

## Fewer lines on stderr

0.x printed a line for every file of `upload-dir` and `download-dir` (`[12/300] 📄 …`, `= … skipped`, each part…). 1.0 shows a progress bar at a terminal, or a status line a minute when stderr goes to a file, plus warnings and the summary.

**What to do:** add `-v` to get the line per file again. Don't parse stderr for results: use `--json`. `-q` leaves only warnings and errors.

## Error messages end with the run's ID

`Error: …` lines now end with ` [run 3fa9c1d2]`, the ID of the run's log (see `debug-report` in the README). If you show or compare error messages, strip it, or use the JSON error's `code` and `message` (the message there has no ID; the ID is in `run`).

## For apps: `--json-lines`

Nothing to change, but worth knowing: instead of polling the size of the file being written, or reading what the CLI has read from the source, an app can pass `--json-lines` and read progress, each file's result (with the upload's `sha256`) and retries as they happen. See the README.

## New values in existing fields

1.0 adds values to fields that 0.x already printed. A program that rejects unknown values should accept these:

| Command | Field | New values |
|---|---|---|
| `upload-dir --json` | `action` | `conflict` |
| `upload-dir --dry-run --json` | `action` | `conflict` |
| `upload`, `upload-dir`, `download`, `download-dir` with `--json` | `ids` (new) | Always a list: the file's ID, or its parts' |
| `upload --json`, `upload-zip --json` | `action` (new) | `uploaded`, `skipped`, `updated`, `differs`, `conflict` |
| `download --json` | `action` (new) | `downloaded` |
