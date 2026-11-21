# vfm

A vim-like terminal file manager, built on [ratatui](https://ratatui.rs). A sibling of vtorrent: same keys,
same look.

## Install

```sh
sudo make clean install       # system-wide: /usr/bin, plus a menu entry and icon
make install                  # just for you: ~/.local
make uninstall                # (sudo make uninstall for the system-wide one)
```

`make help` lists every target. Building needs a Rust toolchain (edition 2024).

## Usage

```sh
vfm                     # open in the current folder
vfm ~/Downloads         # open a folder
vfm notes.txt           # open its folder with the cursor on it
```

Press `?` inside the app for the full keymap.

### cd on exit

`--choosedir FILE` writes the folder you quit in to FILE, so your shell can follow you there. For fish,
in `~/.config/fish/functions/vf.fish`:

```fish
function vf
    set -l tmp (mktemp)
    vfm --choosedir $tmp $argv
    set -l dir (cat $tmp); rm -f $tmp
    test -n "$dir" -a -d "$dir"; and cd $dir
end
```

For bash or zsh:

```sh
vf() { local t; t=$(mktemp); vfm --choosedir "$t" "$@"; local d; d=$(cat "$t"); rm -f "$t"; [ -d "$d" ] && cd "$d"; }
```

### Keys

| Keys | Action |
| --- | --- |
| `j` `k` `↓` `↑` (with counts: `5j`) | move |
| `gg` `G` `{n}G` `:{n}` | top / bottom / line n |
| `Ctrl-d` `Ctrl-u` `Ctrl-f` `Ctrl-b` `H` `M` `L` | page / screen moves |
| `l` `Enter` `→` | open folder, or open a file with its default app |
| `h` `←` `Backspace` `-` | parent folder (the cursor lands on the folder you left) |
| `U` `Ctrl-o` / `Tab` | back / forward through every folder you were in, like a file manager's Back button |
| `~` `gh` `g/` `gd` `gc` | home / root / Downloads / ~/.config |
| `m{a-z}` `'{a-z}` | set mark, jump to mark |
| `''` | back to the folder you were in before the last jump (see below) |
| `yy` `dd` `x` (`3yy`) | yank (copy) / cut |
| `p` | paste into this folder (`name_1.ext` if the name is taken) |
| `u` `:undo` (`3u`) | undo the last paste (copy or move), rename or new file (see below) |
| `D` `Delete` `:rm` | delete permanently (asks first) |
| `r` / `cw` | rename, keeping / clearing the old name |
| `a` | new file; end the name with `/` for a folder (`a/b/` makes both) |
| `e` | edit in `$VISUAL` / `$EDITOR` |
| `o` | open with the default app (xdg-open) |
| `yp` `yn` `yd` | copy path / name / folder path to the clipboard (wl-copy, xclip, xsel, else OSC 52) |
| `Space` | select, move down |
| `V` | visual select, then `y` `d` `D`, or `Space` to add it to the selection |
| `*` / `Esc` | invert / clear the selection |
| `/` | filter by name (smartcase); `Esc` clears |
| `//` `:find [query]` | find files and folders anywhere below this folder (see below) |
| `.` `zh` / `zp` | toggle hidden files / preview pane |
| `s` `S` | cycle sort (name, time, size, ext) / reverse |
| `Ctrl-g` | file info |
| `q` `ZZ` `:q` | quit |

Copy, move and delete run in the background, so the UI stays responsive on big folders. The listing
refreshes on its own when files change outside vfm.

### Undo

`u` undoes your file changes, newest first, up to 100 of them:

- a **move** (`dd` + `p`) puts everything back where it came from
- a **copy** (`yy` + `p`) deletes the copies. A copy that was changed after pasting is kept, and so is
  one whose original has since disappeared, since it may be the only one left
- a **rename** gets its old name back
- a **new file or folder** (`a`, `:mkdir`, `:touch`) is removed, but only while it is still empty

Deleting with `D` is permanent and can't be undone.

`U` is the Back button: it returns to the folder you were in before this one, one step per press,
whether you got here with `h`/`l`, `:cd` or anything else. `Tab` (or `Ctrl-i`) goes forward again;
`Ctrl-o`, `:back` and `:cd -` are the same as `U`, `:forward` the same as `Tab`.

`''` skips the small steps: it goes back to where you were before your last *jump*, meaning a `:cd`,
mark, `~`/`gh`/`g/`/`gd`/`gc`, `:e <folder>` or `//` result, however many `h`/`l` steps you took
after it.

### Finding files

`//` (a second `/` in the filter prompt) searches every folder below the current one as you type. The
match is fuzzy (`vfmapp` finds `vfm/src/app.rs`). Matches in the file name rank above matches in the folder
path, and shallow files rank above deep ones. Space-separated words must all match, and an uppercase letter
makes the search case-sensitive.

The results work like a normal listing: preview, `yy` `dd` `D` `r` `e` `o`, `Space` and `V` all act on
them. `l`/`Enter` opens the match: into a folder, or to a file's folder with the cursor on the file.
`gf` always goes to the folder the match is in, with the cursor on it (for folders too). `/` edits the
query, and `h`/`Esc` goes back to the folder.

You don't have to leave the prompt for that: while typing, `↑`/`↓` (or `Ctrl-p`/`Ctrl-n`) pick a result
and `Tab` takes you straight to its folder. So `//opsec` `Tab` lands you next to `opsec.txt`.

Hidden files are searched only when they are shown (`.`). The search skips `node_modules`, `__pycache__`
and build caches (folders with a `CACHEDIR.TAG`, like cargo's `target/`). It stops after 300,000
entries. Change the skipped names with `:set findignore=node_modules,dist`.

### Commands

```
:cd <dir>   :cd -              Tab completes paths
:mkdir <dir>   :touch <file>
:mv <name>                     rename/move the file under the cursor
:e [file]                      edit (on a folder: go there)
:!cmd                          shell command: % is the quoted file under the cursor,
                               $f the file, $fs the selection (one per line)
:sh                            a shell in this folder; exit to come back
:find [query]                  fuzzy-find below this folder (same as //)
:undo  :u                      undo the last paste, rename or new file
:back  :cd -   :forward        back / forward through the folders you were in (U / Tab)
:sort name|time|size|ext
:set hidden preview dirsfirst reverse sort=time     (noX turns off, X! toggles)
```

`Ctrl-w`, `Ctrl-u`, `Ctrl-b`/`Ctrl-e` and `↑`/`↓` history work on the command line.

## Settings

`~/.config/vfm/vfmrc` holds ex commands run at startup, one per line:

```vim
set hidden
set sort=time
" nopreview gives the list the whole width
set nopreview
```
