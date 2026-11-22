# vfm

A vim-like terminal file manager, built on [ratatui](https://ratatui.rs). A sibling of vtorrent: same keys,
same look.

## Install

```sh
sudo make clean install       # system-wide: /usr/bin, plus a menu entry and icon
make install                  # just for you: ~/.local
make uninstall                # (sudo make uninstall for the system-wide one)
```

`make help` lists every target. Building needs a Rust toolchain (edition 2024). `make dist` builds a
release tarball in `target/`.

Or use a prebuilt release: download the tarball from the
[releases page](https://github.com/beamyyl/vfm/releases), then

```sh
tar xzf vfm-*-x86_64-linux.tar.gz && cd vfm-*-x86_64-linux
./install.sh                  # ~/.local   (sudo ./install.sh for /usr/local)
```

The prebuilt binary needs glibc 2.39 or newer (Ubuntu 24.04+, Fedora 40+, Debian 13, Arch).

### As your default file manager

```sh
sudo make clean install       # the Open / Save dialogs need sudo once, see below
vfm --set-default             # as yourself, no sudo (or: make default)
```

`--set-default` makes vfm the file manager for everything it can be:

- **Folders** you open from other apps: double-clicking a folder on the desktop, "Open folder" after a
  download, `xdg-open ~/Downloads`.
- **"Show in folder"** (browsers' downloads list, "Open containing folder"): vfm opens with the cursor
  on the file. If another file manager is already running it keeps answering until it quits
  (`nautilus -q`).
- **Open / Save dialogs**, "Upload…" and "Save as…": vfm opens in a new terminal window as the dialog.
  This works in apps that use the desktop's file chooser portal: every Flatpak and Snap app (Ubuntu's
  Firefox is a Snap, so are Discord or Spotify from Flathub), and apps that opt in, like Chromium-based
  browsers on most desktops. Other GTK and Qt apps keep their own dialog.

Each dialog says what to do in the top bar:

| Dialog | Keys |
| --- | --- |
| Open a file | `Enter` picks the file under the cursor; with several allowed, `Space` selects and `:w` picks them |
| Choose a folder | go into it and `:w` |
| Save | go to the folder and `:w`; `r` or `cw` changes the name, `:w other.pdf` saves under another one. Saving over a file (`Enter` on it) asks first |
| any | `zf` switches the file type (Images, PDF, All files…), `q` cancels, and closing the window cancels too |

All other keys work as usual, so you can make a folder with `a` before saving into it. The next dialog
opens where the last one finished.

The windows open in your desktop's default terminal (`xdg-terminal-exec`), or the first terminal vfm
finds. To choose one, put it in your [vfmrc](#settings); the command is added at the end:

```vim
set terminal=kitty
set terminal=foot --title vfm
set terminal=gnome-terminal --
```

`vfm --unset-default` (or `make undefault`) undoes all of it.

How it works: D-Bus starts `vfm --dbus` when an app asks, and it quits after 10 idle minutes. It
answers as `org.freedesktop.FileManager1` and as a backend for xdg-desktop-portal's FileChooser.
`--set-default` writes `~/.local/share/dbus-1/services/*.service`, sets
`org.freedesktop.impl.portal.FileChooser=vfm` in `~/.config/xdg-desktop-portal/<desktop>-portals.conf`
(keeping the line it replaced, for `--unset-default`), and restarts xdg-desktop-portal.
xdg-desktop-portal only finds backends in `/usr/share/xdg-desktop-portal/portals/`, which is why the
dialogs need `sudo make install` (or `sudo make install-portal` if you installed to `~/.local`).

### Picker mode in scripts

The dialog is `vfm --pick`, which you can use yourself. It prints the chosen paths, one per line
(nothing if cancelled):

```sh
img=$(vfm --pick open --filter "$(printf 'Images\n*.png\n*.jpg')")
vfm --pick open --multiple ~/Music | mpv --playlist=-
dest=$(vfm --pick save --name report.pdf ~/Documents)
dir=$(vfm --pick open --directory)
```

## Usage

```sh
vfm                     # open in the current folder
vfm ~/Downloads         # open a folder
vfm notes.txt           # open its folder with the cursor on it
vfm --choosedir FILE    # on quit, write the folder you were in to FILE (also --choosedir=FILE)
vfm -h | --help         # usage
vfm -V | --version      # version
```

Press `?` (or `F1`, or `:help`) inside the app for the full keymap. Everything below is in there too.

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

Most keys take a count, as in vim: `5j`, `3yy`, `2Ctrl-d`, `3u`, `10G`. The grey number next to each
entry is its distance from the cursor, so the count to reach it is right there: an entry marked `7` is
`7j` or `7k` away. The cursor's own row shows its line number in yellow instead (on the 10th entry, a
yellow `10`, with a `1` above and below it), which is the number for `{n}G`.

Don't want them? `zn` hides the numbers (and brings them back), and `set nornu nonu` in your
[vfmrc](#settings) turns them off for good. `relativenumber` and `number` can also be set separately.

**Moving**

| Keys | Action |
| --- | --- |
| `j` `k` `↓` `↑` | down / up |
| `Ctrl-e` `Ctrl-y` | down / up one line |
| `gg` `Home` / `G` `End` | first / last entry (`{n}gg`, `{n}G` or `:{n}`: line n) |
| `Ctrl-d` `Ctrl-u` | half a page down / up |
| `Ctrl-f` `Ctrl-b` `PageDown` `PageUp` | a page down / up |
| `H` `M` `L` | top / middle / bottom of the screen |

**Folders**

| Keys | Action |
| --- | --- |
| `l` `→` `Enter` | open the folder, or open a file with its default app |
| `h` `←` `Backspace` `-` | parent folder (the cursor lands on the folder you left) |
| `U` `Ctrl-o` / `Tab` `Ctrl-i` | back / forward through every folder you were in, like a file manager's Back button |
| `~` `gh` `g~` | home |
| `g/` `gr` | root (`/`) |
| `gd` / `gc` | Downloads / `~/.config` |
| `m{x}` | set mark `x` (any key) on this folder |
| `'{x}` `` `{x} `` | jump to mark `x` |
| `''` <code>``</code> | back to the folder you were in before the last jump (see [Undo](#undo)) |

**Files**

| Keys | Action |
| --- | --- |
| `yy` | yank (copy) |
| `dd` `x` | cut |
| `p` `P` | paste into this folder (`name_1.ext` if the name is taken) |
| `u` | undo the last paste (copy or move), rename or new file (see [Undo](#undo)) |
| `D` `Delete` | delete permanently; asks first, `y` confirms and any other key cancels |
| `r` | rename, keeping the old name (the cursor starts before the extension) |
| `cw` | rename, starting from an empty name |
| `a` | new file; end the name with `/` for a folder (`a/b/` makes both) |
| `e` | edit in `$VISUAL` / `$EDITOR` (default `vi`; may include arguments, like `code -w`) |
| `o` | open with the default app (xdg-open) |
| `yp` / `yn` / `yd` | copy the path / the name / this folder's path to the clipboard (wl-copy, xclip, xsel, else OSC 52 through the terminal) |
| `Ctrl-g` | file info: path, permissions, size, date, link target |

**Selecting**

| Keys | Action |
| --- | --- |
| `Space` | select / unselect, move down |
| `V` `v` | visual mode: move to select a range, then `y` yank, `d` `x` cut, `D` delete, or `Space` `v` to keep it selected |
| `*` | invert the selection in this folder |
| `Esc` | leave visual mode; else leave `//` results; else clear the filter; else clear the selection |

`yy` `dd` `D` `e` `o` `yp` `yn` act on the visual range or the selection when there is one, and on the
entry under the cursor otherwise. The selection is kept while you move between folders, so you can
collect files from several places and paste them all at once.

**View**

| Keys | Action |
| --- | --- |
| `/` | filter this folder by name (smartcase); `Enter` keeps the filter, `Esc` clears it |
| `//` | find files and folders anywhere below this folder (see [Finding files](#finding-files)) |
| `.` `zh` | show / hide hidden files |
| `zp` | show / hide the preview pane |
| `zn` | show / hide the number column |
| `s` / `S` | cycle the sort (name, time, size, ext) / reverse it |
| `Ctrl-r` `Ctrl-l` | reload the folder |
| `?` `F1` | help |
| `:` / `!` | open the command line / open it with `:!` |

**Quitting**

| Keys | Action |
| --- | --- |
| `q` `ZZ` `ZQ` | quit |
| `:q` `:q!` `:quit` `:qa` `:qa!` `:wq` `:x` | quit |
| `Ctrl-c` | cancel visual mode; reminds you how to quit |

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
and `Tab` takes you straight to its folder. So `//opsec` `Tab` lands you next to `opsec.txt`. `Enter`
stops typing so you can browse the results with the usual keys.

Hidden files are searched only when they are shown (`.`). The search skips `node_modules`, `__pycache__`
and build caches (folders with a `CACHEDIR.TAG`, like cargo's `target/`). It stops after 300,000
entries. Change the skipped names with `:set findignore=node_modules,dist`.

### Commands

Names in brackets are optional; aliases are listed together.

| Command | Action |
| --- | --- |
| `:cd [dir]` | go to `dir`, relative to this folder, `~` works (no dir: home) |
| `:cd -` `:back` `:U` | back, like `U` |
| `:forward` `:fwd` | forward, like `Tab` |
| `:e [file]` `:edit [file]` | edit `file` (none: the entry under the cursor or the selection); on a folder, go there |
| `:open [file]` | open with the default app (none: the entry under the cursor or the selection) |
| `:mkdir <dir>` `:md <dir>` | new folder; `a/b/c` makes all of them |
| `:touch <file>` `:new <file>` | new empty file (missing folders are made too) |
| `:mv [name]` `:rename [name]` `:ren [name]` | rename or move the entry under the cursor (no name: open the rename prompt) |
| `:rm` `:delete` `:del` | delete, asks first |
| `:rm!` `:delete!` | delete without asking |
| `:paste` `:put` `:pu` | paste, like `p` |
| `:undo` `:un` `:u` | undo, like `u` |
| `:find [query]` `:fd` `:fi` | fuzzy-find below this folder, like `//` (no query: open the prompt) |
| `:filter [text]` | filter this folder by name (no text: clear the filter) |
| `:sort <how>` | `name`, `time`, `size` or `ext` (also `natural`, `mtime`, `date`, `extension`, `type`) |
| `:set ...` `:se ...` | options, see [Settings](#settings) |
| `:{n}` | go to line n |
| `:!cmd` | run `cmd` with `sh`, then wait for Enter. `%` is the quoted path under the cursor; `$f` is that path and `$fs` the selection (or `$f`), one path per line |
| `:!` `:sh` `:shell` `:term` | open `$SHELL` in this folder; exit it to come back |
| `:help` `:h` | the help screen |
| `:q` `:q!` `:quit` `:qa` `:qa!` `:wq` `:x` | quit |

### Command line

These work in every prompt: `:`, `/`, `//`, rename and new file.

| Keys | Action |
| --- | --- |
| `←` `→` `Home` `End` | move the cursor |
| `Ctrl-b` / `Ctrl-e` | start / end of the line |
| `Backspace` `Delete` | delete a character (`Backspace` on an empty line cancels) |
| `Ctrl-w` | delete the word before the cursor |
| `Ctrl-u` | delete everything before the cursor |
| `Tab` | complete a command name or a path (`:cd` completes folders only); shows the choices when there are several |
| `↑` `↓` | command history (in `:`) |
| `Enter` | run / accept |
| `Esc` `Ctrl-c` | cancel |

In the help screen: `j` `k` `↓` `↑` scroll, `Ctrl-d` `Ctrl-u` half a page, `Ctrl-f` `Ctrl-b`
`PageDown` `PageUp` a page, `gg` `G` top and bottom, `q` `Esc` `?` close.

## Settings

`:set` changes an option while vfm runs, and `:set` alone shows the current values:

| Option | Default | Meaning |
| --- | --- | --- |
| `hidden` `hid` | off | show hidden files (same as `.`) |
| `preview` | on | show the preview pane (same as `zp`) |
| `dirsfirst` | on | list folders before files |
| `reverse` `rev` | off | reverse the sort (same as `S`) |
| `relativenumber` `rnu` | on | number each entry by its distance from the cursor, for `7j` / `7k` |
| `number` `nu` | on | the cursor row shows its line number (for `{n}G`). Without `relativenumber`, every row shows its line number. With `nonumber` and `relativenumber`, the cursor row shows `0` |
| `sort=<how>` | `name` | same as `:sort` |
| `findignore=a,b` `fi=a,b` | `node_modules,__pycache__` | folder names `//` doesn't search |
| `terminal=<command>` | your default | the terminal Open / Save dialogs and "Show in folder" open in (see [above](#as-your-default-file-manager)) |

`:set X` turns an option on, `:set noX` off, and `:set X!` or `:set invX` toggles it. Several can go on
one line: `:set hidden nopreview sort=time`.

To start from a template with every option and its default, run `vfm --write-config` (it won't
overwrite a vfmrc you already have), or `vfm --print-config` to see it.

`~/.config/vfm/vfmrc` holds commands run at startup, one per line. The leading `:` is optional, and
lines starting with `"` or `#` are comments. A line with a mistake is reported with its line number
when vfm starts.

```vim
set hidden
set sort=time
" nopreview gives the list the whole width
set nopreview
set findignore=node_modules,__pycache__,dist
```

Environment: `$VISUAL` or `$EDITOR` for `e`, `$SHELL` for `:sh`.
