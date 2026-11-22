//! `vfm --dbus`: vfm as the desktop's file manager service, started by D-Bus when needed.
//!
//! * `org.freedesktop.impl.portal.FileChooser` (bus name `org.freedesktop.impl.portal.desktop.vfm`):
//!   the Open / Save dialogs of apps that go through xdg-desktop-portal (Flatpak and Snap apps such
//!   as Firefox, and others that opt in). Each dialog is a vfm in picker mode in a new terminal window.
//! * `org.freedesktop.FileManager1`: "Show in folder" / "Open containing folder". Only claimed after
//!   `vfm --set-default`, so vfm never takes it from Nautilus & co. unless asked to.
//!
//! The service quits after a while without work; D-Bus starts it again on the next request.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use zbus::{
    fdo::{RequestNameFlags, RequestNameReply},
    interface,
    object_server::ObjectServer,
    zvariant::{OwnedObjectPath, OwnedValue, Value},
};

use crate::uri::{path_to_uri, uri_to_path};

pub const PORTAL_NAME: &str = "org.freedesktop.impl.portal.desktop.vfm";
pub const FM_NAME: &str = "org.freedesktop.FileManager1";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const FM_PATH: &str = "/org/freedesktop/FileManager1";

/// quit after this long with nothing to do
const IDLE_EXIT: Duration = Duration::from_secs(10 * 60);
/// a dialog whose vfm never started (no terminal found, or it failed) is given up after this
const START_TIMEOUT: Duration = Duration::from_secs(30);

/// portal response codes
const RESPONSE_OK: u32 = 0;
const RESPONSE_CANCELLED: u32 = 1;
const RESPONSE_OTHER: u32 = 2;

#[derive(Default)]
struct Activity {
    busy: AtomicUsize,
    last: Mutex<Option<Instant>>,
}

impl Activity {
    fn touch(&self) {
        *self.last.lock().unwrap() = Some(Instant::now());
    }
}

/// Counts a running dialog for the idle timer for as long as it lives.
struct Busy(Arc<Activity>);

impl Busy {
    fn new(a: &Arc<Activity>) -> Busy {
        a.busy.fetch_add(1, Ordering::SeqCst);
        a.touch();
        Busy(a.clone())
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.busy.fetch_sub(1, Ordering::SeqCst);
        self.0.touch();
    }
}

pub fn run() -> anyhow::Result<()> {
    async_io::block_on(serve())
}

async fn serve() -> anyhow::Result<()> {
    let activity = Arc::new(Activity::default());
    activity.touch();
    let conn = zbus::connection::Builder::session()?
        .serve_at(PORTAL_PATH, FileChooser { activity: activity.clone(), seq: AtomicUsize::new(0) })?
        .serve_at(FM_PATH, FileManager { activity: activity.clone() })?
        .build()
        .await?;

    let flags = RequestNameFlags::DoNotQueue.into();
    let mut names = vec![];
    if matches!(conn.request_name_with_flags(PORTAL_NAME, flags).await, Ok(RequestNameReply::PrimaryOwner)) {
        names.push(PORTAL_NAME);
    }
    let want_fm = crate::setup::filemanager_enabled();
    if want_fm {
        match conn.request_name_with_flags(FM_NAME, flags).await {
            Ok(RequestNameReply::PrimaryOwner) => names.push(FM_NAME),
            _ => log(&format!("{FM_NAME} is taken by another file manager; quit it (e.g. nautilus -q)")),
        }
    }
    if names.is_empty() {
        // another vfm --dbus already has them
        return Ok(());
    }
    log(&format!("serving {}", names.join(", ")));

    loop {
        async_io::Timer::after(Duration::from_secs(5)).await;
        // `vfm --unset-default` removed us: let go of "Show in folder" right away
        if names.contains(&FM_NAME) && !crate::setup::filemanager_enabled() {
            let _ = conn.release_name(FM_NAME).await;
            names.retain(|n| *n != FM_NAME);
            if names.is_empty() {
                return Ok(());
            }
        }
        let idle = activity.last.lock().unwrap().is_some_and(|t| t.elapsed() > IDLE_EXIT);
        if activity.busy.load(Ordering::SeqCst) == 0 && idle {
            return Ok(());
        }
    }
}

