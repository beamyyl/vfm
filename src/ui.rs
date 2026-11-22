use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style, Stylize},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Cell, Clear, Paragraph, Row, Table},
};

use crate::app::{App, Mode, RegKind, tilde};
use crate::files::{self, Entry, Preview};
use crate::pick::PickKind;

const ACCENT: Color = Color::Cyan;
const DIM: Color = Color::DarkGray;
const VISUAL_BG: Color = Color::Rgb(60, 50, 90);
const CURSOR_BG: Color = Color::Rgb(45, 50, 70);

pub fn draw(f: &mut Frame, app: &mut App) {
    let [top, main, status, cmd] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(3),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(f.area());

    draw_top(f, app, top);
    if app.show_preview && main.width >= 60 {
        let [list, prev] =
            Layout::horizontal([Constraint::Percentage(55), Constraint::Percentage(45)]).areas(main);
        draw_list(f, app, list);
        draw_preview(f, app, prev);
    } else {
        draw_list(f, app, main);
    }
    draw_status(f, app, status);
    draw_cmdline(f, app, cmd);
    if app.mode == Mode::Help {
        draw_help(f, app, f.area());
    }
}

fn block<'a>(title: impl Into<Line<'a>>) -> Block<'a> {
    Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(DIM))
        .title(title)
}

