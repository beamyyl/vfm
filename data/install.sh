#!/bin/sh
# Install vfm from a release tarball: for your user (~/.local), or
# system-wide with: sudo ./install.sh   (PREFIX=/somewhere to choose)
set -e
cd "$(dirname "$0")"
if [ "$(id -u)" = 0 ]; then PREFIX=${PREFIX:-/usr/local}; else PREFIX=${PREFIX:-$HOME/.local}; fi
install -Dm755 vfm "$PREFIX/bin/vfm"
install -d "$PREFIX/share/applications"
sed "s|@BINDIR@|$PREFIX/bin|g" vfm.desktop.in > "$PREFIX/share/applications/vfm.desktop"
chmod 644 "$PREFIX/share/applications/vfm.desktop"
install -Dm644 vfm.svg "$PREFIX/share/icons/hicolor/scalable/apps/vfm.svg"
# for Open / Save dialogs; xdg-desktop-portal only looks in /usr/share
if [ "$(id -u)" = 0 ]; then install -Dm644 vfm.portal /usr/share/xdg-desktop-portal/portals/vfm.portal; fi
# so the desktop sees vfm as a file manager right away
update-desktop-database -q "$PREFIX/share/applications" 2>/dev/null || true
gtk-update-icon-cache -q -t -f "$PREFIX/share/icons/hicolor" 2>/dev/null || true
echo "installed $PREFIX/bin/vfm"
case ":$PATH:" in *":$PREFIX/bin:"*) ;; *) echo "note: $PREFIX/bin is not in your PATH" ;; esac
echo "to make vfm your file manager (folders, \"Show in folder\", Open / Save dialogs), run as yourself:"
echo "  $PREFIX/bin/vfm --set-default"
