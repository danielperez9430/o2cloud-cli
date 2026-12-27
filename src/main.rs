mod api;
mod auth;
mod cache;
mod config;
mod error;
mod events;
mod filetype;
mod jpeg;
mod log;
mod ops;
mod output;
mod redact;
mod report;
mod secrets;
mod service;
mod settings;
mod testing;
mod throttle;
mod ui;
mod util;
mod webview;

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

use error::O2Error;

/// O2 Cloud CLI — access your O2 Cloud storage from the terminal.
///
/// O2 Cloud is the cloud storage service provided by Telefónica España,
/// powered by Synchronoss OneMediaHub.
#[derive(Parser)]
#[command(name = "o2cloud", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Commands,

    /// Show what the command does step by step (requests, retries, the
    /// decision for each file) on stderr, and keep it in the run log in
    /// full. Session keys never appear
    #[arg(long, global = true)]
    debug: bool,

    /// Show a line for each file (uploaded, skipped, each part…); by
    /// default long transfers show a progress bar and a summary
    #[arg(short, long, global = true)]
    verbose: bool,

    /// Show only warnings and errors
    #[arg(short, long, global = true, conflicts_with = "verbose")]
    quiet: bool,

    /// Output: human (text), json (one object for the run) or jsonl (one
    /// object per line as things happen: start, item, progress, retry,
    /// end). See docs/SCHEMA.md
    #[arg(long, global = true, value_enum, value_name = "FORMAT")]
    format: Option<output::Format>,

    /// The same as --format json
    #[arg(long, global = true, conflicts_with_all = ["format", "json_lines"])]
    json: bool,

    /// The same as --format jsonl
    #[arg(long, global = true, conflicts_with = "format")]
    json_lines: bool,

    /// Limit how fast uploads and downloads go, all of the run together
    /// (with -j, its transfers share it), as rsync does: in KiB a second,
    /// or with K, M or G (500K, 10M, 1.5M). Bytes, not bits: 10M is about
    /// 84 Mbit/s. At least 16K; 0 for no limit
    #[arg(long, global = true, value_name = "RATE", value_parser = throttle::parse_rate)]
    bwlimit: Option<u64>,

    /// Use another account: its own session and cache, and the options of
    /// its `[profiles.<NAME>]` in config.toml. Log in to it with
    /// `o2cloud --profile <NAME> login`
    #[arg(long, global = true, value_name = "NAME", env = "O2CLOUD_PROFILE")]
    profile: Option<String>,

    /// The cloud to use: o2 (O2 Cloud) or movistar (Movistar Cloud,
    /// experimental). By default, the one the session was made for (O2
    /// Cloud before any login), or `service` in config.toml. Log in to it
    /// with `o2cloud --service movistar login`; with --profile, each
    /// account keeps its own session
    #[arg(
        long,
        global = true,
        value_enum,
        value_name = "SERVICE",
        env = "O2CLOUD_SERVICE"
    )]
    service: Option<service::Service>,
}

/// Options shared by the upload commands.
#[derive(Args)]
struct UploadFlags {
    /// What to do when the target folder already has a file of that name
    /// with another size: ask (the default at a terminal), skip, overwrite
    /// (the old copy goes to the trash), fail (don't upload it and report
    /// it with exit code 5: the default without a terminal, e.g. for
    /// apps), or duplicate (upload everything anyway, as before 1.0: O2
    /// Cloud names the new one `name (1)`). A file there with the same
    /// name and size is always skipped, except with duplicate.
    #[arg(long, value_enum, value_name = "WHAT")]
    on_conflict: Option<ops::OnConflict>,

    /// Size in bytes above which a file is uploaded in parts, and of the
    /// parts (default: whole up to the server's 4 GiB limit, then parts
    /// just under it). For testing.
    #[arg(long, hide = true)]
    part_size: Option<u64>,
}

impl UploadFlags {
    fn options(&self, jobs: usize) -> ops::UploadOptions {
        use ops::OnConflict;
        let on_conflict = match self.on_conflict.or(settings::get().on_conflict) {
            Some(OnConflict::Ask) | None if ops::can_ask() => OnConflict::Ask,
            Some(OnConflict::Ask) | None => OnConflict::Fail,
            Some(policy) => policy,
        };
        // Given (--part-size, or the tests' O2CLOUD_PART_SIZE), files are
        // split from that size on; else whole up to O2 Cloud's limit.
        let given = self
            .part_size
            .or_else(ops::test_part_size)
            .map(|p| p.max(2));
        let part_size = given.unwrap_or(ops::DEFAULT_PART_SIZE);
        let whole_max = given.unwrap_or(ops::MAX_WHOLE_SIZE);
        ops::UploadOptions {
            skip_existing: on_conflict != OnConflict::Duplicate,
            on_conflict,
            jobs,
            part_size,
            whole_max,
            update: false,
            dry_run: false,
            trash_duplicates: false,
            not_these: Vec::new(),
        }
    }
}

/// What `trash` does. IDs are those `o2cloud trash` lists; as a folder
/// and a file can have the same ID, `folder:<id>` or `file:<id>` says which.
#[derive(Subcommand)]
enum TrashAction {
    /// List what is in the trash (the default)
    List,

    /// Bring folders and files back where they were (a folder with
    /// everything in it)
    Restore {
        /// IDs from `o2cloud trash` (or folder:<id>, file:<id>)
        #[arg(required = true, num_args = 1..)]
        ids: Vec<String>,
    },

    /// Delete for good folders and files in the trash (it can't be undone)
    Rm {
        /// IDs from `o2cloud trash` (or folder:<id>, file:<id>)
        #[arg(required = true, num_args = 1..)]
        ids: Vec<String>,

        /// Don't ask before deleting (needed without a terminal)
        #[arg(short = 'y', long)]
        yes: bool,
    },

    /// Delete for good everything in the trash (it can't be undone)
    Empty {
        /// Don't ask before emptying (needed without a terminal)
        #[arg(short = 'y', long)]
        yes: bool,
    },
}

/// What `labels` changes, as O2 Cloud's website does. A label is its ID
/// or its name; file IDs are those `o2cloud labels <label>` lists.
#[derive(Subcommand)]
enum LabelAction {
    /// Name a person, or rename one of the account's albums
    Rename {
        /// The label's ID or name
        label: String,
        /// Its new name
        name: String,
    },

    /// Join people face recognition took for different ones: their photos
    /// go to the one --into, and they go (only people; O2 has no way back)
    Merge {
        /// The people to join into the other, by ID or name
        #[arg(required = true, num_args = 1..)]
        labels: Vec<String>,
        /// The person they are, by ID or name
        #[arg(long)]
        into: String,
    },

    /// Add photos and videos to a label (put back what `remove` took out,
    /// or add to an album)
    Add {
        /// The label's ID or name
        label: String,
        /// The photos and videos to add (IDs as `ls --json` gives them)
        #[arg(required = true, num_args = 1..)]
        ids: Vec<u64>,
    },

    /// Take photos and videos out of a label; they stay in their folders
    Remove {
        /// The label's ID or name
        label: String,
        /// The photos and videos to take out of it
        #[arg(required = true, num_args = 1..)]
        ids: Vec<u64>,
    },

    /// Make one of a label's photos its cover
    Cover {
        /// The label's ID or name
        label: String,
        /// The photo or video
        id: u64,
    },
}

