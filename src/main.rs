mod app;
mod dbus;
mod files;
mod find;
mod pick;
mod rc;
mod setup;
mod ui;
mod uri;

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
use pick::Pick;
use uri::path_arg;

pub fn config_file() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("vfm").join("vfmrc")
}

const USAGE: &str = "\
vfm - a vim-like terminal file manager

usage: vfm [--choosedir FILE] [DIR | FILE]
       vfm --pick open|save|savefiles [picker options] [DIR | FILE]
       vfm --set-default | --unset-default

  --choosedir FILE   on quit, write the folder you were in to FILE (for cd-on-exit)
  --set-default      make vfm your file manager: folders, \"Show in folder\" and the
                     Open / Save dialogs of apps that use the desktop portal
  --unset-default    undo --set-default
  --print-config     print a vfmrc with every option and its default
  --write-config     save that as ~/.config/vfm/vfmrc (if you don't have one yet)
  -h, --help         this help
  -V, --version      version

picker mode (vfm as an Open / Save dialog; prints the chosen paths, one per line):
  --pick open        choose files; Enter picks one          --multiple   allow several
  --pick save        choose where to save; :w saves          --directory  choose folders
  --pick savefiles   choose a folder to save into           --name NAME  file name to save as
  --filter SPEC      file types: a name and globs on separate lines (\"Images\\n*.png\\n*.jpg\")
  --title TEXT       window title
  --pick-out FILE    write the paths to FILE instead (empty file: cancelled)

Press ? inside vfm for the keymap.";

fn main() -> anyhow::Result<()> {
    // args_os: a folder name that isn't valid UTF-8 must not crash vfm
    let mut args = std::env::args_os().skip(1);
    let mut choosedir: Option<PathBuf> = None;
    let mut start: Option<PathBuf> = None;
    let mut pick: Option<Pick> = None;
    // picker options seen before --pick, applied once it is
    let mut pick_opts: Vec<(String, String)> = vec![];
    let next_str = |args: &mut std::iter::Skip<std::env::ArgsOs>, opt: &str| -> anyhow::Result<String> {
        args.next().map(|s| s.to_string_lossy().into_owned()).ok_or_else(|| anyhow::anyhow!("{opt} needs a value"))
    };
    while let Some(raw) = args.next() {
        let a = raw.to_string_lossy().into_owned();
        match a.as_str() {
            "--dbus" => return dbus::run(),
            "--set-default" => return setup::set_default(),
            "--unset-default" => return setup::unset_default(),
            "--print-config" => {
                print!("{}", rc::TEMPLATE);
                return Ok(());
            }
            "--write-config" => return rc::write_config(),
            "--pick" => pick = Some(Pick::new(&next_str(&mut args, "--pick")?).map_err(anyhow::Error::msg)?),
            "--multiple" | "--directory" => pick_opts.push((a.clone(), String::new())),
            "--name" | "--filter" | "--title" | "--pick-out" => {
                let v = next_str(&mut args, &a)?;
                pick_opts.push((a.clone(), v));
            }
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
            // the first path wins; desktops may hand over several
            _ if start.is_none() => start = Some(path_arg(raw)),
            _ => {}
        }
    }

    if let Some(p) = &mut pick {
        for (k, v) in pick_opts {
            match k.as_str() {
                "--multiple" => p.multiple = true,
                "--directory" => p.directory = true,
                "--name" => p.name = v,
                "--filter" => p.add_filter(&v),
                "--title" => p.title = v,
                _ => p.out = PathBuf::from(v),
            }
        }
        if p.out.as_os_str().is_empty() && unsafe { libc::isatty(1) } == 0 {
            // `x=$(vfm --pick open)`: stdout is for the answer, so draw on the terminal itself
            p.stdout = Some(redirect_stdout_to_tty()?);
        }
        if !p.out.as_os_str().is_empty() {
            // whoever waits for the result watches this pid: if vfm dies (its window is
            // closed), the dialog was cancelled
            std::fs::write(pick::pid_path(&p.out), std::process::id().to_string())?;
        }
        let title = if p.title.is_empty() { "vfm" } else { &p.title };
        print!("\x1b]0;{}\x07", title.replace(|c: char| c.is_control(), " "));
    } else if !pick_opts.is_empty() {
        anyhow::bail!("{} only works with --pick\n\n{USAGE}", pick_opts[0].0);
    }

    let mut app = App::new(start);
    if pick.is_some() {
        app.pick = pick;
        app.reload(None);
    }
    let mut terminal = ratatui::init();
    let res = run(&mut terminal, &mut app);
    ratatui::restore();

    if let Some(p) = &app.pick {
        // always answer, even after an error: an empty answer is a cancel
        p.write_result()?;
    }

    if let Some(f) = choosedir {
        std::fs::write(f, app.cwd.as_os_str().as_bytes())?;
    }
    res
}

/// Point fd 1 at /dev/tty; returns a new fd for the old stdout.
fn redirect_stdout_to_tty() -> anyhow::Result<std::fs::File> {
    use std::os::fd::{AsRawFd, FromRawFd};
    let tty = std::fs::OpenOptions::new().read(true).write(true).open("/dev/tty")?;
    unsafe {
        let saved = libc::dup(1);
        if saved < 0 || libc::dup2(tty.as_raw_fd(), 1) < 0 {
            anyhow::bail!("can't open the terminal: {}", std::io::Error::last_os_error());
        }
        Ok(std::fs::File::from_raw_fd(saved))
    }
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