fn log(msg: &str) {
    // stderr ends up in the user's journal when D-Bus starts us
    eprintln!("vfm --dbus: {msg}");
}

// ------------------------------------------------------------ "Show in folder"

struct FileManager {
    activity: Arc<Activity>,
}

#[interface(name = "org.freedesktop.FileManager1")]
impl FileManager {
    /// open each folder
    fn show_folders(&self, uris: Vec<String>, _startup_id: String) {
        self.activity.touch();
        let dirs: Vec<PathBuf> = uris.iter().filter_map(|u| uri_to_path(u)).collect();
        open_windows(dedup(dirs));
    }

    /// open the folder each item is in, with the cursor on it
    fn show_items(&self, uris: Vec<String>, _startup_id: String) {
        self.activity.touch();
        // one window per folder, on the first item asked for in it
        let mut seen = vec![];
        let mut items = vec![];
        for p in uris.iter().filter_map(|u| uri_to_path(u)) {
            let parent = p.parent().map(Path::to_path_buf).unwrap_or_else(|| p.clone());
            if !seen.contains(&parent) {
                seen.push(parent);
                items.push(p);
            }
        }
        open_windows(items);
    }

    /// vfm has no properties dialog: show the item, where Ctrl-g tells about it
    fn show_item_properties(&self, uris: Vec<String>, startup_id: String) {
        self.show_items(uris, startup_id);
    }
}