#[derive(Subcommand)]
enum Commands {
    /// Log in to O2 Cloud (opens a login window)
    Login {
        /// Log in without the login window, using the JSESSIONID cookie of
        /// a logged-in browser session (needs --validationkey too)
        #[arg(
            long,
            env = "O2CLOUD_JSESSIONID",
            hide_env_values = true,
            requires = "validationkey"
        )]
        jsessionid: Option<String>,

        /// The validationkey cookie of the same browser session (needs
        /// --jsessionid too)
        #[arg(
            long,
            env = "O2CLOUD_VALIDATIONKEY",
            hide_env_values = true,
            requires = "jsessionid"
        )]
        validationkey: Option<String>,

        /// Advanced: OAuth client id of the official mobile app, to log in
        /// with a session that renews without SMS. You must supply your own
        /// (needs --oauth-client-secret too). See the README.
        #[arg(
            long,
            env = "O2CLOUD_OAUTH_CLIENT_ID",
            hide = true,
            hide_env_values = true,
            requires = "oauth_client_secret"
        )]
        oauth_client_id: Option<String>,

        /// Advanced: OAuth client secret paired with --oauth-client-id.
        #[arg(
            long,
            env = "O2CLOUD_OAUTH_CLIENT_SECRET",
            hide = true,
            hide_env_values = true,
            requires = "oauth_client_id"
        )]
        oauth_client_secret: Option<String>,
    },

    /// Show current login status
    Status {},

    /// Log out (clear stored tokens)
    Logout,

    /// List files (default: root folder contents)
    Ls {
        /// Folder path or ID (e.g. /Photos/2024 or 12345678)
        path: Option<String>,

        /// Show every file under the folder (all folders by default), as a flat list
        #[arg(short = 'a', long)]
        all: bool,

        /// Tree view (hierarchical)
        #[arg(short = 't', long, conflicts_with_all = ["all", "limit"])]
        tree: bool,

        /// Sort files by name, size, date (when taken or created) or added
        /// (when added to the account, as the web's "added date"), from
        /// A, the smallest or the oldest: `-r` for the newest first
        #[arg(short = 's', long, value_enum, default_value_t = ops::SortKey::Name)]
        sort: ops::SortKey,

        /// Reverse the sort order
        #[arg(short = 'r', long)]
        reverse: bool,

        /// Long format: also show each file's date (when it was taken or
        /// created, else when it was uploaded; with `-s added`, when it was
        /// added; UTC)
        #[arg(short = 'l', long)]
        long: bool,

        /// Only show names matching this pattern (`*` and `?` wildcards,
        /// case-insensitive), e.g. '*.heic'
        #[arg(short = 'n', long = "name", value_name = "PATTERN")]
        pattern: Option<String>,

        /// Show at most N files
        #[arg(long, value_name = "N")]
        limit: Option<usize>,

        /// Only the files directly in the folder, without listing the
        /// whole account: much faster on a large one, but subfolders show
        /// no file count or size (null in JSON), and the root leaves out
        /// the photos and videos the phone app uploaded (see --no-folder)
        #[arg(long, conflicts_with_all = ["all", "tree"])]
        folder_only: bool,

        /// Only the files with no folder (photos and videos the phone app
        /// uploaded), which `ls` shows in the root. Lists the whole account
        #[arg(long, conflicts_with_all = ["path", "all", "tree", "folder_only"])]
        no_folder: bool,
    },

    /// Upload a file to O2 Cloud (files over 4 GB go up in parts,
    /// name.001, name.002, …, which `download name` joins again)
    Upload {
        /// Local files to upload. The last one can instead be the folder
        /// in the cloud to put them in, as a path starting with `/`
        /// (`upload a.jpg b.jpg /Photos/2024`), like --folder
        #[arg(required = true, num_args = 1..)]
        paths: Vec<String>,

        /// Target folder: its ID or path, e.g. /Photos/2024 (omit for the
        /// root)
        #[arg(short, long, visible_alias = "dest")]
        folder: Option<String>,

        #[command(flatten)]
        upload: UploadFlags,

        /// Files uploaded at the same time (one at a time when two would
        /// have the same name in the cloud, or at a terminal when the
        /// folder already has one of their names) [default: 4, or `jobs`
        /// in config.toml]
        #[arg(short, long, value_parser = clap::value_parser!(u16).range(1..=8))]
        jobs: Option<u16>,
    },

    /// Upload a directory recursively
    UploadDir {
        /// Local directory path
        path: String,

        /// Target folder: its ID or path, e.g. /Photos/2024 (omit for the
        /// root)
        #[arg(short, long, visible_alias = "dest")]
        folder: Option<String>,

        #[command(flatten)]
        upload: UploadFlags,

        /// Files uploaded at the same time [default: 4, or `jobs` in
        /// config.toml]
        #[arg(short, long, value_parser = clap::value_parser!(u16).range(1..=8))]
        jobs: Option<u16>,

        /// Only upload files with these extensions (comma-separated or
        /// repeated, any case, with or without the dot), e.g.
        /// --ext jpg,mp4 or --ext tar.gz. Subfolders with no such file
        /// aren't created
        #[arg(long, value_delimiter = ',', value_name = "EXT")]
        ext: Vec<String>,

        /// Also upload files that changed locally (another size, or a
        /// newer modification date than in the cloud) and move the cloud's
        /// old copy to the trash; a file older locally is left alone.
        /// With it, --on-conflict doesn't apply
        #[arg(long)]
        update: bool,

        /// With --update: also move to O2 Cloud's trash what the cloud
        /// folder has and the local directory no longer has (files and
        /// folders, only inside the uploaded folder), so the cloud mirrors
        /// it. Hidden and system files are never deleted. Check first with
        /// --dry-run -v
        #[arg(long, requires = "update", conflicts_with = "ext")]
        delete: bool,

        /// The most files and folders --delete may move to the trash in
        /// one run (default 1000; without it, also no more than half the
        /// cloud folder's files): a safeguard against mirroring the wrong
        /// directory. Over it, nothing is done
        #[arg(long, value_name = "N", requires = "delete")]
        delete_max: Option<usize>,

        /// Only say what would be uploaded, updated or deleted; nothing is
        /// created, uploaded or moved to the trash
        #[arg(long)]
        dry_run: bool,
    },

    /// Zip a directory and upload the zip (a large one, over 4 GB, in
    /// several zips, name.001.zip, name.002.zip, …, each deleted from here
    /// once it is up)
    UploadZip {
        /// Local directory path
        path: String,

        /// Target folder: its ID or path, e.g. /Photos/2024 (omit for the
        /// root)
        #[arg(short, long, visible_alias = "dest")]
        folder: Option<String>,

        #[command(flatten)]
        upload: UploadFlags,

        /// Delete the zip kept from a failed upload of this directory
        /// (it's kept so the next run carries on with it), and upload
        /// nothing
        #[arg(long)]
        discard: bool,

        /// Make one zip however large the directory is (it goes up in
        /// parts over 4 GB): the disk needs room for all of it
        #[arg(long, conflicts_with = "discard")]
        single: bool,
    },

    /// Delete a file or folder (move to trash)
    Rm {
        /// Files or folders: IDs or paths (e.g. 1234567890 /Photos/a.jpg);
        /// file:<id> or folder:<id> when a file and a folder share an ID
        #[arg(required = true, num_args = 1..)]
        targets: Vec<String>,

        /// Recursive: delete folder and all its contents
        #[arg(short, long)]
        recursive: bool,

        /// Skip the confirmation prompt for recursive deletes
        #[arg(short = 'y', long)]
        yes: bool,
    },

    /// Search files and folders by name
    Find {
        /// Text the name contains (any case). Optional with a filter
        query: Option<String>,

        /// Only names matching this pattern (`*` and `?` wildcards, any
        /// case), e.g. 'IMG_*.heic'
        #[arg(short = 'n', long = "name", value_name = "PATTERN")]
        pattern: Option<String>,

        /// Only these kinds (comma-separated or repeated): folder, photo,
        /// video, music, document. Files go by their extension
        #[arg(
            short = 't',
            long = "type",
            value_enum,
            value_delimiter = ',',
            value_name = "TYPE"
        )]
        types: Vec<ops::FindType>,

        /// Only files of at least this size: bytes, or 500K, 10M, 2G
        #[arg(long, value_name = "SIZE", value_parser = ops::parse_size)]
        min_size: Option<u64>,

        /// Only files of at most this size: bytes, or 500K, 10M, 2G
        #[arg(long, value_name = "SIZE", value_parser = ops::parse_size)]
        max_size: Option<u64>,

        /// Only files taken or created (else uploaded) from this date on:
        /// YYYY, YYYY-MM or YYYY-MM-DD (UTC)
        #[arg(long, value_name = "DATE", value_parser = ops::parse_date_from)]
        after: Option<u64>,

        /// Only files taken or created (else uploaded) before the end of
        /// this date: `--before 2024` is up to New Year's Eve 2024
        #[arg(long, value_name = "DATE", value_parser = ops::parse_date_until)]
        before: Option<u64>,

        /// Only files added to the account from this date on
        #[arg(long, value_name = "DATE", value_parser = ops::parse_date_from)]
        added_after: Option<u64>,

        /// Only files added to the account up to the end of this date
        #[arg(long, value_name = "DATE", value_parser = ops::parse_date_until)]
        added_before: Option<u64>,

        /// Only under this folder (path or ID)
        #[arg(long = "in", value_name = "FOLDER")]
        within: Option<String>,

        /// Sort files by name, size, date or added (as `ls`)
        #[arg(short = 's', long, value_enum, default_value_t = ops::SortKey::Name)]
        sort: ops::SortKey,

        /// Reverse the sort order
        #[arg(short = 'r', long)]
        reverse: bool,

        /// Also show each file's date
        #[arg(short = 'l', long)]
        long: bool,

        /// Show at most N files (folders are all shown)
        #[arg(long, value_name = "N")]
        limit: Option<usize>,
    },

    /// How much each folder holds (files, size, subfolders), biggest
    /// first, and how many folders the account has of the 10,000 O2 Cloud
    /// allows (the trash counts)
    Du {
        /// Folder path or ID (the whole account by default)
        path: Option<String>,

        /// Levels of subfolders to show (0: only the total)
        #[arg(short = 'd', long, default_value_t = 1, value_name = "N")]
        depth: usize,
    },

    /// Print a shell completion script, e.g.
    /// `o2cloud completions zsh > ~/.zfunc/_o2cloud`
    Completions {
        /// The shell
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },

    /// Create a public link to a file or folder and print its URL
    Share {
        /// File/folder ID (or file:<id>, folder:<id>), path (e.g. /docs or
        /// /docs/a.txt), or unique file name
        target: String,
    },

    /// List public links: to folders, and to files
    Shares {},

    /// Remove the public link of a folder, or any link by its ID
    Unshare {
        /// A link ID from `o2cloud shares` (to a folder or to files), else a
        /// folder ID or path; link:<id> is only a link (it fails if there is
        /// none), folder:<id> only a folder
        target: String,
    },

    /// Move a file or folder into another folder
    Mv {
        /// File/folder ID (or file:<id>, folder:<id>), path (e.g. /docs/a.txt
        /// or /docs), or unique file name
        source: String,

        /// Destination folder ID (or folder:<id>) or path (e.g. /archive)
        destination: String,
    },

    /// Copy a file, or with -r a folder, into a folder, on the server
    /// (nothing is downloaded)
    Cp {
        /// File ID (or file:<id>), path (e.g. /docs/a.txt), or unique file
        /// name; with -r also a folder ID (or folder:<id>) or path
        source: String,

        /// Destination folder ID (or folder:<id>) or path (e.g. /archive)
        destination: String,

        /// Name for the copy (default: the same name)
        #[arg(short, long)]
        name: Option<String>,

        /// Copy a folder, with everything in it
        #[arg(short, long)]
        recursive: bool,

        /// Files copied at the same time, with -r [default: 4, or `jobs`
        /// in config.toml]
        #[arg(short, long, value_parser = clap::value_parser!(u16).range(1..=8))]
        jobs: Option<u16>,
    },

    /// Rename a file or folder
    Rename {
        /// File/folder ID (or file:<id>, folder:<id>), path (e.g. /docs/a.txt
        /// or /docs), or unique file name
        target: String,

        /// New name (just the name, not a path)
        new_name: String,
    },

    /// Create a folder
    Mkdir {
        /// Folder path (e.g. /Photos/2024)
        path: String,

        /// Create missing parent folders too, and don't fail if the folder exists
        #[arg(short, long)]
        parents: bool,
    },

    /// Find files whose extension doesn't match what they are (photos,
    /// videos, audio and PDFs: a WebP or HEIC photo named .jpg, a MOV video
    /// named .mp4, an M4A named .mp3), which the computer opens with the
    /// wrong program or not at all and O2 Cloud may reject, and JPEGs whose
    /// colour profile O2 Cloud can't read (upload fails with MED-1000), and
    /// files and folders whose names O2 Cloud changes (the quotes around
    /// them, a final dot), so upload-dir never finds them again; with
    /// --apply, rename the first to the right extension, repair the second
    /// and rename the third to the name O2 Cloud keeps, without touching
    /// their contents. Works on local files only; no login needed
    #[command(name = "fix")]
    Fix {
        /// Files or folders to check (folders are searched recursively)
        #[arg(required = true)]
        paths: Vec<String>,

        /// Rename and repair the files in place (keeping their dates);
        /// without it, only list them
        #[arg(long)]
        apply: bool,
    },

    /// Make a report to attach to a bug report: version, system, settings
    /// (no keys), and the logs of the last runs, with file and folder
    /// names replaced. Nothing is sent anywhere
    DebugReport {
        /// Where to write it (default: o2cloud-report-<run>.zip here)
        #[arg(short, long)]
        output: Option<PathBuf>,

        /// Print the report as text instead of writing a zip
        #[arg(long)]
        stdout: bool,

        /// Keep file and folder names as they are
        #[arg(long)]
        include_names: bool,
    },

    /// List the albums and what O2 Cloud groups by itself (moments, places,
    /// and people once face recognition is on: see `faces`); with
    /// a label's ID or name, its photos and videos
    #[command(args_conflicts_with_subcommands = true)]
    Labels {
        #[command(subcommand)]
        action: Option<LabelAction>,

        /// A label's ID or name, to list its photos and videos
        label: Option<String>,

        /// Which labels to list
        #[arg(long, value_enum, default_value_t = ops::LabelKind::All)]
        kind: ops::LabelKind,
    },

    /// List the account's photos, videos, music or documents, wherever
    /// they are
    Media {
        /// Which kind of files
        #[arg(value_enum)]
        kind: ops::MediaKind,
    },

    /// Show the thumbnails of the files with these IDs (as `ls --json`
    /// gives them): a small one for lists and a large one to look at,
    /// for photos, videos and PDFs. For apps showing a folder a page at a
    /// time
    Thumbnails {
        /// File IDs (up to thousands; IDs that don't exist are left out)
        #[arg(required = true, num_args = 1..)]
        ids: Vec<u64>,
    },

    /// What this version of the CLI can do, for apps: its commands, output
    /// formats and schema version (use it with --format json)
    Capabilities,

    /// What is in O2 Cloud's trash; restore it, delete it for good, or
    /// empty the trash. Folders in the trash still count toward the
    /// account's folder limit (FOL-1035) until deleted for good
    Trash {
        #[command(subcommand)]
        action: Option<TrashAction>,
    },

    /// Show storage used, free and in the trash
    Quota {},

    /// Face recognition, which groups the photos by person (people in
    /// `labels --kind people`): whether it is on, and `on` or `off` to
    /// change it, as in the website's settings. Turning it off deletes the
    /// people it found and their names
    Faces {
        #[arg(value_enum)]
        action: Option<ops::FacesAction>,
        /// Turn it off without asking (required without a terminal)
        #[arg(short, long)]
        yes: bool,
    },

    /// Download a folder and everything in it (or with `/`, the whole
    /// account) into a local folder; files uploaded in parts are joined
    DownloadDir {
        /// Folder ID or path (e.g. /Photos), or / for the whole account
        #[arg(required_unless_present = "label")]
        target: Option<String>,

        /// Download a label instead of a folder: a moment, a place, a person
        /// or an album (its ID or name, see `o2cloud labels`), into a folder
        /// of its name
        #[arg(long, conflicts_with = "target", value_name = "LABEL")]
        label: Option<String>,

        /// Local folder to download into (default: the current one; needed
        /// for /)
        #[arg(short, long)]
        output: Option<String>,

        /// Files downloaded at the same time [default: 4, or `jobs` in
        /// config.toml]
        #[arg(short, long, value_parser = clap::value_parser!(u16).range(1..=8))]
        jobs: Option<u16>,

        /// Only files with these extensions (comma-separated or repeated,
        /// any case, with or without the dot), e.g. --ext jpg,mp4
        #[arg(long, value_delimiter = ',', value_name = "EXT")]
        ext: Vec<String>,

        /// Also download files that changed in the cloud: a local file of
        /// another size, or older than the cloud's, is replaced by it; one
        /// newer here is left alone
        #[arg(long, conflicts_with = "label")]
        update: bool,

        /// With --update: also move aside what the local folder has and
        /// the cloud folder no longer has (into .o2cloud-trash inside it,
        /// where it can be taken back), so the local folder mirrors the
        /// cloud. Hidden and system files are never touched. Check first
        /// with --dry-run -v
        #[arg(long, requires = "update", conflicts_with = "ext")]
        delete: bool,

        /// The most files --delete may move aside in one run (default
        /// 1000; without it, also no more than half the local folder's
        /// files): a safeguard against mirroring into the wrong folder.
        /// Over it, nothing is done
        #[arg(long, value_name = "N", requires = "delete")]
        delete_max: Option<usize>,

        /// Only say what would be downloaded, updated or moved aside
        #[arg(long)]
        dry_run: bool,
    },

    /// Download a file from O2 Cloud
    Download {
        /// Media ID (shown in `o2cloud ls`, or file:<id>), file path (e.g.
        /// /docs/a.txt), or file name if it is unique
        target: String,

        /// Where to save it: a file path, or a folder that exists to save
        /// it there under its name (default: the current folder)
        #[arg(short, long)]
        output: Option<String>,
    },
}

