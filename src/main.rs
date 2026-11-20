mod app;
mod files;
mod find;
mod ui;

use std::{
    io::Write,
    os::unix::ffi::OsStrExt,
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};

use ratatui::crossterm::{
    event::{self, Event, KeyEventKind},
    execute,
    terminal::{EnterAlternateScreen, enable_raw_mode},
};

use app::{App, External};

pub fn config_file() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("vfm").join("vfmrc")
}

const USAGE: &str = "\
vfm - a vim-like terminal file manager

usage: vfm [--choosedir FILE] [DIR | FILE]

  --choosedir FILE   on quit, write the folder you were in to FILE (for cd-on-exit)
  -h, --help         this help
  -V, --version      version

Press ? inside vfm for the keymap.";

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let mut choosedir: Option<PathBuf> = None;
    let mut start: Option<PathBuf> = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            "-V" | "--version" => {
                println!("vfm {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--choosedir" => choosedir = args.next().map(PathBuf::from),
            _ if a.starts_with("--choosedir=") => choosedir = Some(PathBuf::from(&a["--choosedir=".len()..])),
            _ if a.starts_with('-') && a.len() > 1 => anyhow::bail!("unknown option: {a}\n\n{USAGE}"),
            _ => start = Some(PathBuf::from(a)),
        }
    }

    let mut app = App::new(start);
    let mut terminal = ratatui::init();
    let res = run(&mut terminal, &mut app);
    ratatui::restore();

    if let Some(f) = choosedir {
        std::fs::write(f, app.cwd.as_os_str().as_bytes())?;
    }
    res
}

fn run(terminal: &mut ratatui::DefaultTerminal, app: &mut App) -> anyhow::Result<()> {
    let mut last_check = Instant::now();
    app.update_preview();
    loop {
        terminal.draw(|f| ui::draw(f, app))?;
        // poll faster while // results are still streaming in
        let wait = if app.find_busy() { 40 } else { 250 };
        if event::poll(Duration::from_millis(wait))? {
            // handle everything that is queued before drawing again
            loop {
                if let Event::Key(k) = event::read()? {
                    if k.kind == KeyEventKind::Press {
                        app.on_key(k);
                    }
                }
                if app.external.is_some() || app.should_quit || !event::poll(Duration::ZERO)? {
                    break;
                }
            }
        }
        app.poll_jobs();
        app.poll_find();
        if last_check.elapsed() >= Duration::from_secs(1) {
            app.check_changed();
            last_check = Instant::now();
        }
        if let Some(ext) = app.external.take() {
            run_external(terminal, app, ext)?;
        }
        if app.should_quit {
            return Ok(());
        }
    }
}

/// Hand the terminal to another program (editor, shell), then take it back.
fn run_external(terminal: &mut ratatui::DefaultTerminal, app: &mut App, ext: External) -> anyhow::Result<()> {
    ratatui::restore();
    let status = Command::new(&ext.program)
        .args(&ext.args)
        .envs(ext.env)
        .current_dir(&app.cwd)
        .status();
    if ext.wait {
        print!("\n\x1b[2mPress Enter to continue\x1b[0m");
        let _ = std::io::stdout().flush();
        let mut s = String::new();
        let _ = std::io::stdin().read_line(&mut s);
    }
    enable_raw_mode()?;
    execute!(std::io::stdout(), EnterAlternateScreen)?;
    terminal.clear()?;
    match status {
        Err(e) => app.err(format!("{}: {}", ext.program, files::err_str(&e))),
        Ok(s) if ext.wait && !s.success() => {
            app.err(format!("shell returned {}", s.code().map(|c| c.to_string()).unwrap_or("signal".into())))
        }
        Ok(_) => {}
    }
    app.reload(None);
    Ok(())
}
