//! The vfmrc template: every option with its default, for `vfm --print-config` / `--write-config`.

/// `--write-config`: the template as vfmrc, unless there is one already
pub fn write_config() -> anyhow::Result<()> {
    let path = crate::config_file();
    if path.exists() {
        anyhow::bail!(
            "{} already exists; to see every option: vfm --print-config",
            path.display()
        );
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, TEMPLATE)?;
    println!("wrote {}", path.display());
    Ok(())
}

pub const TEMPLATE: &str = r#"" vfmrc: commands run when vfm starts, one per line, like a vimrc.
" Lines starting with " or # are comments, and the leading : is optional.
" Every option is listed here with its default value: change what you like, delete the rest.
" Options are on with `set name`, off with `set noname`; :set inside vfm shows the current values.

" --- listing -----------------------------------------------------------------------------------

" show hidden files (the . key toggles them)
set nohidden
" list folders before files
set dirsfirst
" sort by: name, time, size or ext (s cycles through them)
set sort=name
" reverse the sort (S toggles it)
set noreverse

" --- view --------------------------------------------------------------------------------------

" the preview pane on the right (zp toggles it)
set preview
" each row shows its distance from the cursor, the count for 7j / 7k (zn toggles the numbers)
set relativenumber
" the cursor row shows its line number, for {n}G; without relativenumber, every row does
set number

" --- finding -----------------------------------------------------------------------------------

" folder names // never searches inside, comma-separated
set findignore=node_modules,__pycache__

" --- desktop -----------------------------------------------------------------------------------

" the terminal that Open / Save dialogs and "Show in folder" open in (after vfm --set-default).
" The command to run is added at the end. Unset: your desktop's default terminal.
" set terminal=kitty
" set terminal=foot --title vfm
" set terminal=gnome-terminal --
"#;

#[cfg(test)]
mod tests {
    use super::*;

    /// every line of the template must work, so it never falls behind the options
    #[test]
    fn template_parses() {
        let mut app = crate::app::App::new(Some(std::env::temp_dir()));
        let mut seen = 0;
        for line in TEMPLATE.lines() {
            let line = line.trim();
            let line = match line.strip_prefix("\" set ") {
                // the commented-out examples must work too
                Some(rest) => format!("set {rest}"),
                None if line.is_empty() || line.starts_with('"') => continue,
                None => line.to_string(),
            };
            app.message = None;
            app.execute(&line);
            assert!(!matches!(app.message, Some((_, true))), "{line}: {:?}", app.message);
            seen += 1;
        }
        assert!(seen >= 10);
        for opt in ["hidden", "dirsfirst", "sort=", "reverse", "preview", "relativenumber", "number", "findignore=", "terminal="] {
            assert!(TEMPLATE.contains(opt), "{opt} is missing from the template");
        }
    }
}