/// Load stored credentials and an API client. If the session has
/// expired, sessions from the old login are renewed silently with their
/// stored token; otherwise (or if that fails) the login window opens.
async fn require_client_and_auth() -> Result<(api::O2Client, config::AuthConfig), O2Error> {
    let auth = config::load_auth()?;
    let client = api::O2Client::new(&auth.device_id)?;

    let kind = if auth.sapi_auth_header().is_some() {
        "app"
    } else {
        "web"
    };
    if client.check_session(&auth).await? {
        log::info(
            "auth",
            "session valid",
            serde_json::json!({ "login": kind }),
        );
        return Ok((client, auth));
    }
    log::info(
        "auth",
        "session expired",
        serde_json::json!({ "login": kind }),
    );

    if auth.sapi_auth_header().is_some() {
        // Several runs started together renew it once: the others wait
        // here, then use the session the first one saved.
        let _lock = config::AuthLock::acquire();
        if let Ok(latest) = config::load_auth() {
            if latest.jsessionid != auth.jsessionid {
                let client = api::O2Client::new(&latest.device_id)?;
                if client.check_session(&latest).await? {
                    log::info("auth", "renewed by another run", serde_json::Value::Null);
                    return Ok((client, latest));
                }
            }
        }
        eprintln!("→ Session expired, trying silent re-login...");
        match client.silent_login(&auth).await {
            Ok(login_resp) => {
                // Renewal gives a fresh JSESSIONID + validationkey. The
                // renewal token itself does not rotate (see the native
                // flow: it returns the same `access_token`), so if the
                // response omits it, keep the one we already have rather
                // than overwrite it with an empty string — losing it
                // would leave the session unrenewable until the next SMS
                // login. Same for the encryption token.
                let access_token = if login_resp.access_token.is_empty() {
                    auth.access_token.clone()
                } else {
                    login_resp.access_token
                };
                let encryption_token = if login_resp.encryption_token.is_empty() {
                    auth.encryption_token.clone()
                } else {
                    login_resp.encryption_token
                };
                let new_auth = config::AuthConfig {
                    validationkey: login_resp.validationkey,
                    jsessionid: login_resp.jsessionid,
                    access_token,
                    encryption_token,
                    msisdn: auth.msisdn.clone(),
                    platform: auth.platform.clone(),
                    device_id: client.device_id().to_string(),
                    logged_in_at: config::now_unix(),
                    oauth_client: auth.oauth_client.clone(),
                    service: auth.service,
                };
                if let Err(e) = config::save_auth(&new_auth) {
                    eprintln!("Failed to save refreshed auth: {}", e);
                }
                eprintln!("✓ Session refreshed silently");
                log::info("auth", "renewed silently", serde_json::Value::Null);
                return Ok((client, new_auth));
            }
            Err(e) => {
                eprintln!(
                    "→ Silent re-login failed ({})",
                    redact::text(&e.to_string())
                );
                log::warn(
                    "auth",
                    "silent renewal failed",
                    serde_json::json!({ "error": e.to_string() }),
                );
                // The network or the server failed, not the token: the
                // session can still be renewed later, so no new login.
                if e.retryable() {
                    return Err(e);
                }
            }
        }
    } else {
        eprintln!("→ Session expired");
    }

    // The login window only opens by itself for someone at a terminal:
    // a script or an app gets "Session expired" (exit 4) and logs in with
    // `o2cloud login` when it chooses. O2CLOUD_LOGIN_WINDOW=1 opens it
    // anyway.
    if !interactive() {
        log::info(
            "auth",
            "no terminal: not opening the login window",
            serde_json::Value::Null,
        );
        return Err(O2Error::SessionExpired);
    }
    log::info("auth", "opening the login window", serde_json::Value::Null);
    let new_auth = login_like(&auth).await?;
    eprintln!("✓ Re-login successful");
    let new_client = api::O2Client::new(&new_auth.device_id)?;
    Ok((new_client, new_auth))
}

