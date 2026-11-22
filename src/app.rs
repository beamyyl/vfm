use std::{
    collections::{HashMap, HashSet},
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    time::SystemTime,
};

use ratatui::{
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    widgets::TableState,
};

use crate::files::{self, Entry, Job, JobKind, JobMsg, Preview, Sort};
use crate::find::Find;
use crate::pick::{Pick, PickKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Normal,
    /// `:` command line
    Command,
    /// `/` live name filter
    Filter,
    /// `//` recursive fuzzy find
    Find,
    Rename,
    /// `a`: new file, or folder if the name ends in `/`
    Create,
    /// y/n question (delete, or overwrite when saving)
    Confirm,
    /// picker mode, Save: editing the file name
    SaveAs,
    Help,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegKind {
    Copy,
    Cut,
}

pub struct Register {
    pub kind: RegKind,
    pub paths: Vec<PathBuf>,
}

/// A file change `u` can reverse.
pub enum UndoOp {
    /// pasted copies: (original, copy, the copy's mtime right after copying)
    Copy(Vec<(PathBuf, PathBuf, Option<SystemTime>)>),
    /// pasted moves: (from, to)
    Move(Vec<(PathBuf, PathBuf)>),
    Rename { from: PathBuf, to: PathBuf },
    /// `a` / `:mkdir` / `:touch`: the topmost folder or file that was made, and the file itself
    Create { top: PathBuf, file: Option<PathBuf> },
}

/// How many changes `u` remembers.
const UNDO_LEVELS: usize = 100;

/// A program to run in the terminal while the UI is suspended.
pub struct External {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// wait for Enter afterwards so the output can be read (`:!cmd`)
    pub wait: bool,
}

const COMMANDS: &[&str] = &[
    "back", "cd", "delete", "edit", "filter", "find", "forward", "help", "mkdir", "mv", "open", "paste", "quit", "rename",
    "rm", "set", "shell", "sort", "touch", "undo",
];

pub struct App {
    pub cwd: PathBuf,
    listing: Vec<Entry>,
    /// what is shown: listing filtered (hidden files, `/` filter) and sorted
    pub entries: Vec<Entry>,
    pub state: TableState,
    pub selected: HashSet<PathBuf>,
    /// anchor row of `V`
    pub visual: Option<usize>,
    pub register: Option<Register>,
    pub mode: Mode,
    pub cmd: String,
    /// byte offset of the cursor in `cmd`
    pub cmd_pos: usize,
    history: Vec<String>,
    history_idx: Option<usize>,
    pub filter: Option<String>,
    pub show_hidden: bool,
    pub show_preview: bool,
    pub dirs_first: bool,
    /// vim's 'relativenumber': each row shows its distance from the cursor
    pub relative_number: bool,
    /// vim's 'number': line numbers; with relativenumber, only on the cursor row
    pub number: bool,
    pub sort: Sort,
    pub sort_rev: bool,
    pub message: Option<(String, bool)>,
    pub pending: String,
    pub page_height: usize,
    pub help_scroll: usize,
    pub preview: Preview,
    preview_path: Option<PathBuf>,
    /// the entry the cursor was on in each directory visited
    cursor_mem: HashMap<PathBuf, String>,
    marks: HashMap<char, PathBuf>,
    back: Vec<PathBuf>,
    fwd: Vec<PathBuf>,
    dir_mtime: Option<SystemTime>,
    pub job: Option<String>,
    jobs_running: usize,
    job_tx: mpsc::Sender<JobMsg>,
    job_rx: mpsc::Receiver<JobMsg>,
    confirm: Vec<PathBuf>,
    pub confirm_prompt: String,
    /// newest last
    undo: Vec<(UndoOp, String)>,
    /// folders `''` returns to: where you were before each :cd, mark, gh, // jump...
    jumps: Vec<PathBuf>,
    /// added to the message when the running undo finishes
    undo_note: Option<String>,
    pub external: Option<External>,
    pub should_quit: bool,
    /// `//` results replace the listing while this is set
    pub find: Option<Find>,
    find_shown: std::time::Instant,
    /// folder names `//` never descends into
    pub find_ignore: Vec<String>,
    /// `--pick`: vfm is an Open / Save dialog
    pub pick: Option<Pick>,
    /// picker mode: the file to save over once the overwrite question is answered
    confirm_pick: Option<PathBuf>,
}

impl App {
    pub fn new(start: Option<PathBuf>) -> Self {
        let (job_tx, job_rx) = mpsc::channel();
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
        let mut app = App {
            cwd: home.clone(),
            listing: vec![],
            entries: vec![],
            state: TableState::default(),
            selected: HashSet::new(),
            visual: None,
            register: None,
            mode: Mode::Normal,
            cmd: String::new(),
            cmd_pos: 0,
            history: vec![],
            history_idx: None,
            filter: None,
            show_hidden: false,
            show_preview: true,
            dirs_first: true,
            relative_number: true,
            // together: the cursor row shows its line number, the others their distance
            number: true,
            sort: Sort::Name,
            sort_rev: false,
            message: None,
            pending: String::new(),
            page_height: 20,
            help_scroll: 0,
            preview: Preview::None,
            preview_path: None,
            cursor_mem: HashMap::new(),
            marks: HashMap::new(),
            back: vec![],
            fwd: vec![],
            dir_mtime: None,
            job: None,
            jobs_running: 0,
            job_tx,
            job_rx,
            confirm: vec![],
            confirm_prompt: String::new(),
            undo: vec![],
            jumps: vec![],
            undo_note: None,
            external: None,
            should_quit: false,
            find: None,
            find_shown: std::time::Instant::now(),
            find_ignore: vec!["node_modules".into(), "__pycache__".into()],
            pick: None,
            confirm_pick: None,
        };
        app.run_rc();

        let cwd = std::env::current_dir().unwrap_or(home);
        let start = start.map(|p| files::normalize(&cwd.join(files::expand_tilde(&p.to_string_lossy()))));
        let (dir, focus) = match start {
            Some(p) if p.is_dir() => (p, None),
            // a file: open its folder with the cursor on it
            Some(p) if p.exists() => (
                p.parent().map(Path::to_path_buf).unwrap_or(cwd.clone()),
                p.file_name().map(|n| n.to_string_lossy().into_owned()),
            ),
            Some(p) => {
                app.err(format!("{}: no such file or folder", p.display()));
                (cwd, None)
            }
            None => (cwd, None),
        };
        if let Some(name) = focus {
            app.cursor_mem.insert(dir.clone(), name);
        }
        if !app.cd(&dir, false) {
            let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
            app.cd(&home, false);
        }
        app
    }

    fn run_rc(&mut self) {
        let Ok(rc) = std::fs::read_to_string(crate::config_file()) else { return };
        for (i, line) in rc.lines().enumerate() {
            let line = line.trim().trim_start_matches(':');
            if line.is_empty() || line.starts_with('"') || line.starts_with('#') {
                continue;
            }
            self.execute(line);
            if let Some((msg, true)) = &self.message {
                self.message = Some((format!("vfmrc line {}: {msg}", i + 1), true));
            }
        }
    }

    // ------------------------------------------------------------ state

    pub fn cur(&self) -> usize {
        self.state.selected().unwrap_or(0)
    }

    pub fn current(&self) -> Option<&Entry> {
        self.entries.get(self.cur())
    }

    pub fn visual_range(&self) -> Option<(usize, usize)> {
        let a = self.visual?;
        let b = self.cur();
        Some((a.min(b), a.max(b)))
    }

    pub fn info(&mut self, s: impl Into<String>) {
        self.message = Some((s.into(), false));
    }

    pub fn err(&mut self, s: impl Into<String>) {
        self.message = Some((s.into(), true));
    }

    pub fn showcmd(&self) -> &str {
        &self.pending
    }

    /// Re-filter and re-sort the listing, keeping the cursor on `keep`
    /// (or the entry it is on now).
    fn rebuild(&mut self, keep: Option<String>) {
        let keep = keep.or_else(|| self.current().map(|e| e.name.clone()));
        let old = self.cur();
        if let Some(find) = &mut self.find {
            self.entries = find.results();
            return self.place_cursor(keep, old);
        }
        let f = self.filter.as_deref().unwrap_or("");
        // smartcase, like vim's: an uppercase letter makes the filter case-sensitive
        let smart = f.chars().any(char::is_uppercase);
        let fl = f.to_lowercase();
        let mut v: Vec<Entry> = self
            .listing
            .iter()
            .filter(|e| self.show_hidden || !e.hidden())
            .filter(|e| self.pick.as_ref().is_none_or(|p| p.shows(&e.name, e.is_dir)))
            .filter(|e| {
                f.is_empty() || if smart { e.name.contains(f) } else { e.name.to_lowercase().contains(&fl) }
            })
            .cloned()
            .collect();
        files::sort(&mut v, self.sort, self.sort_rev, self.dirs_first);
        self.entries = v;
        self.place_cursor(keep, old);
    }

    fn place_cursor(&mut self, keep: Option<String>, old: usize) {
        let n = self.entries.len();
        let idx = keep
            .and_then(|k| self.entries.iter().position(|e| e.name == k))
            .unwrap_or(old.min(n.saturating_sub(1)));
        self.state.select((n > 0).then_some(idx));
        if self.visual.is_some_and(|a| a >= n) {
            self.visual = None;
        }
    }

    pub fn update_preview(&mut self) {
        if !self.show_preview {
            return;
        }
        let path = self.current().map(|e| e.path.clone());
        if path == self.preview_path {
            return;
        }
        let p = match self.current() {
            None => Preview::None,
            Some(e) if e.is_dir => match files::list_dir(&e.path) {
                Ok(mut v) => {
                    v.retain(|x| self.show_hidden || !x.hidden());
                    files::sort(&mut v, self.sort, self.sort_rev, self.dirs_first);
                    let total = v.len();
                    v.truncate(files::PREVIEW_LINES);
                    Preview::Dir { entries: v, total }
                }
                Err(e) => Preview::Error(files::err_str(&e)),
            },
            Some(e) => files::preview_file(&e.path, e.size),
        };
        self.preview = p;
        self.preview_path = path;
    }

    fn invalidate_preview(&mut self) {
        self.preview = Preview::None;
        self.preview_path = Some(PathBuf::new());
        self.update_preview();
    }

    fn resolve(&self, s: &str) -> PathBuf {
        files::normalize(&self.cwd.join(files::expand_tilde(s)))
    }

    fn cd(&mut self, target: &Path, record: bool) -> bool {
        let target = files::normalize(&self.cwd.join(target));
        if !target.is_dir() {
            self.err(format!("{}: not a folder", tilde(&target)));
            return false;
        }
        let listing = match files::list_dir(&target) {
            Ok(l) => l,
            Err(e) => {
                self.err(format!("{}: {}", tilde(&target), files::err_str(&e)));
                return false;
            }
        };
        if self.find.is_none() {
            if let Some(e) = self.current() {
                self.cursor_mem.insert(self.cwd.clone(), e.name.clone());
            }
        }
        self.find = None;
        if record && target != self.cwd {
            self.back.push(self.cwd.clone());
            self.fwd.clear();
        }
        self.cwd = target;
        self.listing = listing;
        self.dir_mtime = mtime(&self.cwd);
        self.filter = None;
        self.visual = None;
        self.entries.clear();
        self.state = TableState::default();
        let keep = self.cursor_mem.get(&self.cwd).cloned();
        self.rebuild(keep);
        let _ = std::env::set_current_dir(&self.cwd);
        true
    }

    fn parent(&mut self) {
        let Some(p) = self.cwd.parent().map(Path::to_path_buf) else { return };
        if let Some(name) = self.cwd.file_name() {
            self.cursor_mem.insert(p.clone(), name.to_string_lossy().into_owned());
        }
        self.cd(&p, true);
    }

    /// Re-read the current folder; if it is gone, go to the nearest parent that isn't.
    pub fn reload(&mut self, keep: Option<String>) {
        match files::list_dir(&self.cwd) {
            Ok(l) => {
                self.listing = l;
                self.dir_mtime = mtime(&self.cwd);
                self.rebuild(keep);
                let sel: HashSet<PathBuf> =
                    self.selected.iter().filter(|p| p.symlink_metadata().is_ok()).cloned().collect();
                self.selected = sel;
            }
            Err(_) => {
                let mut p = self.cwd.clone();
                while !p.is_dir() && p.pop() {}
                self.cd(&p, false);
            }
        }
        self.invalidate_preview();
    }

    /// Called about once a second: pick up changes made outside vfm.
    pub fn check_changed(&mut self) {
        if mtime(&self.cwd) != self.dir_mtime {
            self.reload(None);
        }
    }

    pub fn poll_jobs(&mut self) {
        while let Ok(m) = self.job_rx.try_recv() {
            match m {
                JobMsg::Progress(s) => self.job = Some(s),
                JobMsg::Done { kind, summary, errors, last, pairs } => {
                    self.jobs_running = self.jobs_running.saturating_sub(1);
                    if self.jobs_running == 0 {
                        self.job = None;
                    }
                    if !pairs.is_empty() {
                        match kind {
                            JobKind::Copy => {
                                let v = pairs.into_iter().map(|(src, dst)| {
                                    let t = lmtime(&dst);
                                    (src, dst, t)
                                });
                                self.push_undo(UndoOp::Copy(v.collect()), summary.clone());
                            }
                            JobKind::Move => self.push_undo(UndoOp::Move(pairs), summary.clone()),
                            JobKind::Delete | JobKind::Undo => {}
                        }
                    }
                    let summary = match (kind, self.undo_note.take()) {
                        (JobKind::Undo, Some(note)) => format!("{summary}; {note}"),
                        _ => summary,
                    };
                    match errors.first() {
                        None => self.info(summary),
                        Some(e) if errors.len() == 1 => self.err(format!("{summary}; failed: {e}")),
                        Some(e) => self.err(format!("{summary}; {} failed, first: {e}", errors.len())),
                    }
                    if let Some(f) = &mut self.find {
                        let gone: Vec<PathBuf> = self
                            .entries
                            .iter()
                            .filter(|e| e.path.symlink_metadata().is_err())
                            .map(|e| e.path.clone())
                            .collect();
                        f.prune(&gone);
                    }
                    self.reload(last);
                }
            }
        }
    }

    fn start_job(&mut self, job: Job) {
        self.jobs_running += 1;
        self.job = Some("working…".into());
        files::spawn(job, self.job_tx.clone());
    }

    // ------------------------------------------------------------ movement

    fn move_to(&mut self, idx: usize) {
        if self.entries.is_empty() {
            return;
        }
        self.state.select(Some(idx.min(self.entries.len() - 1)));
    }

    fn move_by(&mut self, delta: isize) {
        let i = (self.cur() as isize + delta).max(0) as usize;
        self.move_to(i);
    }

    /// The visual range, else the selection, else `count` entries from the cursor.
    /// Using them up clears the visual range and the selection.
    fn targets(&mut self, count: usize) -> Vec<PathBuf> {
        if let Some((a, b)) = self.visual_range() {
            self.visual = None;
            return self.entries[a..=b.min(self.entries.len() - 1)].iter().map(|e| e.path.clone()).collect();
        }
        if !self.selected.is_empty() {
            let mut v: Vec<PathBuf> = self.selected.drain().collect();
            v.sort();
            return v;
        }
        self.entries.iter().skip(self.cur()).take(count).map(|e| e.path.clone()).collect()
    }

    // ------------------------------------------------------------ keys

    pub fn on_key(&mut self, mut k: KeyEvent) {
        // Esc typed quickly before a key arrives as Alt+key: handle it as both
        if k.modifiers.contains(KeyModifiers::ALT) && matches!(k.code, KeyCode::Char(_)) {
            self.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
            k.modifiers.remove(KeyModifiers::ALT);
        }
        if self.mode == Mode::Normal && !matches!(k.code, KeyCode::Char(':')) {
            // like vim, a message stays until the next key
            if self.pending.is_empty() {
                self.message = None;
            }
        }
        match self.mode {
            Mode::Normal => self.key_normal(k),
            Mode::Help => self.key_help(k),
            Mode::Confirm => self.key_confirm(k),
            Mode::Command | Mode::Filter | Mode::Find | Mode::Rename | Mode::Create | Mode::SaveAs => {
                self.key_cmdline(k)
            }
        }
        self.update_preview();
    }

    fn key_help(&mut self, k: KeyEvent) {
        let g = self.pending == "g";
        self.pending.clear();
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let page = self.page_height.max(2);
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('?') => self.mode = Mode::Normal,
            KeyCode::Char('j') | KeyCode::Down => self.help_scroll += 1,
            KeyCode::Char('k') | KeyCode::Up => self.help_scroll = self.help_scroll.saturating_sub(1),
            KeyCode::Char('d') if ctrl => self.help_scroll += page / 2,
            KeyCode::Char('u') if ctrl => self.help_scroll = self.help_scroll.saturating_sub(page / 2),
            KeyCode::Char('f') if ctrl => self.help_scroll += page,
            KeyCode::PageDown => self.help_scroll += page,
            KeyCode::Char('b') if ctrl => self.help_scroll = self.help_scroll.saturating_sub(page),
            KeyCode::PageUp => self.help_scroll = self.help_scroll.saturating_sub(page),
            KeyCode::Char('G') => self.help_scroll = usize::MAX,
            KeyCode::Char('g') if g => self.help_scroll = 0,
            KeyCode::Char('g') => self.pending.push('g'),
            _ => {}
        }
    }

    fn key_confirm(&mut self, k: KeyEvent) {
        self.mode = Mode::Normal;
        let yes = matches!(k.code, KeyCode::Char('y') | KeyCode::Char('Y'));
        if let Some(target) = self.confirm_pick.take() {
            if yes {
                self.finish_pick(vec![target]);
            } else {
                self.info("not saved; :w name saves under another name");
            }
            return;
        }
        if yes {
            let paths = std::mem::take(&mut self.confirm);
            self.start_job(Job::Delete(paths));
        } else {
            self.confirm.clear();
            self.info("cancelled");
        }
    }

    fn key_normal(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let op = self.pending.chars().find(|c| !c.is_ascii_digit());

        // count prefix
        if op.is_none() {
            if let KeyCode::Char(c) = k.code {
                if !ctrl && c.is_ascii_digit() && (c != '0' || !self.pending.is_empty()) {
                    self.pending.push(c);
                    return;
                }
            }
        }
        let digits: String = self.pending.chars().filter(char::is_ascii_digit).collect();
        let had_count = !digits.is_empty();
        let count = digits.parse::<usize>().unwrap_or(1).max(1);
        self.pending.clear();

        // second key of a two-key command
        if let Some(op) = op {
            let KeyCode::Char(c) = k.code else { return };
            match (op, c) {
                ('g', 'g') => self.move_to(if had_count { count - 1 } else { 0 }),
                ('g', 'h') | ('g', '~') => self.cd_home(),
                ('g', '/' | 'r') => self.jump(Path::new("/")),
                ('g', 'd') => self.cd_xdg("Downloads"),
                ('g', 'f') if self.find.is_some() => self.jump_to_result(false),
                ('g', 'f') => self.err("gf goes to where a // result is; search with // first"),
                ('g', 'c') => {
                    let p = dirs::config_dir().unwrap_or_default();
                    self.jump(&p);
                }
                ('y', 'y') => self.yank(RegKind::Copy, count),
                ('d', 'd') => self.yank(RegKind::Cut, count),
                ('y', 'p') => self.yank_text(|e| e.path.display().to_string(), "path", count),
                ('y', 'n') => self.yank_text(|e| e.name.clone(), "name", count),
                ('y', 'd') => {
                    let s = self.cwd.display().to_string();
                    self.to_clipboard(&s, "folder path");
                }
                ('c', 'w') if self.saving() => self.start_save_as(true),
                ('c', 'w') => self.start_rename(true),
                ('Z', 'Z') | ('Z', 'Q') => self.should_quit = true,
                ('z', 'h') => self.toggle_hidden(),
                ('z', 'p') => self.toggle_preview(),
                ('z', 'f') => self.cycle_pick_filter(),
                ('z', 'n') => {
                    // hide the number column, or bring back the default (hybrid) numbers
                    let on = !(self.relative_number || self.number);
                    self.relative_number = on;
                    self.number = on;
                    self.info(if on { "numbers on" } else { "numbers off (zn or :set rnu nu to bring them back)" });
                }
                ('m', c) => {
                    self.marks.insert(c, self.cwd.clone());
                    self.info(format!("mark '{c}' set"));
                }
                ('\'' | '`', '\'' | '`') => self.jump_back(),
                ('\'' | '`', c) => match self.marks.get(&c).cloned() {
                    Some(p) => self.jump(&p),
                    None => self.err(format!("mark not set: {c}")),
                },
                _ => {}
            }
            return;
        }

        // operators act on the visual range at once
        if self.visual.is_some() {
            match k.code {
                KeyCode::Char('y') => return self.yank(RegKind::Copy, 1),
                KeyCode::Char('d') | KeyCode::Char('x') => return self.yank(RegKind::Cut, 1),
                KeyCode::Char(' ') | KeyCode::Char('v') => {
                    if let Some((a, b)) = self.visual_range() {
                        let paths: Vec<PathBuf> = self.entries[a..=b].iter().map(|e| e.path.clone()).collect();
                        self.selected.extend(paths);
                    }
                    self.visual = None;
                    return;
                }
                _ => {}
            }
        }

        let page = self.page_height.max(2);
        match k.code {
            KeyCode::Char('d') if ctrl => self.move_by((page / 2) as isize * count as isize),
            KeyCode::Char('u') if ctrl => self.move_by(-((page / 2) as isize) * count as isize),
            KeyCode::Char('f') if ctrl => self.move_by(page as isize * count as isize),
            KeyCode::PageDown => self.move_by(page as isize * count as isize),
            KeyCode::Char('b') if ctrl => self.move_by(-(page as isize) * count as isize),
            KeyCode::PageUp => self.move_by(-(page as isize) * count as isize),
            KeyCode::Char('e') if ctrl => self.move_by(count as isize),
            KeyCode::Char('y') if ctrl => self.move_by(-(count as isize)),
            KeyCode::Char('o') if ctrl => self.history_back(),
            KeyCode::Tab => self.history_fwd(),
            KeyCode::Char('i') if ctrl => self.history_fwd(),
            KeyCode::Char('r') if ctrl => {
                self.reload(None);
                self.info("reloaded");
            }
            KeyCode::Char('l') if ctrl => self.reload(None),
            KeyCode::Char('c') if ctrl => {
                self.visual = None;
                self.info("Type  :q  and press <Enter> to quit");
            }
            KeyCode::Char('g') if ctrl => self.file_info(),
            _ if ctrl => {}

            KeyCode::Char('j') | KeyCode::Down => self.move_by(count as isize),
            KeyCode::Char('k') | KeyCode::Up => self.move_by(-(count as isize)),
            KeyCode::Char('G') | KeyCode::End => {
                if had_count {
                    self.move_to(count - 1)
                } else {
                    self.move_to(usize::MAX)
                }
            }
            KeyCode::Home => self.move_to(0),
            KeyCode::Char('H') => self.move_to(self.state.offset()),
            KeyCode::Char('L') => {
                let last = (self.state.offset() + page).saturating_sub(1);
                self.move_to(last.min(self.entries.len().saturating_sub(1)));
            }
            KeyCode::Char('M') => {
                let vis = page.min(self.entries.len().saturating_sub(self.state.offset()));
                self.move_to(self.state.offset() + vis.saturating_sub(1) / 2);
            }
            KeyCode::Char('h') | KeyCode::Left | KeyCode::Backspace | KeyCode::Char('-')
                if self.find.is_some() =>
            {
                self.exit_find()
            }
            KeyCode::Char('l') | KeyCode::Right | KeyCode::Enter if self.find.is_some() => self.jump_to_result(true),
            KeyCode::Char('h') | KeyCode::Left | KeyCode::Backspace | KeyCode::Char('-') => {
                for _ in 0..count {
                    self.parent();
                }
            }
            KeyCode::Char('l') | KeyCode::Right | KeyCode::Enter => self.open(),
            KeyCode::Char('~') => self.cd_home(),

            KeyCode::Char(c @ ('g' | 'y' | 'd' | 'c' | 'Z' | 'z' | 'm' | '\'' | '`')) => {
                self.pending = format!("{}{c}", if had_count { digits.as_str() } else { "" });
            }

            KeyCode::Char(' ') => {
                for _ in 0..count {
                    if let Some(p) = self.current().map(|e| e.path.clone()) {
                        if !self.selected.remove(&p) {
                            self.selected.insert(p);
                        }
                    }
                    self.move_by(1);
                }
            }
            KeyCode::Char('V') | KeyCode::Char('v') => {
                self.visual = if self.visual.is_some() { None } else { Some(self.cur()) };
            }
            KeyCode::Char('u') => {
                for _ in 0..count {
                    self.undo();
                    if self.jobs_running > 0 {
                        break; // a move/copy undo runs in the background; one at a time
                    }
                }
            }
            // a file manager's Back button: every folder you were in, h/l steps included
            KeyCode::Char('U') => self.history_back(),
            KeyCode::Char('*') => {
                // invert the selection in this folder
                for e in &self.entries {
                    if !self.selected.remove(&e.path) {
                        self.selected.insert(e.path.clone());
                    }
                }
            }
            KeyCode::Esc => {
                if self.visual.is_some() {
                    self.visual = None;
                } else if self.find.is_some() {
                    self.exit_find();
                } else if self.filter.is_some() {
                    self.filter = None;
                    self.rebuild(None);
                } else {
                    self.selected.clear();
                }
            }

            KeyCode::Char('p') | KeyCode::Char('P') => self.paste(),
            KeyCode::Char('D') | KeyCode::Delete => {
                let t = self.targets(count);
                self.ask_delete(t);
            }
            KeyCode::Char('x') => self.yank(RegKind::Cut, count),
            KeyCode::Char('r') if self.saving() => self.start_save_as(false),
            KeyCode::Char('r') => self.start_rename(false),
            KeyCode::Char('a') => {
                self.enter_cmdline(Mode::Create, "");
            }
            KeyCode::Char('e') => self.edit(count),
            KeyCode::Char('o') => self.open_external(count),

            KeyCode::Char('.') => self.toggle_hidden(),
            KeyCode::Char('s') => {
                self.sort = self.sort.next();
                self.rebuild(None);
                self.invalidate_preview();
                self.info(format!("sort: {}", self.sort.label()));
            }
            KeyCode::Char('S') => {
                self.sort_rev = !self.sort_rev;
                self.rebuild(None);
                self.invalidate_preview();
            }
            KeyCode::Char('/') if self.find.is_some() => {
                let q = self.find.as_ref().map(|f| f.query.clone()).unwrap_or_default();
                self.enter_cmdline(Mode::Find, &q);
            }
            KeyCode::Char('/') => {
                let f = self.filter.clone().unwrap_or_default();
                self.enter_cmdline(Mode::Filter, &f);
            }
            KeyCode::Char(':') => self.enter_cmdline(Mode::Command, ""),
            KeyCode::Char('!') => self.enter_cmdline(Mode::Command, "!"),
            KeyCode::Char('?') | KeyCode::F(1) => {
                self.help_scroll = 0;
                self.mode = Mode::Help;
            }
            KeyCode::Char('q') => self.should_quit = true,
            _ => {}
        }
    }

    fn open(&mut self) {
        let Some(e) = self.current().cloned() else { return };
        if !e.is_dir && self.pick.is_some() {
            return self.pick_file(e.path);
        }
        if e.is_dir {
            self.cd(&e.path, true);
        } else if e.broken {
            self.err(format!("{}: broken link", e.name));
        } else {
            self.spawn_detached(&e.path);
        }
    }

    fn open_external(&mut self, count: usize) {
        for p in self.targets(count) {
            self.spawn_detached(&p);
        }
    }

    /// Open with the desktop's default app, without taking over the terminal.
    fn spawn_detached(&mut self, path: &Path) {
        let res = Command::new("xdg-open")
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        match res {
            Ok(mut child) => {
                std::thread::spawn(move || child.wait());
                self.info(format!("opened {}", path.file_name().unwrap_or_default().to_string_lossy()));
            }
            Err(e) => self.err(format!("xdg-open: {}", files::err_str(&e))),
        }
    }

    fn edit(&mut self, count: usize) {
        let paths = self.targets(count);
        self.edit_paths(paths);
    }

    fn edit_paths(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let editor = std::env::var("VISUAL")
            .or_else(|_| std::env::var("EDITOR"))
            .unwrap_or_else(|_| "vi".into());
        let mut parts = editor.split_whitespace().map(String::from);
        let program = parts.next().unwrap_or_else(|| "vi".into());
        let mut args: Vec<String> = parts.collect();
        args.extend(paths.iter().map(|p| p.display().to_string()));
        self.external = Some(External { program, args, env: vec![], wait: false });
    }

    fn cd_home(&mut self) {
        if let Some(h) = dirs::home_dir() {
            self.jump(&h);
        }
    }

    fn cd_xdg(&mut self, name: &str) {
        let p = dirs::download_dir()
            .filter(|_| name == "Downloads")
            .or_else(|| dirs::home_dir().map(|h| h.join(name)));
        if let Some(p) = p {
            self.jump(&p);
        }
    }

    fn push_undo(&mut self, op: UndoOp, what: String) {
        self.undo.push((op, what));
        if self.undo.len() > UNDO_LEVELS {
            self.undo.remove(0);
        }
    }

    /// `u`: reverse the newest paste, rename or new file.
    fn undo(&mut self) {
        if self.jobs_running > 0 {
            return self.err("wait for the running copy/move to finish first");
        }
        let Some((op, what)) = self.undo.pop() else {
            return self.err("already at oldest change");
        };
        let left = self.undo.len();
        let more = if left == 0 { String::new() } else { format!(" ({left} more to undo)") };
        match op {
            UndoOp::Move(pairs) => {
                // back from where each item went to where it came from
                self.undo_note = (!more.is_empty()).then(|| more.trim().to_string());
                self.start_job(Job::MoveBack(pairs.into_iter().map(|(from, to)| (to, from)).collect()));
            }
            UndoOp::Copy(items) => {
                let mut remove = vec![];
                let mut kept = vec![];
                for (orig, copy, t) in items {
                    let name = copy.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    if copy.symlink_metadata().is_err() {
                        continue; // already gone
                    }
                    if orig.symlink_metadata().is_err() {
                        kept.push(format!("{name} (the original is gone)"));
                    } else if lmtime(&copy) != t {
                        kept.push(format!("{name} (changed since)"));
                    } else {
                        remove.push(copy);
                    }
                }
                let note = match kept.len() {
                    0 => None,
                    _ => Some(format!("kept {}", kept.join(", "))),
                };
                if remove.is_empty() {
                    return self.err(format!(
                        "can't undo \"{what}\": {}",
                        note.unwrap_or("the copies are gone".into())
                    ));
                }
                let note = [note, (!more.is_empty()).then(|| more.trim().to_string())];
                let note: Vec<String> = note.into_iter().flatten().collect();
                self.undo_note = (!note.is_empty()).then(|| note.join("; "));
                self.start_job(Job::RemoveCopies(remove));
            }
            UndoOp::Rename { from, to } => match files::move_path(&to, &from) {
                Ok(()) => {
                    let name = from.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    let keep = if let Some(f) = &mut self.find {
                        let rel = from.strip_prefix(&f.root).unwrap_or(&from).to_string_lossy().into_owned();
                        if let Some(mut ne) = Entry::from_path(from.clone()) {
                            ne.name = rel.clone();
                            f.replace(&to, ne);
                        }
                        Some(rel)
                    } else {
                        (from.parent() == Some(&self.cwd)).then_some(name.clone())
                    };
                    self.reload(keep);
                    self.info(format!("undo: renamed back to '{name}'{more}"));
                }
                Err(e) => self.err(format!("can't undo \"{what}\": {e}")),
            },
            UndoOp::Create { top, file } => {
                if top.symlink_metadata().is_err() {
                    return self.info(format!("undo: \"{what}\" is already gone{more}"));
                }
                if !files::untouched(&top, file.as_deref()) {
                    return self.err(format!("can't undo \"{what}\": it has content now, so it was kept"));
                }
                let res = if top.is_dir() { std::fs::remove_dir_all(&top) } else { std::fs::remove_file(&top) };
                match res {
                    Ok(()) => {
                        self.reload(None);
                        self.info(format!("undo: removed {}{more}", what.trim_start_matches("created ")));
                    }
                    Err(e) => self.err(format!("can't undo \"{what}\": {}", files::err_str(&e))),
                }
            }
        }
    }

    /// cd that `U` can return from.
    fn jump(&mut self, target: &Path) {
        let from = self.cwd.clone();
        if self.cd(target, true) && self.cwd != from {
            self.jumps.push(from);
            if self.jumps.len() > UNDO_LEVELS {
                self.jumps.remove(0);
            }
        }
    }

    /// `''`: back to the folder you were in before the last jump.
    fn jump_back(&mut self) {
        while let Some(p) = self.jumps.pop() {
            if p != self.cwd && self.cd(&p, true) {
                return self.info(format!("back to {}", tilde(&self.cwd)));
            }
        }
        self.err("no earlier jump to go back to ('' goes back past :cd, marks, gh, // and the like)");
    }

    fn history_back(&mut self) {
        while let Some(p) = self.back.pop() {
            let here = self.cwd.clone();
            if self.cd(&p, false) {
                self.fwd.push(here);
                return;
            }
        }
        self.err("already at oldest folder");
    }

    fn history_fwd(&mut self) {
        while let Some(p) = self.fwd.pop() {
            let here = self.cwd.clone();
            if self.cd(&p, false) {
                self.back.push(here);
                return;
            }
        }
        self.err("already at newest folder");
    }

    fn toggle_hidden(&mut self) {
        self.show_hidden = !self.show_hidden;
        if let Some(q) = self.find.as_ref().map(|f| f.query.clone()) {
            // the walk skipped (or included) hidden files: search again
            self.start_find(q);
        }
        self.rebuild(None);
        self.invalidate_preview();
        self.info(if self.show_hidden { "showing hidden files" } else { "hiding hidden files" });
    }

    fn toggle_preview(&mut self) {
        self.show_preview = !self.show_preview;
        self.invalidate_preview();
    }

    fn file_info(&mut self) {
        let Some(e) = self.current().cloned() else { return };
        let mut s = format!(
            "\"{}\"  {}  {}  {}",
            tilde(&e.path),
            files::perms(&e),
            files::human_bytes(e.size),
            files::full_time(e.mtime)
        );
        if e.is_link {
            if let Ok(t) = std::fs::read_link(&e.path) {
                s.push_str(&format!("  → {}", t.display()));
            }
        }
        self.info(s);
    }

    // ------------------------------------------------------------ file ops

    fn yank(&mut self, kind: RegKind, count: usize) {
        let paths = self.targets(count);
        if paths.is_empty() {
            return;
        }
        let what = describe(&paths);
        let verb = if kind == RegKind::Copy { "yanked" } else { "cut" };
        self.info(format!("{what} {verb}, p to paste"));
        self.register = Some(Register { kind, paths });
    }

    fn paste(&mut self) {
        let Some(reg) = &self.register else {
            return self.err("nothing to paste (yy to copy, dd to cut)");
        };
        let job = match reg.kind {
            RegKind::Copy => Job::Copy(reg.paths.clone(), self.cwd.clone()),
            RegKind::Cut => Job::Move(reg.paths.clone(), self.cwd.clone()),
        };
        if reg.kind == RegKind::Cut {
            self.register = None;
        }
        self.start_job(job);
    }

    fn ask_delete(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        self.confirm_prompt = format!("delete {} permanently? [y/N]", describe(&paths));
        self.confirm = paths;
        self.mode = Mode::Confirm;
    }

    fn start_rename(&mut self, clear: bool) {
        let Some(e) = self.current() else { return };
        let name = if clear { String::new() } else { e.name.clone() };
        // cursor before the extension, so `r` + typing renames the stem
        let pos = match e.ext() {
            "" => name.len(),
            ext if !clear => name.len() - ext.len() - 1,
            _ => 0,
        };
        self.enter_cmdline(Mode::Rename, &name);
        self.cmd_pos = pos;
    }

    fn rename_to(&mut self, new: &str) {
        let Some(e) = self.current().cloned() else { return };
        let new = new.trim();
        if new.is_empty() || new == e.name {
            return;
        }
        let dest = self.resolve(new);
        if dest.symlink_metadata().is_ok() {
            return self.err(format!("{new}: already exists"));
        }
        match std::fs::rename(&e.path, &dest) {
            Ok(()) => {
                self.push_undo(
                    UndoOp::Rename { from: e.path.clone(), to: dest.clone() },
                    format!("renamed '{}' to '{new}'", e.name),
                );
                if let Some(f) = &mut self.find {
                    if let Some(mut ne) = Entry::from_path(dest.clone()) {
                        ne.name = dest.strip_prefix(&f.root).unwrap_or(&dest).to_string_lossy().into_owned();
                        let keep = ne.name.clone();
                        f.replace(&e.path, ne);
                        self.reload(Some(keep));
                        return self.info(format!("renamed to {new}"));
                    }
                }
                let keep = (dest.parent() == Some(&self.cwd))
                    .then(|| dest.file_name().map(|n| n.to_string_lossy().into_owned()))
                    .flatten();
                self.reload(keep);
                self.info(format!("renamed to {new}"));
            }
            Err(err) => self.err(format!("rename: {}", files::err_str(&err))),
        }
    }

    fn create(&mut self, name: &str, dir: bool) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        let dir = dir || name.ends_with('/');
        let path = self.resolve(name);
        if path.symlink_metadata().is_ok() {
            return self.err(format!("{name}: already exists"));
        }
        // the first folder (or the file) that doesn't exist yet: undo removes from there
        let mut top = path.clone();
        while let Some(parent) = top.parent() {
            if parent.symlink_metadata().is_ok() {
                break;
            }
            top = parent.to_path_buf();
        }
        let res = if dir {
            std::fs::create_dir_all(&path)
        } else {
            path.parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|_| std::fs::File::create_new(&path).map(|_| ()))
        };
        match res {
            Ok(()) => {
                let what = if dir { format!("{}/", name.trim_end_matches('/')) } else { name.to_string() };
                let file = (!dir).then(|| path.clone());
                self.push_undo(UndoOp::Create { top, file }, format!("created {what}"));
                // put the cursor on what was made (or on its top folder, for a/b/c)
                let rel = path.strip_prefix(&self.cwd).ok();
                let keep = rel
                    .and_then(|r| r.components().next())
                    .map(|c| c.as_os_str().to_string_lossy().into_owned());
                self.reload(keep);
                self.info(format!("created {}", if dir { format!("{}/", name.trim_end_matches('/')) } else { name.into() }));
            }
            Err(e) => self.err(format!("{name}: {}", files::err_str(&e))),
        }
    }

    fn yank_text(&mut self, f: impl Fn(&Entry) -> String, what: &str, count: usize) {
        let paths = self.targets(count);
        let text: Vec<String> = paths
            .iter()
            .filter_map(|p| Entry::from_path(p.clone()))
            .map(|e| f(&e))
            .collect();
        if text.is_empty() {
            return;
        }
        let what = if text.len() > 1 { format!("{} {what}s", text.len()) } else { what.to_string() };
        self.to_clipboard(&text.join("\n"), &what);
    }

    /// wl-copy, xclip or xsel if there is one, else OSC 52 through the terminal.
    fn to_clipboard(&mut self, text: &str, what: &str) {
        let tools: &[(&str, &[&str], &str)] = &[
            ("wl-copy", &[], "WAYLAND_DISPLAY"),
            ("xclip", &["-selection", "clipboard"], "DISPLAY"),
            ("xsel", &["-b", "-i"], "DISPLAY"),
        ];
        for (prog, args, env) in tools {
            if std::env::var_os(env).is_none() {
                continue;
            }
            let Ok(mut child) = Command::new(prog)
                .args(*args)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            else {
                continue;
            };
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            std::thread::spawn(move || child.wait());
            return self.info(format!("copied {what} to clipboard"));
        }
        let mut out = std::io::stdout();
        let _ = write!(out, "\x1b]52;c;{}\x07", base64(text.as_bytes()));
        let _ = out.flush();
        self.info(format!("copied {what} to clipboard (via terminal)"));
    }

    // ------------------------------------------------------------ command line

    fn enter_cmdline(&mut self, mode: Mode, initial: &str) {
        self.mode = mode;
        self.cmd = initial.to_string();
        self.cmd_pos = self.cmd.len();
        self.history_idx = None;
        self.pending.clear();
        self.message = None;
    }

    fn prev_boundary(&self) -> Option<usize> {
        self.cmd[..self.cmd_pos].char_indices().next_back().map(|(i, _)| i)
    }

    fn next_boundary(&self) -> Option<usize> {
        self.cmd[self.cmd_pos..].chars().next().map(|c| self.cmd_pos + c.len_utf8())
    }

    fn set_cmdline(&mut self, s: String) {
        self.cmd = s;
        self.cmd_pos = self.cmd.len();
    }

    fn key_cmdline(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let mode = self.mode;
        match k.code {
            KeyCode::Esc => self.cancel_line(mode),
            KeyCode::Char('c') if ctrl => self.cancel_line(mode),
            KeyCode::Enter => {
                self.mode = Mode::Normal;
                let line = std::mem::take(&mut self.cmd);
                match mode {
                    Mode::Command => {
                        if !line.trim().is_empty() {
                            self.history.retain(|h| h != &line);
                            self.history.push(line.clone());
                        }
                        self.execute(&line);
                    }
                    Mode::Filter => {
                        if line.is_empty() {
                            self.filter = None;
                            self.rebuild(None);
                        }
                    }
                    Mode::Find => {
                        if line.trim().is_empty() {
                            self.exit_find();
                        }
                    }
                    Mode::Rename => self.rename_to(&line),
                    Mode::SaveAs => self.save_as(&line),
                    Mode::Create => self.create(&line, false),
                    _ => {}
                }
            }
            KeyCode::Backspace => {
                if self.cmd.is_empty() {
                    self.cancel_line(mode);
                } else if let Some(i) = self.prev_boundary() {
                    self.cmd.remove(i);
                    self.cmd_pos = i;
                }
            }
            KeyCode::Delete => {
                if self.cmd_pos < self.cmd.len() {
                    self.cmd.remove(self.cmd_pos);
                }
            }
            KeyCode::Left => {
                if let Some(i) = self.prev_boundary() {
                    self.cmd_pos = i;
                }
            }
            KeyCode::Right => {
                if let Some(i) = self.next_boundary() {
                    self.cmd_pos = i;
                }
            }
            KeyCode::Char('b') if ctrl => self.cmd_pos = 0,
            KeyCode::Home => self.cmd_pos = 0,
            KeyCode::Char('e') if ctrl => self.cmd_pos = self.cmd.len(),
            KeyCode::End => self.cmd_pos = self.cmd.len(),
            KeyCode::Char('u') if ctrl => {
                self.cmd.drain(..self.cmd_pos);
                self.cmd_pos = 0;
            }
            KeyCode::Char('w') if ctrl => {
                let before = &self.cmd[..self.cmd_pos];
                let trimmed = before.trim_end_matches(' ');
                let start = trimmed.rfind([' ', '/']).map(|i| i + 1).unwrap_or(0);
                let start = if start == trimmed.len() && start > 0 { start - 1 } else { start };
                self.cmd.drain(start..self.cmd_pos);
                self.cmd_pos = start;
            }
            // in the // prompt: pick a result without leaving it, or go to its folder
            KeyCode::Up if mode == Mode::Find => self.move_by(-1),
            KeyCode::Down if mode == Mode::Find => self.move_by(1),
            KeyCode::Char('p') if ctrl && mode == Mode::Find => self.move_by(-1),
            KeyCode::Char('n') if ctrl && mode == Mode::Find => self.move_by(1),
            KeyCode::Tab if mode == Mode::Find => {
                self.mode = Mode::Normal;
                self.jump_to_result(false);
            }
            KeyCode::Up | KeyCode::Down if mode == Mode::Command => {
                if self.history.is_empty() {
                    return;
                }
                let n = self.history.len();
                let idx = match (self.history_idx, k.code) {
                    (None, KeyCode::Up) => Some(n - 1),
                    (None, _) => None,
                    (Some(i), KeyCode::Up) => Some(i.saturating_sub(1)),
                    (Some(i), _) if i + 1 < n => Some(i + 1),
                    (Some(_), _) => None,
                };
                self.history_idx = idx;
                let s = idx.map(|i| self.history[i].clone()).unwrap_or_default();
                self.set_cmdline(s);
            }
            KeyCode::Tab => self.complete(),
            // `/` then `/`: switch from filtering this folder to finding below it
            KeyCode::Char('/') if mode == Mode::Filter && self.cmd.is_empty() => {
                self.filter = None;
                self.start_find(String::new());
                self.mode = Mode::Find;
            }
            KeyCode::Char(c) if !ctrl => {
                self.cmd.insert(self.cmd_pos, c);
                self.cmd_pos += c.len_utf8();
            }
            _ => {}
        }
        if self.mode == Mode::Find && mode == Mode::Find {
            if let Some(f) = &mut self.find {
                if f.query != self.cmd {
                    f.query = self.cmd.clone();
                    self.rebuild(None);
                    self.move_to(0);
                }
            }
        }
        if self.mode == Mode::Filter && mode == Mode::Filter {
            self.filter = (!self.cmd.is_empty()).then(|| self.cmd.clone());
            self.rebuild(None);
            if self.filter.is_some() {
                // jump to the first match, like incsearch
                self.move_to(0);
            }
        }
    }

    fn cancel_line(&mut self, mode: Mode) {
        self.mode = Mode::Normal;
        match mode {
            Mode::Filter => {
                self.filter = None;
                self.rebuild(None);
            }
            Mode::Find => self.exit_find(),
            _ => {}
        }
    }

    // ------------------------------------------------------------ find

    pub fn start_find(&mut self, query: String) {
        let ignore = self.find_ignore.clone();
        self.find = Some(Find::start(self.cwd.clone(), query, self.show_hidden, ignore));
        self.visual = None;
        self.entries.clear();
        self.state = TableState::default();
        self.rebuild(None);
    }

    pub fn exit_find(&mut self) {
        if self.find.take().is_some() {
            self.visual = None;
            self.entries.clear();
            self.state = TableState::default();
            let keep = self.cursor_mem.get(&self.cwd).cloned();
            self.rebuild(keep);
        }
    }

    pub fn find_busy(&self) -> bool {
        self.find.as_ref().is_some_and(|f| !f.done)
    }

    /// Called from the main loop: show what the walker has found so far,
    /// at most ~6 times a second while it is still going.
    pub fn poll_find(&mut self) {
        let Some(f) = &mut self.find else { return };
        if !f.done && self.find_shown.elapsed() < std::time::Duration::from_millis(150) {
            return;
        }
        if f.poll() {
            self.find_shown = std::time::Instant::now();
            // stay on the first result while results stream in, unless the user moved
            let at_top = self.cur() == 0;
            self.rebuild(None);
            if at_top {
                self.move_to(0);
            }
            self.update_preview();
        }
    }

    /// l / Enter on a find result: go into a folder, or to a file's folder with the cursor on it.
    /// `into`: a folder result opens the folder itself (l / Enter). Otherwise
    /// (gf, Tab in the // prompt) go to the folder that holds the result, for
    /// files and folders alike.
    fn jump_to_result(&mut self, into: bool) {
        let Some(e) = self.current().cloned() else { return };
        let (dir, focus) = if into && e.is_dir {
            (e.path.clone(), None)
        } else {
            let dir = e.path.parent().map(Path::to_path_buf).unwrap_or(self.cwd.clone());
            (dir, e.path.file_name().map(|n| n.to_string_lossy().into_owned()))
        };
        self.find = None;
        // with no entries, cd won't remember a result's relative path as this folder's
        // cursor; keep what it had remembered before the search instead
        let from = self.cwd.clone();
        let here = self.cursor_mem.get(&from).cloned();
        self.entries.clear();
        if let Some(name) = &focus {
            self.cursor_mem.insert(dir.clone(), name.clone());
        }
        self.jump(&dir);
        if self.cwd != from {
            if let Some(name) = here {
                self.cursor_mem.insert(from, name);
            }
        } else {
            // the result was right here: cd re-listed, now put the cursor on it
            self.rebuild(focus);
        }
        if !into || !e.is_dir {
            self.info(format!("{} is in {}", e.name.rsplit('/').next().unwrap_or(&e.name), tilde(&self.cwd)));
        }
    }

    /// Tab: complete a command name or a path, as far as it is unambiguous.
    fn complete(&mut self) {
        if self.cmd_pos != self.cmd.len() {
            return;
        }
        let line = self.cmd.clone();
        let (head, word, dirs_only) = match self.mode {
            Mode::Command if line.starts_with('!') => match line.rfind(' ') {
                Some(i) => (line[..=i].to_string(), line[i + 1..].to_string(), false),
                None => return,
            },
            Mode::Command => match line.find(' ') {
                Some(i) => (line[..=i].to_string(), line[i + 1..].to_string(), line[..i].trim() == "cd"),
                None => {
                    let m: Vec<&str> = COMMANDS.iter().copied().filter(|c| c.starts_with(&line)).collect();
                    match m.as_slice() {
                        [] => {}
                        [one] => self.set_cmdline(format!("{one} ")),
                        many => self.info(many.join("  ")),
                    }
                    return;
                }
            },
            Mode::Rename | Mode::Create => (String::new(), line.clone(), false),
            _ => return,
        };
        let expanded = files::expand_tilde(&word);
        let (dir_part, prefix) = match expanded.rfind('/') {
            Some(i) => (&expanded[..=i], &expanded[i + 1..]),
            None => ("", expanded.as_str()),
        };
        let dir = if dir_part.is_empty() { self.cwd.clone() } else { self.resolve(dir_part) };
        let Ok(rd) = std::fs::read_dir(&dir) else { return };
        let mut matches: Vec<(String, bool)> = rd
            .filter_map(|e| e.ok())
            .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path().is_dir()))
            .filter(|(n, d)| {
                n.starts_with(prefix)
                    && (!dirs_only || *d)
                    && (self.show_hidden || prefix.starts_with('.') || !n.starts_with('.'))
            })
            .collect();
        matches.sort_by(|a, b| files::natural_cmp(&a.0, &b.0));
        if matches.is_empty() {
            return;
        }
        let mut done = matches[0].0.clone();
        for (m, _) in &matches[1..] {
            let common = done.chars().zip(m.chars()).take_while(|(a, b)| a == b).count();
            done = done.chars().take(common).collect();
        }
        if matches.len() == 1 && matches[0].1 {
            done.push('/');
        }
        if matches.len() > 1 {
            let names: Vec<String> =
                matches.iter().take(40).map(|(n, d)| if *d { format!("{n}/") } else { n.clone() }).collect();
            self.info(names.join("  "));
        }
        let word_dir = word.rfind('/').map(|i| &word[..=i]).unwrap_or("");
        self.set_cmdline(format!("{head}{word_dir}{done}"));
    }

    pub fn execute(&mut self, line: &str) {
        let line = line.trim();
        if line.is_empty() {
            return;
        }
        if let Some(cmd) = line.strip_prefix('!') {
            return self.shell(cmd.trim());
        }
        if let Ok(n) = line.parse::<usize>() {
            return self.move_to(n.saturating_sub(1));
        }
        let (cmd, arg) = match line.split_once(char::is_whitespace) {
            Some((c, a)) => (c, a.trim()),
            None => (line, ""),
        };
        match cmd {
            // picker mode: :w chooses, :q cancels
            "w" | "write" | "wq" | "x" | "pick" if self.pick.is_some() => self.pick_accept(arg),
            "w" | "write" => self.err("nothing to write: vfm writes files as you go"),
            "q" | "q!" | "quit" | "qa" | "qa!" | "wq" | "x" => self.should_quit = true,
            "cd" => match arg {
                "" => self.cd_home(),
                // like the shell's cd -: the folder you were in before this one
                "-" => self.history_back(),
                _ => {
                    let p = self.resolve(arg);
                    self.jump(&p);
                }
            },
            "U" | "back" => self.history_back(),
            "forward" | "fwd" => self.history_fwd(),
            "u" | "un" | "undo" => self.undo(),
            "e" | "edit" => {
                if arg.is_empty() {
                    return self.edit(1);
                }
                let p = self.resolve(arg);
                if p.is_dir() {
                    // :e on a folder goes there, like netrw
                    self.jump(&p);
                } else {
                    self.edit_paths(vec![p]);
                }
            }
            "mkdir" | "md" => self.create(arg, true),
            "touch" | "new" => self.create(arg, false),
            "mv" | "rename" | "ren" => {
                if arg.is_empty() {
                    self.start_rename(false);
                } else {
                    self.rename_to(arg);
                }
            }
            "rm" | "delete" | "del" => {
                let t = self.targets(1);
                self.ask_delete(t);
            }
            "rm!" | "delete!" => {
                let t = self.targets(1);
                if !t.is_empty() {
                    self.start_job(Job::Delete(t));
                }
            }
            "paste" | "pu" | "put" => self.paste(),
            "open" => {
                if arg.is_empty() {
                    self.open_external(1);
                } else {
                    let p = self.resolve(arg);
                    self.spawn_detached(&p);
                }
            }
            "sh" | "shell" | "term" => {
                let program = std::env::var("SHELL").unwrap_or_else(|_| "sh".into());
                self.external = Some(External { program, args: vec![], env: self.shell_env(), wait: false });
            }
            "set" | "se" => {
                if arg.is_empty() {
                    let mut s = format!(
                        "sort={}{}{}{}",
                        self.sort.label(),
                        if self.sort_rev { " reverse" } else { "" },
                        if self.show_hidden { " hidden" } else { " nohidden" },
                        if self.dirs_first { " dirsfirst" } else { " nodirsfirst" },
                    );
                    s.push_str(if self.show_preview { " preview" } else { " nopreview" });
                    s.push_str(if self.relative_number { " relativenumber" } else { " norelativenumber" });
                    s.push_str(if self.number { " number" } else { " nonumber" });
                    return self.info(s);
                }
                // terminal= is a command with arguments: it takes the rest of the line
                let (words, terminal) = match arg.find("terminal=") {
                    Some(i) if i == 0 || arg[..i].ends_with(' ') => (&arg[..i], Some(&arg[i..])),
                    _ => (arg, None),
                };
                for a in words.split_whitespace().chain(terminal) {
                    if let Err(e) = self.set_option(a) {
                        return self.err(e);
                    }
                }
                self.rebuild(None);
                self.invalidate_preview();
            }
            "sort" => match Sort::parse(arg) {
                Some(s) => {
                    self.sort = s;
                    self.rebuild(None);
                    self.invalidate_preview();
                }
                None => self.err("sort by: name, time, size or ext"),
            },
            "filter" => {
                self.filter = (!arg.is_empty()).then(|| arg.to_string());
                self.rebuild(None);
            }
            "find" | "fd" | "fi" => {
                self.start_find(arg.to_string());
                if arg.is_empty() {
                    self.enter_cmdline(Mode::Find, "");
                }
            }
            "h" | "help" => {
                self.help_scroll = 0;
                self.mode = Mode::Help;
            }
            _ => self.err(format!("not a command: {cmd}")),
        }
    }

    fn set_option(&mut self, a: &str) -> Result<(), String> {
        if let Some((k, v)) = a.split_once('=') {
            return match k {
                "findignore" | "fi" => {
                    self.find_ignore = v.split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect();
                    Ok(())
                }
                // read by `vfm --dbus`: the terminal its windows open in
                "terminal" => Ok(()),
                "sort" => {
                    self.sort = Sort::parse(v).ok_or(format!("sort by: name, time, size or ext, not {v}"))?;
                    Ok(())
                }
                _ => Err(format!("unknown option: {k}")),
            };
        }
        let (name, val) = if let Some(n) = a.strip_suffix('!') {
            (n, None)
        } else if let Some(n) = a.strip_prefix("inv") {
            (n, None)
        } else if let Some(n) = a.strip_prefix("no") {
            (n, Some(false))
        } else {
            (a, Some(true))
        };
        let slot = match name {
            "hidden" | "hid" => &mut self.show_hidden,
            "preview" => &mut self.show_preview,
            "dirsfirst" => &mut self.dirs_first,
            "reverse" | "rev" => &mut self.sort_rev,
            "relativenumber" | "rnu" => &mut self.relative_number,
            "number" | "nu" => &mut self.number,
            _ => return Err(format!("unknown option: {name}")),
        };
        *slot = val.unwrap_or(!*slot);
        Ok(())
    }

    // ------------------------------------------------------------ picker mode

    fn saving(&self) -> bool {
        self.pick.as_ref().is_some_and(|p| p.kind == PickKind::Save)
    }

    fn finish_pick(&mut self, paths: Vec<PathBuf>) {
        if let Some(p) = &mut self.pick {
            p.result = Some(paths);
        }
        self.should_quit = true;
    }

    /// Enter on a file
    fn pick_file(&mut self, path: PathBuf) {
        let Some(p) = &self.pick else { return };
        match p.kind {
            PickKind::Open if p.directory => self.err("choosing a folder: go into it and :w"),
            PickKind::Open if p.multiple && !self.selected.is_empty() => self.pick_accept(""),
            PickKind::Open => self.finish_pick(vec![path]),
            PickKind::Save => self.save_to(path),
            PickKind::SaveFiles => self.err("choosing a folder to save into: go into it and :w"),
        }
    }

    /// `:w [name]`
    fn pick_accept(&mut self, arg: &str) {
        let Some(p) = &self.pick else { return };
        let (kind, multiple, directory, name) = (p.kind, p.multiple, p.directory, p.name.clone());
        match kind {
            PickKind::Save => {
                let name = if arg.is_empty() { name } else { arg.to_string() };
                if name.is_empty() {
                    return self.err("give it a name: :w name");
                }
                let target = self.resolve(&name);
                self.save_to(target);
            }
            PickKind::SaveFiles => {
                let dir = if arg.is_empty() { self.cwd.clone() } else { self.resolve(arg) };
                if !dir.is_dir() {
                    return self.err(format!("{}: not a folder", tilde(&dir)));
                }
                self.finish_pick(vec![dir]);
            }
            PickKind::Open => {
                let mut sel: Vec<PathBuf> =
                    self.selected.iter().filter(|p| p.is_dir() == directory).cloned().collect();
                sel.sort();
                if !sel.is_empty() {
                    if !multiple && sel.len() > 1 {
                        return self.err(format!("pick just one; {} are selected (Esc clears)", sel.len()));
                    }
                    return self.finish_pick(sel);
                }
                let target = if !arg.is_empty() {
                    self.resolve(arg)
                } else if directory {
                    self.cwd.clone()
                } else {
                    match self.current() {
                        Some(e) if !e.is_dir => e.path.clone(),
                        _ => return self.err("move to a file and press Enter (or Space to select files)"),
                    }
                };
                match (directory, target.is_dir(), target.exists()) {
                    (_, _, false) => self.err(format!("{}: no such file or folder", tilde(&target))),
                    (true, false, _) => self.err(format!("{}: not a folder", tilde(&target))),
                    (false, true, _) => self.err(format!("{}: that's a folder; pick a file", tilde(&target))),
                    _ => self.finish_pick(vec![target]),
                }
            }
        }
    }

    fn save_to(&mut self, target: PathBuf) {
        if target.is_dir() {
            return self.err(format!("{}: is a folder", tilde(&target)));
        }
        if !target.parent().is_some_and(Path::is_dir) {
            return self.err(format!("{}: no such folder (a makes one)", tilde(target.parent().unwrap_or(&target))));
        }
        if let Some(p) = &mut self.pick {
            p.name = target.file_name().unwrap_or_default().to_string_lossy().into_owned();
        }
        if target.exists() {
            let name = target.file_name().unwrap_or_default().to_string_lossy();
            self.confirm_prompt = format!("{name} already exists. Replace it? [y/N]");
            self.confirm_pick = Some(target);
            self.mode = Mode::Confirm;
            return;
        }
        self.finish_pick(vec![target]);
    }

    /// `r` / `cw` while saving: edit the name to save as
    fn start_save_as(&mut self, clear: bool) {
        let name = if clear { String::new() } else { self.pick.as_ref().map(|p| p.name.clone()).unwrap_or_default() };
        self.enter_cmdline(Mode::SaveAs, &name);
        // cursor before the extension, like r
        if let Some(dot) = name.rfind('.').filter(|&i| i > 0) {
            self.cmd_pos = dot;
        }
    }

    fn save_as(&mut self, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            return self.info("name unchanged");
        }
        let target = self.resolve(name);
        self.save_to(target);
    }

    fn cycle_pick_filter(&mut self) {
        let Some(p) = &mut self.pick else { return self.err("zf: no file types to choose from") };
        if p.filters.is_empty() {
            return self.info("showing all files");
        }
        p.filter_idx = (p.filter_idx + 1) % (p.filters.len() + 1);
        let label = p.filter_label();
        self.rebuild(None);
        self.info(format!("showing: {label}"));
    }

    /// `$f`: the file under the cursor, `$fs`: the selection (or `$f`), one per line,
    /// like lf. `%` in a command is replaced by the quoted file under the cursor.
    fn shell_env(&self) -> Vec<(String, String)> {
        let f = self.current().map(|e| e.path.display().to_string()).unwrap_or_default();
        let fs = if self.selected.is_empty() {
            f.clone()
        } else {
            let mut v: Vec<String> = self.selected.iter().map(|p| p.display().to_string()).collect();
            v.sort();
            v.join("\n")
        };
        vec![("f".into(), f), ("fs".into(), fs)]
    }

    fn shell(&mut self, cmd: &str) {
        if cmd.is_empty() {
            return self.execute("shell");
        }
        let cur = self.current().map(|e| shell_quote(&e.path.display().to_string())).unwrap_or_default();
        let cmd = cmd.replace('%', &cur);
        self.external = Some(External {
            program: "sh".into(),
            args: vec!["-c".into(), cmd],
            env: self.shell_env(),
            wait: true,
        });
    }
}

/// mtime of the path itself, not a symlink's target
fn lmtime(p: &Path) -> Option<SystemTime> {
    std::fs::symlink_metadata(p).and_then(|m| m.modified()).ok()
}

fn mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

pub fn tilde(p: &Path) -> String {
    let s = p.display().to_string();
    match dirs::home_dir() {
        Some(h) if p.starts_with(&h) => format!("~{}", &s[h.display().to_string().len()..]),
        _ => s,
    }
}

fn items(n: usize) -> String {
    if n == 1 { "1 item".into() } else { format!("{n} items") }
}

fn describe(paths: &[PathBuf]) -> String {
    match paths {
        [p] => format!("'{}'", p.file_name().unwrap_or_default().to_string_lossy()),
        _ => items(paths.len()),
    }
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn b64() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn quoting() {
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
    }
}