fn draw_top(f: &mut Frame, app: &App, area: Rect) {
    let label = match &app.pick {
        None => " vfm ".to_string(),
        Some(p) if !p.title.is_empty() => format!(" {} ", p.title),
        Some(p) => match p.kind {
            PickKind::Open if p.directory => " Choose a folder ".into(),
            PickKind::Open if p.multiple => " Open files ".into(),
            PickKind::Open => " Open a file ".into(),
            PickKind::Save => " Save ".into(),
            PickKind::SaveFiles => " Save files into ".into(),
        },
    };
    let mut spans = vec![
        Span::styled(label, Style::new().fg(Color::Black).bg(ACCENT).bold()),
        Span::raw("  "),
        Span::styled(tilde(&app.cwd), Style::new().fg(Color::Blue).bold()),
    ];
    if let Some(p) = &app.pick {
        spans.push(Span::styled("   │ ", Style::new().fg(DIM)));
        spans.push(Span::styled(p.hint(), Style::new().fg(Color::Yellow)));
        if !p.filters.is_empty() {
            spans.push(Span::styled("   │ ", Style::new().fg(DIM)));
            spans.push(Span::styled(format!("{} (zf)", p.filter_label()), Style::new().fg(Color::Cyan)));
        }
    }
    if let Some(job) = &app.job {
        spans.push(Span::styled("   │ ", Style::new().fg(DIM)));
        spans.push(Span::styled(format!("⟳ {job}"), Style::new().fg(Color::Yellow)));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn entry_style(e: &Entry) -> Style {
    if e.broken {
        Style::new().fg(Color::Red).add_modifier(Modifier::CROSSED_OUT)
    } else if e.is_dir {
        Style::new().fg(Color::Blue).bold()
    } else if e.is_link {
        Style::new().fg(Color::Cyan).italic()
    } else if e.is_exec() {
        Style::new().fg(Color::Green)
    } else {
        Style::new()
    }
}

fn display_name(e: &Entry) -> String {
    if e.is_dir { format!("{}/", e.name) } else { e.name.clone() }
}

/// Keep the end of `s` (the part nearest the file name) within `max` columns.
fn shorten_left(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        return s.to_string();
    }
    if max < 4 {
        return String::new();
    }
    let tail: String = s.chars().skip(n - (max - 1)).collect();
    format!("…{tail}")
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn draw_list(f: &mut Frame, app: &mut App, area: Rect) {
    app.page_height = area.height.saturating_sub(2) as usize;

    let mut title = vec![];
    let mut right;
    if let Some(find) = &app.find {
        title.push(Span::styled(" Find ", Style::new().fg(ACCENT).bold()));
        title.push(Span::styled(format!("//{} ", find.query), Style::new().fg(Color::Yellow)));
        let shown = if find.matches > app.entries.len() {
            format!("top {} of {}", app.entries.len(), find.matches)
        } else {
            find.matches.to_string()
        };
        right = format!(" {shown} matches in {} ", find.searched());
        if !find.done {
            right = format!(" searching…{right}");
        } else if find.truncated() {
            right = format!(" stopped early ·{right}");
        }
    } else {
        title.push(Span::styled(" Files ", Style::new().fg(ACCENT).bold()));
        if let Some(flt) = &app.filter {
            title.push(Span::styled(format!("/{flt} "), Style::new().fg(Color::Yellow)));
        }
        right = format!(" sort: {}{} ", app.sort.label(), if app.sort_rev { " ↑" } else { "" });
    }
    if app.show_hidden {
        right = format!(" hidden ·{right}");
    }
    let blk = block(Line::from(title)).title(Line::from(right).right_aligned().fg(DIM));

    if app.entries.is_empty() {
        let msg = match &app.find {
            Some(f) if !f.done => "Searching…",
            Some(_) => "Nothing found.  Esc to go back.",
            None if app.filter.is_some() => "No matches.  Esc to clear the filter.",
            None => "Empty folder.",
        };
        let inner = blk.inner(area);
        f.render_widget(blk, area);
        let inner = Rect { y: inner.y + inner.height / 3, height: inner.height - inner.height / 3, ..inner };
        f.render_widget(Paragraph::new(msg).alignment(Alignment::Center).fg(DIM), inner);
        return;
    }

    let now = now();
    let vis = app.visual_range();
    let wide = area.width >= 50;
    // width of the name column: borders, marker, size, time and the gaps between them
    // number column: distance from the cursor (relativenumber) and/or line number (number)
    let numbers = app.relative_number || app.number;
    let cur = app.cur();
    let num_w = if numbers { app.entries.len().to_string().len().max(2) } else { 0 };
    let name_w = (area.width as usize)
        .saturating_sub(2 + 1 + 6 + 2 + if wide { 13 } else { 0 } + if numbers { num_w + 1 } else { 0 });
    let rows: Vec<Row> = app
        .entries
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let sel = app.selected.contains(&e.path);
            let marker = if sel {
                Cell::from("▌").style(Style::new().fg(Color::Yellow))
            } else {
                Cell::from(" ")
            };
            let mut name_style = entry_style(e);
            if sel {
                name_style = name_style.fg(Color::Yellow);
            }
            // find results: dim folder part, then the name
            let mut name = match e.name.rsplit_once('/') {
                Some((dir, _)) if app.find.is_some() => {
                    let base = display_name(e)[dir.len() + 1..].to_string();
                    let dir = shorten_left(&format!("{dir}/"), name_w.saturating_sub(base.chars().count()));
                    vec![Span::styled(dir, Style::new().fg(DIM)), Span::styled(base, name_style)]
                }
                _ => vec![Span::styled(display_name(e), name_style)],
            };
            if e.is_link {
                name.push(Span::styled(" →", Style::new().fg(DIM)));
            }
            let size = if e.is_dir { String::new() } else { files::human_bytes(e.size) };
            let mut cells = vec![];
            if numbers {
                let n = match (i == cur, app.relative_number, app.number) {
                    // like vim: the cursor row shows its line number with 'number', else 0
                    (true, _, true) | (_, false, true) => i + 1,
                    _ => i.abs_diff(cur),
                };
                let st = if i == cur { Style::new().fg(Color::Yellow).bold() } else { Style::new().fg(DIM) };
                cells.push(Cell::from(Line::from(n.to_string()).right_aligned()).style(st));
            }
            cells.extend([marker, Cell::from(Line::from(name)), Cell::from(Line::from(size).right_aligned())]);
            if wide {
                cells.push(Cell::from(files::short_time(e.mtime, now)).style(Style::new().fg(DIM)));
            }
            let mut row = Row::new(cells);
            if vis.is_some_and(|(a, b)| (a..=b).contains(&i)) {
                row = row.style(Style::new().bg(VISUAL_BG));
            }
            row
        })
        .collect();

    let mut widths = vec![];
    if numbers {
        widths.push(Constraint::Length(num_w as u16));
    }
    widths.extend([Constraint::Length(1), Constraint::Fill(1), Constraint::Length(6)]);
    if wide {
        widths.push(Constraint::Length(12));
    }
    let table = Table::new(rows, widths)
        .column_spacing(1)
        .block(blk)
        .row_highlight_style(Style::new().bg(CURSOR_BG).add_modifier(Modifier::BOLD));
    f.render_stateful_widget(table, area, &mut app.state);
}