/// Take the destination off `upload`'s arguments: the last one, if there
/// are several and it's a cloud path (starts with `/`) rather than a local
/// file.
fn split_destination(paths: &mut Vec<String>) -> Option<String> {
    match paths.last() {
        Some(last)
            if paths.len() > 1
                && last.starts_with('/')
                && !std::path::Path::new(last).is_file() =>
        {
            paths.pop()
        }
        _ => None,
    }
}

/// Whether someone at a terminal runs the CLI (stdin is one), or
/// `O2CLOUD_LOGIN_WINDOW=1` says to behave as if so.
fn interactive() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal() || std::env::var("O2CLOUD_LOGIN_WINDOW").is_ok_and(|v| v == "1")
}

/// Log in again the way `old` was logged in: a session from the mobile-app
/// login (which renews without SMS) gets that login again, with the OAuth
/// client from the environment or the one stored with it. Without one it
/// says so and falls back to the web login.
async fn login_like(old: &config::AuthConfig) -> Result<config::AuthConfig, O2Error> {
    let was_app_login = old.oauth_client.is_some() || old.platform == "ios";
    if !was_app_login {
        // Logging in with browser cookies gives the same kind of session;
        // for an app session it would give a web one, so it isn't offered.
        eprintln!(
            "  (without a login window, run `o2cloud login --jsessionid ... \
             --validationkey ...` instead)"
        );
        return crate::auth::login().await;
    }
    match config::OAuthClient::from_env().or_else(|| old.oauth_client.clone()) {
        Some(c) => crate::auth::login_native(&c.id, &c.secret).await,
        None => {
            eprintln!(
                "⚠ This session came from the mobile-app login, but its OAuth client isn't \
                 stored or set (O2CLOUD_OAUTH_CLIENT_ID / O2CLOUD_OAUTH_CLIENT_SECRET), so \
                 this is the web login: its sessions end after a while without use."
            );
            crate::auth::login().await
        }
    }
}

