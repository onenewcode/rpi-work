#!/usr/bin/env bash
set -euo pipefail

bundle=$(cd -- "$(dirname -- "$0")" && pwd -P)
binary="$bundle/WorkrPi"
if [[ ! -x "$binary" ]]; then
    binary="$bundle/RpiWork"
fi
[[ -x "$binary" && -f "$bundle/rpi-512.png" ]]
data=${XDG_DATA_HOME:-$HOME/.local/share}
[[ "$data" == /* ]] || data="$HOME/.local/share"
icon_dir="$data/icons/hicolor/512x512/apps"
applications="$data/applications"
app_id=com.pirust.rpiwork

# Launch through a symlink so the desktop entry needs only a stable path.
launcher_dir="$data/$app_id"
launcher="$launcher_dir/RpiWork"
case "$launcher" in
    *$'\n'*|*$'\r'*|*\"*) printf 'The desktop data path contains an unsupported character.\n' >&2; exit 1 ;;
esac
exec_path=${launcher//\\/\\\\\\\\}
exec_path=${exec_path//\$/\\\\\\\$}
exec_path=${exec_path//\`/\\\\\\\`}
exec_path=${exec_path//%/%%}
exec_path=${exec_path//$'\t'/\\t}

install -d -- "$icon_dir" "$applications" "$launcher_dir"
ln -sfn -- "$binary" "$launcher"
install -m 0644 -- "$bundle/rpi-512.png" "$icon_dir/$app_id.png"
entry=$(mktemp "$applications/.$app_id.XXXXXXXX")
trap 'rm -f -- "$entry"' EXIT
cat > "$entry" <<DESKTOP
[Desktop Entry]
Type=Application
Name=WorkrPi
Exec="$exec_path"
Icon=$app_id
StartupWMClass=$app_id
Terminal=false
Categories=Development;
DESKTOP
chmod 0644 "$entry"
mv -f -- "$entry" "$applications/$app_id.desktop"
printf '%s\n' "$applications/$app_id.desktop"