fn draw_preview(f: &mut Frame, app: &App, area: Rect) {
    let name = app.current().map(display_name).unwrap_or_default();
    let blk = block(Span::styled(format!(" {name} "), Style::new().fg(ACCENT)));
    let inner = blk.inner(area);
    f.render_widget(blk, area);
    let h = inner.height as usize;
    let lines: Vec<Line> = match &app.preview {
        Preview::None => vec![],
        Preview::Error(e) => vec![Line::styled(e.clone(), Style::new().fg(Color::Red))],
        Preview::Info(v) => {
            let pad = h / 3;
            let mut l: Vec<Line> = (0..pad).map(|_| Line::raw("")).collect();
            l.extend(v.iter().map(|s| Line::from(s.clone()).centered().fg(DIM)));
            l
        }
        Preview::Text(v) => v.iter().take(h).map(|s| Line::raw(s.clone())).collect(),
        Preview::Dir { entries, total } => {
            if entries.is_empty() {
                vec![Line::from("empty").fg(DIM)]
            } else {
                let mut l: Vec<Line> = entries
                    .iter()
                    .take(h)
                    .map(|e| Line::styled(display_name(e), entry_style(e)))
                    .collect();
                if *total > h && h > 0 {
                    l.truncate(h - 1);
                    l.push(Line::from(format!("… {} more", total - (h - 1))).fg(DIM));
                }
                l
            }
        }
    };
    f.render_widget(Paragraph::new(lines), inner);
}

fn draw_status(f: &mut Frame, app: &App, area: Rect) {
    let (mode, color) = match app.mode {
        _ if app.visual.is_some() => ("VISUAL", Color::Magenta),
        Mode::Command => ("COMMAND", Color::Yellow),
        Mode::Filter => ("FILTER", Color::Yellow),
        Mode::Find => ("FIND", Color::Yellow),
        _ if app.find.is_some() => ("FIND", ACCENT),
        Mode::Rename | Mode::Create | Mode::SaveAs => ("INSERT", Color::Green),
        _ => ("NORMAL", ACCENT),
    };
    let mut left = vec![
        Span::styled(format!(" {mode} "), Style::new().fg(Color::Black).bg(color).bold()),
        Span::raw(" "),
    ];
    if let Some(e) = app.current() {
        left.push(Span::styled(files::perms(e), Style::new().fg(DIM)));
        left.push(Span::raw("  "));
        if !e.is_dir {
            left.push(Span::raw(files::human_bytes(e.size)));
            left.push(Span::raw("  "));
        }
        left.push(Span::styled(files::full_time(e.mtime), Style::new().fg(DIM)));
        if e.is_link {
            if let Ok(t) = std::fs::read_link(&e.path) {
                let st = if e.broken { Style::new().fg(Color::Red) } else { Style::new().fg(Color::Cyan) };
                left.push(Span::styled(format!("  → {}", t.display()), st));
            }
        }
    }

    let mut right: Vec<Span> = vec![];
    let sep = || Span::styled("  │ ", Style::new().fg(DIM));
    if !app.showcmd().is_empty() {
        right.push(Span::styled(app.showcmd().to_string(), Style::new().fg(Color::Yellow)));
        right.push(sep());
    }
    if !app.selected.is_empty() {
        right.push(Span::styled(format!("{} selected", app.selected.len()), Style::new().fg(Color::Yellow)));
        right.push(sep());
    }
    if let Some(r) = &app.register {
        let (verb, c) = match r.kind {
            RegKind::Copy => ("yanked", Color::Green),
            RegKind::Cut => ("cut", Color::Magenta),
        };
        right.push(Span::styled(format!("{} {verb}", r.paths.len()), Style::new().fg(c)));
        right.push(sep());
    }
    let n = app.entries.len();
    right.push(Span::raw(if n == 0 { "0/0 ".into() } else { format!("{}/{n} ", app.cur() + 1) }));

    let rw: u16 = right.iter().map(|s| s.width() as u16).sum();
    let [l, r] = Layout::horizontal([Constraint::Min(0), Constraint::Length(rw)]).areas(area);
    f.render_widget(Paragraph::new(Line::from(left)), l);
    f.render_widget(Paragraph::new(Line::from(right)), r);
}