async fn run(cli: Cli) -> Result<(), O2Error> {
    // Test runs only: a panic on another thread, as a blocking task's.
    if testing::active() && std::env::var("O2CLOUD_TEST_PANIC").is_ok_and(|v| v == "thread") {
        let _ = std::thread::spawn(|| panic!("test panic off the main thread")).join();
    }
    config::set_profile(cli.profile.clone().filter(|p| !p.is_empty()))?;
    settings::load(config::profile().as_deref())?;
    if let Some(chosen) = cli.service.or(settings::get().service) {
        service::choose(chosen);
    }
    if let Some(rate) = cli.bwlimit.or(settings::get().bwlimit) {
        throttle::set(rate);
    }
    // Whether the output is for a program: commands print JSON then, and
    // their text only to stderr.
    let json = output::machine();
    match cli.command {
        Commands::Login {
            jsessionid,
            validationkey,
            oauth_client_id,
            oauth_client_secret,
        } => {
            // With no service chosen, the login is to the stored session's
            // service, as for every other command (`--service`'s help).
            if service::chosen().is_none() {
                if let Ok(old) = config::load_auth() {
                    service::choose(old.service);
                }
            }
            let config = match (
                oauth_client_id,
                oauth_client_secret,
                jsessionid,
                validationkey,
            ) {
                (Some(client_id), Some(client_secret), _, _) => {
                    auth::login_native(&client_id, &client_secret).await?
                }
                (_, _, Some(jsessionid), Some(validationkey)) => {
                    auth::login_manual(&jsessionid, &validationkey).await?
                }
                // Same kind of login as the stored session, if any.
                _ => match config::load_auth() {
                    Ok(old) => login_like(&old).await?,
                    Err(_) => auth::login().await?,
                },
            };
            if json {
                output::item(&account_item(&config, Some("logged_in")));
            } else if config.msisdn.is_empty() {
                println!("Logged in");
            } else {
                println!("Logged in as +34 {}", config.msisdn);
            }
        }

        Commands::Status {} => match config::load_auth() {
            Ok(cfg) => {
                // Check the session against the server, without renewing it.
                let mut storage = None;
                // The state for `--json`, and how to word it for people.
                let (state, session) = match api::O2Client::new(&cfg.device_id) {
                    Ok(client) => match client.is_session_valid(&cfg).await {
                        Ok(true) => {
                            storage = client.storage_space(&cfg).await.ok();
                            ("active", "active".to_string())
                        }
                        Ok(false) if cfg.sapi_auth_header().is_some() => (
                            "expired",
                            "expired (the next command renews it silently)".to_string(),
                        ),
                        Ok(false) => (
                            "expired",
                            "expired (log in again with `o2cloud login`)".to_string(),
                        ),
                        Err(e) => (
                            "unknown",
                            format!(
                                "unknown — couldn't reach {} ({e})",
                                service::current().name()
                            ),
                        ),
                    },
                    Err(e) => ("unknown", format!("unknown ({e})")),
                };
                if json {
                    let mut item = account_item(&cfg, None);
                    item["session"] = state.into();
                    output::item(&item);
                    output::summary(serde_json::json!({ "storage": storage.map(ops::space_json) }));
                    return Ok(());
                }
                println!("✓ Logged in");
                if !cfg.msisdn.is_empty() {
                    println!("  Phone: +34 {}", cfg.msisdn);
                }
                if cfg.logged_in_at > 0 {
                    println!("  Since: {}", util::format_unix_utc(cfg.logged_in_at));
                }
                println!("  Session: {}", session);
                if !cfg.service.is_o2() {
                    println!("  Service: {}", cfg.service.name());
                }
                if let Some(p) = config::profile() {
                    println!("  Profile: {}", p);
                }
                match config::stored_in() {
                    Some("keychain") => println!("  Kept in: the system's keychain"),
                    Some(_) => println!(
                        "  Kept in: {}",
                        config::config_dir()
                            .map(|d| d.join("auth.json").display().to_string())
                            .unwrap_or_else(|_| "auth.json".into())
                    ),
                    None => {}
                }
                if cfg.sapi_auth_header().is_some() {
                    println!("  Login: app (the session renews itself without SMS)");
                } else {
                    println!("  Login: web (the session ends after a while without use)");
                }
                if let Some(space) = storage {
                    if space.nolimit {
                        println!("  Storage: {} used", util::format_size(space.used));
                    } else {
                        println!(
                            "  Storage: {} of {} used",
                            util::format_size(space.used),
                            util::format_size(space.quota)
                        );
                    }
                }
            }
            // No session: that is the answer. Anything else (a locked
            // keychain, a damaged file, another service's session) is an
            // error, not "logged out": logging in again wouldn't be the fix.
            Err(O2Error::NotLoggedIn) if json => {
                output::item(&serde_json::json!({ "kind": "account", "logged_in": false }));
            }
            Err(O2Error::NotLoggedIn) => {
                println!(
                    "✗ Not logged in. Run `{}` to authenticate.",
                    error::login_command()
                );
            }
            Err(e) => return Err(e),
        },

        Commands::DebugReport {
            output,
            stdout,
            include_names,
        } => report::debug_report(output, stdout, include_names)?,

        Commands::Logout => {
            // `--service movistar logout` with an O2 Cloud session: not
            // that session's service, so it stays. (A session that can't
            // be read for another reason is still removed.)
            if service::chosen().is_some() {
                if let Err(e @ O2Error::Auth(_)) = config::load_auth() {
                    return Err(e);
                }
            }
            config::clear_auth()?;
            // The run logs name the account's files too.
            if let Some(dir) = log::dir() {
                let _ = std::fs::remove_dir_all(dir);
            }
            // The cache lists the account's file names.
            if let Err(e) = cache::clear() {
                eprintln!("Failed to remove the file cache: {}", e);
            }
            if json {
                output::item(&serde_json::json!({ "kind": "account", "action": "logged_out" }));
            } else {
                println!("✓ Logged out — tokens removed");
            }
        }

        Commands::Ls {
            path,
            all,
            tree,
            sort,
            reverse,
            long,
            pattern,
            limit,
            folder_only,
            no_folder,
        } => {
            if tree && json {
                return Err(O2Error::Invalid(
                    "--tree is for people; use -a for every file with its path".into(),
                ));
            }
            let (client, auth) = require_client_and_auth().await?;
            let opts = ops::ListOptions {
                all,
                tree,
                folder_only,
                no_folder,
                sort,
                reverse,
                long,
                pattern,
                limit,
                json,
            };
            ops::list_folder(&client, &auth, path, &opts).await?;
        }

        Commands::UploadDir {
            path,
            folder,
            upload,
            jobs,
            ext,
            update,
            delete,
            delete_max,
            dry_run,
        } => {
            let local_path = PathBuf::from(&path);
            if !local_path.is_dir() {
                return Err(O2Error::Invalid(format!("not a directory: {}", path)));
            }
            let extensions = ops::normalize_extensions(&ext);
            if !ext.is_empty() && extensions.is_empty() {
                return Err(O2Error::Invalid(
                    "--ext needs at least one extension".into(),
                ));
            }
            let (client, auth) = require_client_and_auth().await?;
            let folder = ops::folder_arg(&client, &auth, folder.as_deref()).await?;
            ops::upload_dir(
                &client,
                &auth,
                &local_path,
                folder,
                &{
                    let base = upload.options(jobs_or_default(jobs));
                    ops::UploadOptions {
                        skip_existing: base.skip_existing || update,
                        update,
                        dry_run,
                        ..base
                    }
                },
                &extensions,
                delete.then(|| {
                    (
                        delete_max.unwrap_or(ops::DEFAULT_DELETE_MAX),
                        delete_max.is_some(),
                    )
                }),
            )
            .await?;
        }

        Commands::UploadZip {
            path,
            folder,
            upload,
            discard,
            single,
        } => {
            let local_path = PathBuf::from(&path);
            if discard {
                let gone = ops::discard_zip(&local_path)?;
                if json {
                    if let Some(size) = gone {
                        // The zip kept for this directory.
                        output::item(&serde_json::json!({
                            "kind": "file",
                            "action": "deleted",
                            "local": std::path::absolute(&local_path)
                                .unwrap_or_default()
                                .display()
                                .to_string(),
                            "size": size,
                        }));
                    }
                    output::summary(serde_json::json!({ "discarded": gone.is_some() }));
                } else if let Some(size) = gone {
                    println!(
                        "✓ Deleted the zip kept for {} ({})",
                        path,
                        util::format_size(size)
                    );
                } else {
                    println!("No zip is kept for {}", path);
                }
                return Ok(());
            }
            if !local_path.is_dir() {
                return Err(O2Error::Invalid(format!("not a directory: {}", path)));
            }
            let (client, auth) = require_client_and_auth().await?;
            let folder = ops::folder_arg(&client, &auth, folder.as_deref()).await?;
            let opts = upload.options(1);
            let prepared = match ops::prepare_zip(&local_path, single, &opts).await? {
                ops::Prepared::One(zip) => zip,
                ops::Prepared::Volumes(volumes) => {
                    return ops::upload_zip_volumes(
                        &local_path,
                        volumes,
                        folder,
                        &opts,
                        json,
                        require_client_and_auth,
                    )
                    .await;
                }
            };
            // Zipping can take long enough for the session to lapse: it's
            // checked (and renewed, if it can be) before the upload.
            let (client, auth) = if prepared.built {
                match require_client_and_auth().await {
                    Ok(session) => session,
                    Err(e) => {
                        prepared.say_kept();
                        return Err(e);
                    }
                }
            } else {
                (client, auth)
            };
            ops::upload_prepared_zip(&client, &auth, prepared, folder, &opts, json).await?;
        }

        Commands::Rm {
            targets,
            recursive,
            yes,
        } => {
            let (client, auth) = require_client_and_auth().await?;
            // The folder list once for all; each target in turn, going on
            // past one that fails.
            let folders = client.get_all_folders(&auth).await?;
            let mut first_error = None;
            let (mut deleted, mut failed) = (0, 0);
            for target in &targets {
                match ops::delete_target(&client, &auth, target, recursive, yes, &folders).await {
                    // A folder only partly moved to the trash: a failure,
                    // with what was done.
                    Ok(item) if item["action"] == "failed" => {
                        output::item(&item);
                        failed += 1;
                        let message = format!(
                            "{}: {} file(s) and {} folder(s) went to the trash before it \
                             failed ({})",
                            target,
                            item["trashed"]["files"],
                            item["trashed"]["folders"],
                            item["error"]["message"].as_str().unwrap_or("?")
                        );
                        crate::warn!("  ⚠ {}", redact::text(&message));
                        first_error.get_or_insert(O2Error::Partial(message));
                    }
                    Ok(item) => {
                        output::item(&item);
                        deleted += 1;
                    }
                    Err(e) => {
                        if matches!(e, O2Error::SessionExpired | O2Error::Cancelled) {
                            return Err(e);
                        }
                        if targets.len() > 1 {
                            crate::warn!("  ⚠ {}: {}", target, redact::text(&e.to_string()));
                        }
                        // What it is isn't known: it wasn't found, or failed.
                        output::item(&serde_json::json!({
                            "kind": null, "action": "failed", "target": target,
                            "error": e.item_json(),
                        }));
                        failed += 1;
                        first_error.get_or_insert(e);
                    }
                }
                output::summary(serde_json::json!({
                    "deleted": deleted, "failed": failed,
                }));
            }
            match first_error {
                // None deleted: what went wrong, as it is.
                Some(e) if failed == targets.len() => return Err(e),
                Some(_) => {
                    return Err(O2Error::Partial(format!(
                        "{} of {} could not be deleted",
                        failed,
                        targets.len()
                    )))
                }
                None => {}
            }
        }

        Commands::Upload {
            mut paths,
            folder,
            upload,
            jobs,
        } => {
            let destination = split_destination(&mut paths);
            if destination.is_some() && folder.is_some() {
                return Err(O2Error::Invalid(
                    "give the destination once: as the last argument or with --folder".into(),
                ));
            }
            let files: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
            for (file, given) in files.iter().zip(&paths) {
                if file.is_dir() {
                    return Err(O2Error::Invalid(format!(
                        "{} is a folder: use `o2cloud upload-dir` (or `upload-zip`)",
                        given
                    )));
                }
                if !file.exists() {
                    return Err(O2Error::NotFound(format!("file not found: {}", given)));
                }
            }
            let (client, auth) = require_client_and_auth().await?;
            let given = destination.is_some();
            let folder = ops::folder_arg(&client, &auth, destination.or(folder).as_deref())
                .await
                .map_err(|e| match e {
                    // Say why it was looked up in the cloud.
                    O2Error::NotFound(msg) if given => O2Error::NotFound(format!(
                        "{} (the last argument starts with `/`, so it was taken as the folder \
                         in the cloud to upload to; it must exist)",
                        msg
                    )),
                    e => e,
                })?;
            ops::upload_files(
                &client,
                &auth,
                &files,
                folder,
                &upload.options(jobs_or_default(jobs)),
                json,
            )
            .await?;
        }

        Commands::Find {
            query,
            pattern,
            types,
            min_size,
            max_size,
            after,
            before,
            added_after,
            added_before,
            within,
            sort,
            reverse,
            long,
            limit,
        } => {
            let opts = ops::FindOptions {
                query,
                pattern,
                types,
                min_size,
                max_size,
                after,
                before,
                added_after,
                added_before,
                within,
                list: ops::ListOptions {
                    all: true,
                    tree: false,
                    folder_only: false,
                    no_folder: false,
                    sort,
                    reverse,
                    long,
                    pattern: None,
                    limit,
                    json,
                },
            };
            let (client, auth) = require_client_and_auth().await?;
            ops::find(&client, &auth, &opts).await?;
        }

        Commands::Du { path, depth } => {
            let (client, auth) = require_client_and_auth().await?;
            ops::du(&client, &auth, path.as_deref(), depth, json).await?;
        }

        Commands::Completions { shell } => {
            if json {
                return Err(O2Error::Invalid(
                    "completions prints a shell script: without --json".into(),
                ));
            }
            use clap::CommandFactory;
            clap_complete::generate(
                shell,
                &mut Cli::command(),
                "o2cloud",
                &mut std::io::stdout(),
            );
        }

        Commands::Share { target } => {
            let (client, auth) = require_client_and_auth().await?;
            ops::share(&client, &auth, &target, json).await?;
        }

        Commands::Shares {} => {
            let (client, auth) = require_client_and_auth().await?;
            ops::list_shares(&client, &auth, json).await?;
        }

        Commands::Unshare { target } => {
            let (client, auth) = require_client_and_auth().await?;
            ops::unshare(&client, &auth, &target).await?;
        }

        Commands::Mv {
            source,
            destination,
        } => {
            let (client, auth) = require_client_and_auth().await?;
            ops::move_item(&client, &auth, &source, &destination).await?;
        }

        Commands::Rename { target, new_name } => {
            let (client, auth) = require_client_and_auth().await?;
            ops::rename_item(&client, &auth, &target, &new_name).await?;
        }

        Commands::Cp {
            source,
            destination,
            name,
            recursive,
            jobs,
        } => {
            let (client, auth) = require_client_and_auth().await?;
            ops::copy_item(
                &client,
                &auth,
                &source,
                &destination,
                name.as_deref(),
                recursive,
                jobs_or_default(jobs),
                json,
            )
            .await?;
        }

        Commands::Mkdir { path, parents } => {
            let (client, auth) = require_client_and_auth().await?;
            ops::make_folder(&client, &auth, &path, parents, json).await?;
        }

        Commands::Fix { paths, apply } => {
            let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
            ops::fix_jpeg(&paths, apply, json)?;
        }

        Commands::DownloadDir {
            target,
            label,
            output,
            jobs,
            ext,
            update,
            delete,
            delete_max,
            dry_run,
        } => {
            let extensions = ops::normalize_extensions(&ext);
            if !ext.is_empty() && extensions.is_empty() {
                return Err(O2Error::Invalid(
                    "--ext needs at least one extension".into(),
                ));
            }
            let (client, auth) = require_client_and_auth().await?;
            let opts = ops::DownloadDirOptions {
                jobs: jobs_or_default(jobs),
                skip_existing: true,
                extensions,
                dry_run,
                update,
                delete: delete.then(|| {
                    (
                        delete_max.unwrap_or(ops::DEFAULT_DELETE_MAX),
                        delete_max.is_some(),
                    )
                }),
            };
            match (label, target) {
                (Some(label), _) => {
                    let label = ops::find_label(&client, &auth, &label).await?;
                    let media = ops::label_media(&client, &auth, &label).await?;
                    let name = label.name.clone().unwrap_or_else(|| label.id.to_string());
                    ops::download_label(
                        &client,
                        &auth,
                        &name,
                        &media,
                        output.map(PathBuf::from),
                        &opts,
                    )
                    .await?;
                }
                (None, Some(target)) => {
                    ops::download_dir(&client, &auth, &target, output.map(PathBuf::from), &opts)
                        .await?;
                }
                (None, None) => unreachable!("clap requires one"),
            }
        }

        Commands::Labels {
            action,
            label,
            kind,
        } => {
            let (client, auth) = require_client_and_auth().await?;
            match (action, label) {
                (Some(LabelAction::Rename { label, name }), _) => {
                    ops::rename_label(&client, &auth, &label, &name, json).await?
                }
                (Some(LabelAction::Merge { labels, into }), _) => {
                    ops::merge_labels(&client, &auth, &labels, &into, json).await?
                }
                (Some(LabelAction::Add { label, ids }), _) => {
                    ops::add_to_label(&client, &auth, &label, &ids, json).await?
                }
                (Some(LabelAction::Remove { label, ids }), _) => {
                    ops::remove_from_label(&client, &auth, &label, &ids, json).await?
                }
                (Some(LabelAction::Cover { label, id }), _) => {
                    ops::set_label_cover(&client, &auth, &label, id, json).await?
                }
                (None, Some(label)) => ops::show_label(&client, &auth, &label, json).await?,
                (None, None) => ops::list_labels(&client, &auth, kind, json).await?,
            }
        }

        Commands::Media { kind } => {
            let (client, auth) = require_client_and_auth().await?;
            ops::list_media_kind(&client, &auth, kind, json).await?;
        }

        Commands::Capabilities => {
            let caps = capabilities();
            if json {
                output::summary(caps);
            } else {
                println!("o2cloud {}", caps["version"].as_str().unwrap_or(""));
                println!("  JSON schema: {}", caps["schema"]);
                for key in ["formats", "commands", "features"] {
                    let list: Vec<&str> = caps[key]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v.as_str())
                        .collect();
                    println!("  {key}: {}", list.join(", "));
                }
            }
        }

        Commands::Thumbnails { ids } => {
            let (client, auth) = require_client_and_auth().await?;
            ops::show_thumbnails(&client, &auth, &ids, json).await?;
        }

        Commands::Trash { action } => {
            let (client, auth) = require_client_and_auth().await?;
            match action {
                None | Some(TrashAction::List) => {
                    ops::trash::list_trash(&client, &auth, json).await?
                }
                Some(TrashAction::Restore { ids }) => {
                    ops::trash::restore(&client, &auth, &ids, json).await?
                }
                Some(TrashAction::Rm { ids, yes }) => {
                    ops::trash::purge(&client, &auth, &ids, yes, json).await?
                }
                Some(TrashAction::Empty { yes }) => {
                    ops::trash::empty(&client, &auth, yes, json).await?
                }
            }
        }

        Commands::Quota {} => {
            let (client, auth) = require_client_and_auth().await?;
            ops::show_quota(&client, &auth, json).await?;
        }

        Commands::Faces { action, yes } => {
            let (client, auth) = require_client_and_auth().await?;
            ops::faces(&client, &auth, action, yes, json).await?;
        }

        Commands::Download { target, output } => {
            let (client, auth) = require_client_and_auth().await?;
            let output_path = output.map(PathBuf::from);
            ops::download_file(&client, &auth, &target, output_path, json).await?;
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() {
    // Exit quietly when stdout is closed early (`o2cloud ls | head`)
    // instead of panicking on the write: Rust ignores SIGPIPE by default.
    #[cfg(unix)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }

    if let Err(e) = testing::check() {
        eprintln!("✗ {e}");
        std::process::exit(2);
    }
    // As given, for clap (a file's path may not be UTF-8); as text for the
    // rest.
    let args_os: Vec<std::ffi::OsString> = std::env::args_os().collect();
    let args = util::args_lossy();
    let cli = match Cli::try_parse_from(&args_os) {
        Ok(cli) => cli,
        Err(e) => {
            use clap::error::ErrorKind;
            let asked = output::asked_in(&args[1..]);
            let help = matches!(
                e.kind(),
                ErrorKind::DisplayHelp
                    | ErrorKind::DisplayVersion
                    | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
            );
            if asked == output::Format::Human || help {
                e.exit();
            }
            // A mistake in the command line, as the format asked for says.
            output::init(asked, &command_name_from(&args[1..]));
            let detail = e.render().to_string();
            let err = O2Error::Invalid(
                detail
                    .lines()
                    .next()
                    .unwrap_or("invalid command line")
                    .trim_start_matches("error: ")
                    .to_string(),
            );
            output::end(Some(&err));
            eprint!("{detail}");
            std::process::exit(2);
        }
    };
    let format = match (cli.format, cli.json, cli.json_lines) {
        (Some(f), _, _) => f,
        (None, true, _) => output::Format::Json,
        (None, _, true) => output::Format::Jsonl,
        _ => output::Format::Human,
    };
    output::init(format, &command_name(&cli.command));
    // Said in the header from the start, even if the run fails early.
    match &cli.command {
        Commands::UploadDir { dry_run, .. } | Commands::DownloadDir { dry_run, .. } => {
            output::set_dry_run(*dry_run)
        }
        _ => {}
    }
    // Commands that only look don't keep a log (unless --debug): they'd
    // push the logs of transfers out of the last ten.
    let only_looks = matches!(
        cli.command,
        Commands::Ls { .. }
            | Commands::Find { .. }
            | Commands::Du { .. }
            | Commands::Completions { .. }
            | Commands::Status { .. }
            | Commands::Quota { .. }
            | Commands::Faces { action: None, .. }
            | Commands::Trash {
                action: None | Some(TrashAction::List),
                ..
            }
            | Commands::Shares { .. }
            | Commands::Labels { .. }
            | Commands::Media { .. }
            | Commands::Thumbnails { .. }
            | Commands::DebugReport { .. }
            | Commands::Capabilities
    );
    log::init(cli.debug, !only_looks);
    ui::set_level(cli.quiet, cli.verbose);
    if format != output::Format::Human {
        events::enable();
    }
    // Ctrl-C or SIGTERM: the run is cancelled; programs get its end.
    tokio::spawn(async {
        cancelled().await;
        let e = O2Error::Cancelled;
        // The run already ended: it says how, and exits.
        if !output::cancel() {
            return;
        }
        log::error(
            "run",
            &e.to_string(),
            serde_json::json!({ "code": e.code() }),
        );
        log::flush();
        eprintln!("\n{e}");
        if let Some(note) = ui::cancel_note() {
            eprintln!("{note}");
        }
        std::process::exit(e.exit_code());
    });
    // A crash leaves a report next to the run logs.
    std::panic::set_hook(Box::new(move |info| {
        log::error(
            "run",
            "crash",
            serde_json::json!({ "panic": info.to_string() }),
        );
        log::flush();
        // Its text can quote a path or a server's answer: redacted, as
        // every message.
        let message = redact::text(&info.to_string());
        output::crash(&message);
        eprintln!("{message}");
        if let Some(path) = log::crash_report(info) {
            eprintln!(
                "o2cloud crashed. A report is in {}; please attach it (or the output of \
                 `o2cloud debug-report`) to an issue at \
                 https://github.com/danielperez9430/o2cloud-cli/issues",
                path.display()
            );
        }
    }));
    let args: Vec<String> = util::args_lossy().into_iter().skip(1).collect();
    log::info(
        "run",
        "start",
        serde_json::json!({
            "version": env!("CARGO_PKG_VERSION"),
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "command": args.iter().find(|a| !a.starts_with('-')),
            "args": redact::args(&args),
            "interactive": ops::can_ask(),
        }),
    );
    let result = run(cli).await;
    if api::tracing() {
        eprintln!("[trace] {} requests", api::requests_sent());
    }
    let (exit_code, error) = match &result {
        Ok(()) => (0, None),
        Err(e) => (e.exit_code(), Some((e.code(), e.to_string()))),
    };
    if let Some((code, message)) = &error {
        log::error("run", message, serde_json::json!({ "code": code }));
    }
    log::info(
        "run",
        "end",
        serde_json::json!({ "exit_code": exit_code, "requests": api::requests_sent() }),
    );
    log::flush();
    // A panic on another thread (a blocking task, a ticker) ended the
    // output with code 101: the run exits so, rather than wait for an exit
    // that no one else will make.
    if output::crashed() {
        output::end(result.as_ref().err());
        std::process::exit(101);
    }
    // A cancel that came first ended the output: its exit code, 130.
    if !output::end(result.as_ref().err()) {
        loop {
            std::thread::park();
        }
    }
    if let Err(e) = result {
        // The run ID finds this run's log (`o2cloud debug-report`).
        let message = redact::text(&e.to_string());
        if log::path().is_some() {
            eprintln!("Error: {message} [run {}]", log::run_id());
        } else {
            eprintln!("Error: {message}");
        }
        std::process::exit(e.exit_code());
    }
}

/// What `capabilities` says: this version, its schema, formats, commands
/// (as clap knows them: a new command shows up by itself) and features.
fn capabilities() -> serde_json::Value {
    use clap::CommandFactory;
    let cli = Cli::command();
    let mut commands = Vec::new();
    for c in cli
        .get_subcommands()
        .filter(|c| !c.is_hide_set() && c.get_name() != "help")
    {
        let subs: Vec<_> = c
            .get_subcommands()
            .filter(|s| s.get_name() != "help")
            .collect();
        commands.push(c.get_name().to_string());
        for sub in subs {
            commands.push(format!("{} {}", c.get_name(), sub.get_name()));
        }
    }
    let features: Vec<&str> = [
        // Items written as they come, in json too.
        "streaming",
        // Ctrl-C and SIGTERM end the output with `cancelled`, exit 130.
        "cancel",
        // An item's error is an object with status and sapi_code.
        "item_errors",
        "retry_events",
        "dry_run",
        "login_session",
        // --profile and config.toml.
        "profiles",
        // download-dir --update --delete.
        "local_mirror",
        // --service: O2 Cloud or Movistar Cloud (experimental).
        "services",
        // cp -r.
        "copy_folders",
    ]
    .into_iter()
    // Both open the login window: not in a build without it (an
    // app session made elsewhere still renews itself).
    .chain(
        cfg!(feature = "login-window")
            .then_some(["login_app", "login_web"])
            .into_iter()
            .flatten(),
    )
    // The session in the system's keychain, where there is one.
    .chain(cfg!(feature = "keychain").then_some("keychain"))
    .collect::<Vec<_>>();
    serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "schema": output::SCHEMA,
        "formats": ["human", "json", "jsonl"],
        "commands": commands,
        "features": features,
    })
}