fn dedup(mut v: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut out = vec![];
    for p in v.drain(..) {
        if !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

fn open_windows(paths: Vec<PathBuf>) {
    let exe = vfm_exe();
    // a runaway app shouldn't open a hundred windows
    for p in paths.into_iter().take(8) {
        let cmd = vec![exe.to_string_lossy().into_owned(), p.to_string_lossy().into_owned()];
        match spawn_terminal(&cmd, "vfm") {
            Ok(mut child) => {
                std::thread::spawn(move || child.wait());
            }
            Err(e) => log(&e),
        }
    }
}

// ------------------------------------------------------------ Open / Save dialogs

struct FileChooser {
    activity: Arc<Activity>,
    seq: AtomicUsize,
}

/// The portal's handle for one dialog: the app can close it (`Close`) while it is open.
struct Request {
    closed: Arc<AtomicBool>,
}

#[interface(name = "org.freedesktop.impl.portal.Request")]
impl Request {
    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }
}

type Options = HashMap<String, OwnedValue>;
type Results = HashMap<String, OwnedValue>;

#[interface(name = "org.freedesktop.impl.portal.FileChooser")]
impl FileChooser {
    async fn open_file(
        &self,
        #[zbus(object_server)] server: &ObjectServer,
        handle: OwnedObjectPath,
        _app_id: String,
        _parent_window: String,
        title: String,
        options: Options,
    ) -> (u32, Results) {
        let mut d = Dialog::new("open", title, &options);
        d.multiple = opt_bool(&options, "multiple");
        d.directory = opt_bool(&options, "directory");
        d.start = opt_path(&options, "current_folder");
        self.run(server, handle, d).await
    }

    async fn save_file(
        &self,
        #[zbus(object_server)] server: &ObjectServer,
        handle: OwnedObjectPath,
        _app_id: String,
        _parent_window: String,
        title: String,
        options: Options,
    ) -> (u32, Results) {
        let mut d = Dialog::new("save", title, &options);
        d.name = opt_str(&options, "current_name").unwrap_or_default();
        d.start = opt_path(&options, "current_folder");
        // saving over an existing file: start on it
        if let Some(f) = opt_path(&options, "current_file") {
            if d.name.is_empty() {
                d.name = f.file_name().unwrap_or_default().to_string_lossy().into_owned();
            }
            d.start = Some(f);
        }
        self.run(server, handle, d).await
    }

    /// several files at once: the user picks a folder, the app gets one URI per file in it
    async fn save_files(
        &self,
        #[zbus(object_server)] server: &ObjectServer,
        handle: OwnedObjectPath,
        _app_id: String,
        _parent_window: String,
        title: String,
        options: Options,
    ) -> (u32, Results) {
        let mut d = Dialog::new("savefiles", title, &options);
        d.start = opt_path(&options, "current_folder");
        d.files = opt_paths(&options, "files");
        self.run(server, handle, d).await
    }
}

impl FileChooser {
    async fn run(&self, server: &ObjectServer, handle: OwnedObjectPath, d: Dialog) -> (u32, Results) {
        let _busy = Busy::new(&self.activity);
        let closed = Arc::new(AtomicBool::new(false));
        let exported = server.at(&handle, Request { closed: closed.clone() }).await.unwrap_or(false);
        let n = self.seq.fetch_add(1, Ordering::SeqCst);
        let res = match d.run(n, &closed).await {
            Ok(Some(paths)) => (RESPONSE_OK, d.results(paths)),
            Ok(None) => (RESPONSE_CANCELLED, Results::new()),
            Err(e) => {
                log(&e);
                (RESPONSE_OTHER, Results::new())
            }
        };
        if exported {
            let _ = server.remove::<Request, _>(&handle).await;
        }
        res
    }
}

struct Dialog {
    kind: &'static str,
    title: String,
    multiple: bool,
    directory: bool,
    name: String,
    start: Option<PathBuf>,
    /// SaveFiles: the names of the files to save
    files: Vec<PathBuf>,
    filters: Vec<(String, Vec<(u32, String)>)>,
    /// index into `filters` to start with
    current_filter: usize,
}

impl Dialog {
    fn new(kind: &'static str, title: String, options: &Options) -> Dialog {
        let filters: Vec<(String, Vec<(u32, String)>)> = options
            .get("filters")
            .and_then(|v| v.try_clone().ok())
            .and_then(|v| Vec::<(String, Vec<(u32, String)>)>::try_from(v).ok())
            .unwrap_or_default();
        let current: Option<(String, Vec<(u32, String)>)> = options
            .get("current_filter")
            .and_then(|v| v.try_clone().ok())
            .and_then(|v| <(String, Vec<(u32, String)>)>::try_from(v).ok());
        let current_filter = current.and_then(|c| filters.iter().position(|f| *f == c)).unwrap_or(0);
        Dialog {
            kind,
            title,
            multiple: false,
            directory: false,
            name: String::new(),
            start: None,
            files: vec![],
            filters,
            current_filter,
        }
    }

    fn args(&self, out: &Path) -> Vec<String> {
        let mut a = vec![vfm_exe().to_string_lossy().into_owned(), "--pick".into(), self.kind.into()];
        a.extend(["--pick-out".into(), out.to_string_lossy().into_owned()]);
        if !self.title.is_empty() {
            a.extend(["--title".into(), self.title.clone()]);
        }
        if self.multiple {
            a.push("--multiple".into());
        }
        if self.directory {
            a.push("--directory".into());
        }
        if !self.name.is_empty() {
            a.extend(["--name".into(), self.name.clone()]);
        }
        // vfm cycles through them with zf, starting at the first: put the current one first
        let mime = MimeGlobs::load();
        let order = std::iter::once(self.current_filter).chain((0..self.filters.len()).filter(|&i| i != self.current_filter));
        for i in order {
            let Some((name, rules)) = self.filters.get(i) else { continue };
            let mut globs = vec![];
            for (kind, pat) in rules {
                match kind {
                    0 => globs.push(pat.clone()),
                    _ => globs.extend(mime.globs_for(pat)),
                }
            }
            if !globs.is_empty() {
                a.extend(["--filter".into(), format!("{name}\n{}", globs.join("\n"))]);
            }
        }
        let start = self
            .start
            .clone()
            .filter(|p| p.exists())
            .or_else(last_folder)
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("/"));
        a.push(start.to_string_lossy().into_owned());
        a
    }

    /// Show the dialog and wait for it: `Some(paths)` when the user chose, `None` when cancelled.
    async fn run(&self, n: usize, closed: &AtomicBool) -> Result<Option<Vec<PathBuf>>, String> {
        let dir = runtime_dir().join(format!("vfm-pick-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let _cleanup = RemoveDir(dir.clone());
        let out = dir.join("result");
        let pidfile = crate::pick::pid_path(&out);

        let title = if self.title.is_empty() { "vfm" } else { &self.title };
        let mut term = spawn_terminal(&self.args(&out), title)?;
        let started = Instant::now();
        let mut pid: Option<i32> = None;
        loop {
            if let Ok(s) = std::fs::read_to_string(&out) {
                let paths: Vec<PathBuf> = s.lines().filter(|l| !l.is_empty()).map(PathBuf::from).collect();
                let _ = term.try_wait();
                if paths.is_empty() {
                    return Ok(None);
                }
                if let Some(folder) = paths[0].parent().filter(|_| !paths[0].is_dir()).or(Some(&paths[0])) {
                    remember_folder(folder);
                }
                return Ok(Some(paths));
            }
            if closed.load(Ordering::SeqCst) {
                if let Some(p) = pid {
                    unsafe { libc::kill(p, libc::SIGTERM) };
                }
                return Ok(None);
            }
            if pid.is_none() {
                pid = std::fs::read_to_string(&pidfile).ok().and_then(|s| s.trim().parse().ok());
            }
            match pid {
                // the window was closed, or vfm crashed: cancelled
                Some(p) if !alive(p) => {
                    // it may have written the result just before exiting
                    if out.exists() {
                        continue;
                    }
                    return Ok(None);
                }
                Some(_) => {}
                None => {
                    // terminals that run the command themselves exit with it; others (ptyxis,
                    // gnome-terminal) hand it to a server and return at once, so only a failure
                    // without vfm ever starting means something is wrong
                    if let Ok(Some(st)) = term.try_wait() {
                        if !st.success() && !pidfile.exists() {
                            return Err(format!("the terminal failed ({st}); set one with `set terminal=...` in vfmrc"));
                        }
                    }
                    if started.elapsed() > START_TIMEOUT {
                        return Err("vfm didn't start in a terminal; set one with `set terminal=...` in vfmrc".into());
                    }
                }
            }
            async_io::Timer::after(Duration::from_millis(100)).await;
        }
    }

    fn results(&self, paths: Vec<PathBuf>) -> Results {
        let uris: Vec<String> = if self.kind == "savefiles" {
            let dir = &paths[0];
            self.files
                .iter()
                .filter_map(|f| f.file_name())
                .map(|name| path_to_uri(&dir.join(name)))
                .collect()
        } else {
            paths.iter().map(|p| path_to_uri(p)).collect()
        };
        let mut r = Results::new();
        if let Ok(v) = OwnedValue::try_from(Value::from(uris)) {
            r.insert("uris".into(), v);
        }
        r
    }
}

struct RemoveDir(PathBuf);

impl Drop for RemoveDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn alive(pid: i32) -> bool {
    // signal 0: just "does it exist"; EPERM still means it does
    unsafe { libc::kill(pid, 0) == 0 || *libc::__errno_location() == libc::EPERM }
}

fn opt_bool(o: &Options, k: &str) -> bool {
    o.get(k).and_then(|v| bool::try_from(v).ok()).unwrap_or(false)
}

fn opt_str(o: &Options, k: &str) -> Option<String> {
    o.get(k).and_then(|v| v.try_clone().ok()).and_then(|v| String::try_from(v).ok())
}

/// a path sent as a NUL-terminated byte string (`ay`)
fn bytes_path(v: Vec<u8>) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let v: Vec<u8> = v.into_iter().take_while(|&b| b != 0).collect();
    (!v.is_empty()).then(|| PathBuf::from(std::ffi::OsString::from_vec(v)))
}

/// `ay` as bytes; read element by element, which also copes with however the sender built it
fn value_bytes(v: &Value) -> Option<Vec<u8>> {
    match v {
        Value::Array(a) => a.iter().map(|e| if let Value::U8(b) = e { Some(*b) } else { None }).collect(),
        Value::Value(inner) => value_bytes(inner),
        _ => None,
    }
}

fn opt_path(o: &Options, k: &str) -> Option<PathBuf> {
    bytes_path(value_bytes(o.get(k)?)?)
}

/// `aay`: several paths
fn opt_paths(o: &Options, k: &str) -> Vec<PathBuf> {
    let Some(Value::Array(a)) = o.get(k).map(|v| &**v) else { return vec![] };
    a.iter().filter_map(value_bytes).filter_map(bytes_path).collect()
}

fn runtime_dir() -> PathBuf {
    dirs::runtime_dir().unwrap_or_else(std::env::temp_dir)
}

fn state_file() -> PathBuf {
    dirs::state_dir().or_else(dirs::cache_dir).unwrap_or_else(std::env::temp_dir).join("vfm").join("last-pick-folder")
}

/// The next dialog opens where the last one finished, like GTK's.
fn remember_folder(dir: &Path) {
    let f = state_file();
    if let Some(parent) = f.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    use std::os::unix::ffi::OsStrExt;
    let _ = std::fs::write(f, dir.as_os_str().as_bytes());
}

fn last_folder() -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let bytes = std::fs::read(state_file()).ok()?;
    let p = PathBuf::from(std::ffi::OsString::from_vec(bytes));
    p.is_dir().then_some(p)
}