fn draw_cmdline(f: &mut Frame, app: &App, area: Rect) {
    let prompt = match app.mode {
        Mode::Command => ":",
        Mode::Filter => "/",
        Mode::Find => "//",
        Mode::Rename => "rename: ",
        Mode::SaveAs => "save as: ",
        Mode::Create => "new (end with / for a folder): ",
        Mode::Confirm => {
            let line = Line::styled(app.confirm_prompt.clone(), Style::new().fg(Color::Red).bold());
            f.render_widget(Paragraph::new(line), area);
            return;
        }
        _ => {
            if let Some((msg, is_err)) = &app.message {
                let st = if *is_err { Style::new().fg(Color::Red) } else { Style::new() };
                f.render_widget(Paragraph::new(Line::styled(msg.clone(), st)), area);
            }
            return;
        }
    };
    // a message (e.g. Tab completions) can share the line, after the input
    let before = Line::raw(format!("{prompt}{}", &app.cmd[..app.cmd_pos]));
    let x = area.x + (before.width() as u16).min(area.width.saturating_sub(1));
    let mut spans = vec![Span::raw(format!("{prompt}{}", app.cmd))];
    if let Some((msg, false)) = &app.message {
        spans.push(Span::styled(format!("    {msg}"), Style::new().fg(DIM)));
    } else if app.mode == Mode::Find {
        spans.push(Span::styled(
            "    ↑↓ pick · Tab go to its folder · Enter browse results",
            Style::new().fg(DIM),
        ));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), area);
    f.set_cursor_position((x, area.y));
}

const KEY_W: usize = 22;