/// The account logged in, as an item of the output for programs.
fn account_item(cfg: &config::AuthConfig, action: Option<&str>) -> serde_json::Value {
    let mut item = serde_json::json!({ "kind": "account" });
    if let Some(action) = action {
        item["action"] = action.into();
    }
    let rest = serde_json::json!({
        "logged_in": true,
        "phone": (!cfg.msisdn.is_empty()).then(|| format!("+34{}", cfg.msisdn)),
        "since": ops::format_date_iso((cfg.logged_in_at > 0).then(|| cfg.logged_in_at * 1000)),
        "renews_silently": cfg.sapi_auth_header().is_some(),
        "login": if cfg.sapi_auth_header().is_some() { "app" } else { "web" },
        // Where the session is kept: the system's keychain or auth.json.
        "stored": config::stored_in(),
        "profile": config::profile(),
        // `o2` or `movistar` (2.3).
        "service": cfg.service.id(),
    });
    if let (Some(item), serde_json::Value::Object(rest)) = (item.as_object_mut(), rest) {
        item.extend(rest);
    }
    item
}

/// `-j` as given, or `jobs` in config.toml, or 4.
fn jobs_or_default(jobs: Option<u16>) -> usize {
    jobs.or(settings::get().jobs).unwrap_or(4).into()
}