fn vfm_exe() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("vfm"))
}

// ------------------------------------------------------------ terminals

/// Run `cmd` in a new terminal window: `set terminal=...` from vfmrc (the command is appended,
/// e.g. `set terminal=kitty` or `set terminal=foot -T vfm`), else the desktop's default
/// (xdg-terminal-exec), else the first terminal found.
fn spawn_terminal(cmd: &[String], title: &str) -> Result<std::process::Child, String> {
    let mut tries: Vec<Vec<String>> = vec![];
    if let Some(t) = configured_terminal() {
        tries.push(t);
    }
    let known: &[(&str, &[&str])] = &[
        ("xdg-terminal-exec", &[]),
        ("ptyxis", &["--new-window", "--"]),
        ("gnome-terminal", &["--"]),
        ("kgx", &["--"]),
        ("konsole", &["-e"]),
        ("kitty", &["--title", "{title}"]),
        ("alacritty", &["--title", "{title}", "-e"]),
        ("foot", &["--title", "{title}"]),
        ("wezterm", &["start", "--"]),
        ("ghostty", &["-e"]),
        ("xfce4-terminal", &["-x"]),
        ("tilix", &["-e"]),
        ("st", &["-t", "{title}", "-e"]),
        ("urxvt", &["-title", "{title}", "-e"]),
        ("xterm", &["-T", "{title}", "-e"]),
        ("x-terminal-emulator", &["-e"]),
    ];
    for (prog, args) in known {
        if in_path(prog) {
            let mut v = vec![prog.to_string()];
            v.extend(args.iter().map(|a| a.replace("{title}", title)));
            tries.push(v);
        }
    }
    let mut last_err = String::from("no terminal found; set one with `set terminal=...` in vfmrc");
    for t in tries {
        let mut c = Command::new(&t[0]);
        c.args(&t[1..]).args(cmd).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        if let Some(home) = dirs::home_dir() {
            c.current_dir(home);
        }
        match c.spawn() {
            Ok(child) => return Ok(child),
            Err(e) => last_err = format!("{}: {e}", t[0]),
        }
    }
    Err(last_err)
}