const HELP: &[(&str, &str)] = &[
    ("", "Moving  (most take a count: 5j, 3Ctrl-d)"),
    ("j k  ↓ ↑", "down / up"),
    ("Ctrl-e Ctrl-y", "down / up one line"),
    ("gg Home", "first entry  ({n}gg: line n)"),
    ("G End", "last entry  ({n}G: line n)"),
    (":{n}", "line n"),
    ("Ctrl-d Ctrl-u", "half a page down / up"),
    ("Ctrl-f Ctrl-b", "a page down / up"),
    ("PageDown PageUp", "a page down / up"),
    ("H M L", "top / middle / bottom of the screen"),
    ("", ""),
    ("", "Folders"),
    ("l → Enter", "open folder, or open file with its default app"),
    ("h ← Backspace -", "parent folder"),
    ("U Ctrl-o", "back through every folder you were in"),
    ("Tab Ctrl-i", "forward again"),
    ("~ gh g~", "home"),
    ("g/ gr", "root ( / )"),
    ("gd", "Downloads"),
    ("gc", "~/.config"),
    ("m{x}", "set mark x (any key) on this folder"),
    ("'{x} `{x}", "jump to mark x"),
    ("'' ``", "back to where you were before the last jump"),
    (" ", "(jumps: :cd, marks, ~ gh g/ gd gc, :e <dir>, // results)"),
    ("", ""),
    ("", "Files"),
    ("yy  (3yy)", "yank (copy)"),
    ("dd x  (3dd)", "cut"),
    ("p P", "paste into this folder (name_1.ext if taken)"),
    ("u  (3u)", "undo the last paste, rename or new file"),
    ("D Delete", "delete permanently; asks first (y = yes)"),
    ("r", "rename, keeping the name (cursor before the extension)"),
    ("cw", "rename, starting from an empty name"),
    ("a", "new file; end the name with / for a folder"),
    ("e", "edit in $VISUAL / $EDITOR"),
    ("o", "open with the default app (xdg-open)"),
    ("yp", "copy the path to the clipboard"),
    ("yn", "copy the name to the clipboard"),
    ("yd", "copy this folder's path to the clipboard"),
    ("Ctrl-g", "file info"),
    ("", ""),
    ("", "Selecting"),
    ("Space", "select / unselect, move down"),
    ("V v", "visual mode: select a range by moving"),
    (" ", "then y yank, d x cut, D delete, Space v keep selected"),
    ("*", "invert the selection in this folder"),
    ("Esc", "leave visual mode, then // results, then the filter,"),
    (" ", "then clear the selection"),
    (" ", "y dd D e o yp yn act on the selection if there is one"),
    ("", ""),
    ("", "View"),
    ("/", "filter this folder by name (smartcase)"),
    (" ", "Enter keeps the filter, Esc clears it"),
    (". zh", "show / hide hidden files"),
    ("zp", "show / hide the preview pane"),
    ("zn", "show / hide the number column"),
    ("s", "cycle sort: name, time, size, ext"),
    ("S", "reverse the sort"),
    ("Ctrl-r Ctrl-l", "reload the folder"),
    ("? F1", "this help"),
    ("", ""),
    ("", "Finding  (// or :find)"),
    ("//", "fuzzy-find in all folders below this one"),
    (" ", "words must all match; an uppercase letter = case-sensitive"),
    ("↑ ↓ Ctrl-p Ctrl-n", "while typing: pick a result"),
    ("Tab", "while typing: go to the result's folder"),
    ("Enter", "stop typing and browse the results"),
    ("l → Enter", "in results: open (folder: go in, file: go to it)"),
    ("gf", "in results: go to the folder the result is in"),
    ("/", "in results: edit the query"),
    ("h ← Esc", "in results: back to the folder"),
    ("", ""),
    ("", "Open / Save dialogs  (vfm --pick, or an app's dialog after vfm --set-default)"),
    ("l → Enter", "open: pick the file under the cursor (or the selection)"),
    (" ", "save: save over that file (asks first)"),
    (":w [name]", "pick: the selection, this folder, or save here (as name)"),
    ("r  cw", "save: change the name to save as"),
    ("zf", "next file type (Images, All files...)"),
    ("q :q", "cancel the dialog"),
    ("", ""),
    ("", "Quitting"),
    ("q ZZ ZQ", "quit"),
    (":q :quit :qa :wq :x", "quit (also :q! :qa!)"),
    ("Ctrl-c", "cancel; shows how to quit"),
    ("", ""),
    ("", "Commands  (: opens the command line, ! opens it with :!)"),
    (":cd [dir]", "go to dir (none: home); Tab completes"),
    (":cd -  :back  :U", "back, like U"),
    (":forward :fwd", "forward, like Tab"),
    (":e :edit [file]", "edit file (none: the one under the cursor)"),
    (" ", "on a folder: go there"),
    (":open [file]", "open with the default app"),
    (":mkdir :md <dir>", "new folder (a/b/c makes all of them)"),
    (":touch :new <file>", "new empty file"),
    (":mv :rename :ren", "rename / move the file under the cursor"),
    (" ", "with no name: opens the rename prompt"),
    (":rm :delete :del", "delete, asks first"),
    (":rm! :delete!", "delete without asking"),
    (":paste :pu :put", "paste, like p"),
    (":undo :un :u", "undo, like u"),
    (":find :fd :fi [q]", "fuzzy-find, like //"),
    (":filter [text]", "filter this folder (none: clear)"),
    (":sort <how>", "name, time, size or ext"),
    (" ", "(also natural, mtime, date, extension, type)"),
    (":!cmd", "run in sh; % = quoted file under the cursor,"),
    (" ", "$f = that file, $fs = the selection, one per line"),
    (":! :sh :shell :term", "open $SHELL here; exit to come back"),
    (":help :h", "this help"),
    ("", ""),
    ("", "Options  (:set or :se)"),
    (":set", "show the current settings"),
    (":set hidden  hid", "show hidden files"),
    (":set preview", "show the preview pane"),
    (":set dirsfirst", "folders before files"),
    (":set reverse  rev", "reverse the sort"),
    (":set relativenumber", "grey distance numbers: 7j / 7k reach a row (rnu)"),
    (":set number  nu", "yellow line number on the cursor row (for {n}G);"),
    (" ", "without rnu: line numbers on every row"),
    (" ", "both off (:set nornu nonu, or zn): no numbers"),
    (" ", "noX turns X off, X! or invX toggles it"),
    (":set sort=<how>", "same as :sort"),
    (":set findignore=a,b", "folder names // skips"),
    (" ", "(default node_modules,__pycache__; also fi=)"),
    ("", ""),
    ("", "Command line  (:, /, //, rename, new)"),
    ("← → Home End", "move the cursor"),
    ("Ctrl-b Ctrl-e", "start / end of the line"),
    ("Backspace Delete", "delete a character (Backspace on empty: cancel)"),
    ("Ctrl-w", "delete a word"),
    ("Ctrl-u", "delete to the start"),
    ("Tab", "complete a command or path"),
    ("↑ ↓", "command history (in :)"),
    ("Enter", "run / accept"),
    ("Esc Ctrl-c", "cancel"),
    ("", ""),
    ("", "This help"),
    ("j k ↓ ↑", "scroll"),
    ("Ctrl-d Ctrl-u", "half a page"),
    ("Ctrl-f Ctrl-b", "a page (also PageDown PageUp)"),
    ("gg G", "top / bottom"),
    ("q Esc ?", "close"),
];

fn draw_help(f: &mut Frame, app: &mut App, area: Rect) {
    let w = area.width.saturating_sub(4).min(86);
    let h = area.height.saturating_sub(4);
    let r = Rect { x: area.x + (area.width - w) / 2, y: area.y + 2, width: w, height: h };
    f.render_widget(Clear, r);
    let blk = block(Span::styled(" Help ", Style::new().fg(ACCENT).bold()))
        .title(Line::from(" j/k scroll · q close ").right_aligned().fg(DIM));
    let inner = blk.inner(r);
    let lines: Vec<Line> = HELP
        .iter()
        .map(|(k, d)| {
            if k.is_empty() {
                Line::styled(d.to_string(), Style::new().fg(Color::Yellow).bold())
            } else {
                Line::from(vec![
                    Span::styled(format!("  {k:<KEY_W$}"), Style::new().fg(ACCENT)),
                    Span::raw(d.to_string()),
                ])
            }
        })
        .collect();
    let max = lines.len().saturating_sub(inner.height as usize);
    app.help_scroll = app.help_scroll.min(max);
    f.render_widget(Paragraph::new(lines).block(blk).scroll((app.help_scroll as u16, 0)), r);
}