/// Ctrl-C, or SIGTERM where there is one.
async fn cancelled() {
    #[cfg(unix)]
    {
        let mut term =
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(term) => term,
                Err(_) => return std::future::pending().await,
            };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// The command's name in the output (`ls`, `trash empty`…).
fn command_name(command: &Commands) -> String {
    use clap::CommandFactory;
    let args: Vec<String> = util::args_lossy().into_iter().skip(1).collect();
    let name = command_name_from(&args);
    // As clap knows it, not as typed (an alias): `fix-jpeg` is `fix`.
    let cmd = Cli::command();
    let found = cmd.get_subcommands().find(|c| {
        c.get_name() == name.split(' ').next().unwrap_or("")
            || c.get_all_aliases()
                .any(|a| a == name.split(' ').next().unwrap_or(""))
    });
    let mut out = found.map(|c| c.get_name().to_string()).unwrap_or(name);
    // With its subcommand, as SCHEMA.md says: `labels rename`, `faces off`.
    let sub = match command {
        Commands::Labels {
            action: Some(action),
            ..
        } => Some(match action {
            LabelAction::Rename { .. } => "rename",
            LabelAction::Merge { .. } => "merge",
            LabelAction::Add { .. } => "add",
            LabelAction::Remove { .. } => "remove",
            LabelAction::Cover { .. } => "cover",
        }),
        Commands::Faces {
            action: Some(action),
            ..
        } => Some(match action {
            ops::FacesAction::On => "on",
            ops::FacesAction::Off => "off",
        }),
        _ => None,
    };
    if let Some(sub) = sub {
        out = format!("{} {}", out, sub);
    }
    if let Commands::Trash { action } = command {
        out = format!(
            "trash {}",
            match action {
                None | Some(TrashAction::List) => "list",
                Some(TrashAction::Restore { .. }) => "restore",
                Some(TrashAction::Rm { .. }) => "rm",
                Some(TrashAction::Empty { .. }) => "empty",
            }
        );
    }
    out
}

/// The command typed: its first word that isn't an option (or an
/// option's value).
fn command_name_from(args: &[String]) -> String {
    use clap::CommandFactory;
    let cmd = Cli::command();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if let Some(flag) = a.strip_prefix("--") {
            // An option that takes a value, given apart, skips it.
            let name = flag.split('=').next().unwrap_or("");
            let takes = cmd
                .get_arguments()
                .any(|arg| arg.get_long() == Some(name) && arg.get_action().takes_values());
            if takes && !flag.contains('=') {
                it.next();
            }
            continue;
        }
        if a.starts_with('-') {
            continue;
        }
        return a.clone();
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ls_sort_added() {
        use clap::Parser;
        for (arg, key) in [("added", ops::SortKey::Added), ("date", ops::SortKey::Date)] {
            let cli = Cli::try_parse_from(["o2cloud", "ls", "-s", arg]).unwrap();
            match cli.command {
                Commands::Ls { sort, .. } => assert_eq!(sort, key),
                _ => panic!("not ls"),
            }
        }
        assert!(Cli::try_parse_from(["o2cloud", "ls", "-s", "added-date"]).is_err());
        // Gone in 2.0.
        assert!(Cli::try_parse_from(["o2cloud", "ls", "-s", "uploaded"]).is_err());
    }

    #[test]
    fn test_split_destination() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let mut p = v(&["a.jpg", "b.jpg", "/Fotos/2024"]);
        assert_eq!(split_destination(&mut p).as_deref(), Some("/Fotos/2024"));
        assert_eq!(p, v(&["a.jpg", "b.jpg"]));
        // One argument is always a file to upload.
        let mut p = v(&["/Fotos"]);
        assert_eq!(split_destination(&mut p), None);
        // The last one isn't a cloud path.
        let mut p = v(&["a.jpg", "b.jpg"]);
        assert_eq!(split_destination(&mut p), None);
        // A local file given by its absolute path is a file, not a folder.
        let here = std::env::current_exe().unwrap().display().to_string();
        if here.starts_with('/') {
            let mut p = v(&["a.jpg", &here]);
            assert_eq!(split_destination(&mut p), None);
        }
    }

    #[test]
    fn test_upload_options() {
        use ops::OnConflict;
        let flags = |on_conflict| UploadFlags {
            on_conflict,
            part_size: Some(100),
        };
        // Tests run without a terminal: no one to ask, so fail.
        let o = flags(None).options(1);
        assert_eq!((o.on_conflict, o.skip_existing), (OnConflict::Fail, true));
        let o = flags(Some(OnConflict::Ask)).options(1);
        assert_eq!(o.on_conflict, OnConflict::Fail);
        let o = flags(Some(OnConflict::Skip)).options(1);
        assert_eq!(o.on_conflict, OnConflict::Skip);
        let o = flags(Some(OnConflict::Overwrite)).options(1);
        assert_eq!(o.on_conflict, OnConflict::Overwrite);
        // Only duplicate uploads what's already there again.
        let o = flags(Some(OnConflict::Duplicate)).options(1);
        assert!(!o.skip_existing);
    }
}