fn configured_terminal() -> Option<Vec<String>> {
    let rc = std::fs::read_to_string(crate::config_file()).ok()?;
    let mut found = None;
    for line in rc.lines() {
        let line = line.trim().trim_start_matches(':');
        let Some(rest) = line.strip_prefix("set ").or_else(|| line.strip_prefix("se ")) else { continue };
        if let Some(v) = rest.trim().strip_prefix("terminal=") {
            let words: Vec<String> = v.split_whitespace().map(String::from).collect();
            if !words.is_empty() {
                found = Some(words);
            }
        }
    }
    found
}

fn in_path(prog: &str) -> bool {
    let path = std::env::var_os("PATH").unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin".into());
    std::env::split_paths(&path).any(|d| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(d.join(prog)).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

// ------------------------------------------------------------ MIME type filters

/// The freedesktop shared MIME database's globs: apps filter by type ("image/*", "application/pdf"),
/// vfm filters by name.
struct MimeGlobs(Vec<(String, String)>);

impl MimeGlobs {
    fn load() -> MimeGlobs {
        let mut dirs: Vec<PathBuf> = vec![dirs::data_dir().unwrap_or_default()];
        let data_dirs = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
        dirs.extend(data_dirs.split(':').filter(|s| !s.is_empty()).map(PathBuf::from));
        let mut v = vec![];
        for d in dirs {
            let Ok(s) = std::fs::read_to_string(d.join("mime/globs2")) else { continue };
            for line in s.lines() {
                // weight:type:glob[:flags]
                let mut parts = line.splitn(4, ':');
                let (Some(_), Some(mime), Some(glob)) = (parts.next(), parts.next(), parts.next()) else { continue };
                if line.starts_with('#') {
                    continue;
                }
                v.push((mime.to_string(), glob.to_string()));
            }
        }
        MimeGlobs(v)
    }

    /// `image/png`, or a whole family: `image/*`
    fn globs_for(&self, mime: &str) -> Vec<String> {
        let prefix = mime.strip_suffix('*');
        let mut out: Vec<String> = vec![];
        for (m, g) in &self.0 {
            let hit = match prefix {
                Some(p) => m.starts_with(p),
                None => m == mime,
            };
            if hit && !out.contains(g) {
                out.push(g.clone());
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mime() {
        let m = MimeGlobs(vec![
            ("image/png".into(), "*.png".into()),
            ("image/jpeg".into(), "*.jpg".into()),
            ("image/jpeg".into(), "*.jpeg".into()),
            ("application/pdf".into(), "*.pdf".into()),
            ("image/png".into(), "*.png".into()),
        ]);
        assert_eq!(m.globs_for("image/*"), ["*.png", "*.jpg", "*.jpeg"]);
        assert_eq!(m.globs_for("application/pdf"), ["*.pdf"]);
        assert!(m.globs_for("text/plain").is_empty());
    }

    #[test]
    fn byte_options() {
        let mut o = Options::new();
        let ov = |v: Value| OwnedValue::try_from(v).unwrap();
        o.insert("current_folder".into(), ov(Value::from(b"/tmp/x\0".to_vec())));
        o.insert("files".into(), ov(Value::from(vec![b"one.txt\0".to_vec(), b"two words.txt\0".to_vec()])));
        assert_eq!(opt_path(&o, "current_folder"), Some(PathBuf::from("/tmp/x")));
        assert_eq!(opt_paths(&o, "files"), [PathBuf::from("one.txt"), PathBuf::from("two words.txt")]);
        assert_eq!(opt_path(&o, "nope"), None);
    }

    #[test]
    fn paths() {
        assert_eq!(bytes_path(b"/home/x\0".to_vec()), Some(PathBuf::from("/home/x")));
        assert_eq!(bytes_path(b"\0".to_vec()), None);
    }
}

