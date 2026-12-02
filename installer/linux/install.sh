#!/bin/sh
# Installs Roomhop for the current user (no root needed).
# Run from the project folder:  sh installer/linux/install.sh
# Builds with cargo if there's no release binary yet.
set -eu

BIN=roomhop
NAME=Roomhop
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root"

if [ ! -f "target/release/$BIN" ]; then
    echo "Building release binary..."
    cargo build --release
fi

bindir="${XDG_BIN_HOME:-$HOME/.local/bin}"
datadir="${XDG_DATA_HOME:-$HOME/.local/share}"
mkdir -p "$bindir" "$datadir/applications" "$datadir/icons/hicolor/256x256/apps"

cp "target/release/$BIN" "$bindir/$BIN"
chmod 755 "$bindir/$BIN"
cp assets/icon.png "$datadir/icons/hicolor/256x256/apps/$BIN.png"

cat > "$datadir/applications/$BIN.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=$NAME
Comment=Switch display setups from a hotkey or your phone
Exec=$bindir/$BIN settings
Icon=$BIN
Terminal=false
Categories=Utility;Settings;HardwareSettings;
DESKTOP

echo "Installed $bindir/$BIN"
case ":$PATH:" in
    *":$bindir:"*) ;;
    *) echo "Note: $bindir isn't on your PATH yet." ;;
esac

command -v pactl >/dev/null 2>&1 || echo "Tip: install pactl (pulseaudio-utils) to switch sound outputs with a profile."

if [ -n "${HYPRLAND_INSTANCE_SIGNATURE:-}" ]; then
    cat <<HYPR

Hyprland doesn't let apps grab global hotkeys, so bind them in
~/.config/hypr/hyprland.conf, for example:

    exec-once = $BIN
    bind = CTRL ALT SHIFT, K, exec, $BIN keep
    bind = CTRL ALT SHIFT, D, exec, $BIN panic
    bind = CTRL ALT SHIFT, 1, exec, $BIN switch Desk
    bind = CTRL ALT SHIFT, 2, exec, $BIN switch TV

HYPR
else
    echo
    echo "Run '$BIN' and it stays in the background; 'Start when you log in' in its settings adds a desktop autostart entry here."
fi
