#!/bin/bash
# Installs Cubel in this machine, or updates it. Run it as root:
#
#   ./install.sh                       install the newest version, or update to it
#   ./install.sh --version v0.1.0      a version in particular
#   ./install.sh --binary ./cubel      a program that you built
#   ./install.sh --port 9000           another port for the web page (8080)
#   ./install.sh --data /mnt/cubel     another folder for everything
#   ./install.sh --behind-proxy        a reverse proxy, such as Caddy, is always in front
#       --no-proxy                     ...or not any more
#   ./install.sh --no-https            without encryption, only behind a VPN or alike
#       --https                        ...or with it again
#   ./install.sh --import /old/data    bring what Cubel 0.0.x had...
#       --import-backups /old/backups  ...and its backups
#   ./install.sh --restart             read /etc/cubel/cubel.env again; also takes the
#                                      options of the proxy and HTTPS
#   ./install.sh --uninstall           remove the program, keeping the data
#
# Root is only needed to install. Cubel and its servers run as the user
# "cubel", which can do nothing else in the machine.
set -euo pipefail

user=cubel
home=/var/lib/cubel
program=/usr/local/bin/cubel
settings=/etc/cubel/cubel.env
unit=/etc/systemd/user/cubel.service
delegate=/etc/systemd/system/user@.service.d/cubel.conf
releases=https://github.com/Joelpcm/Cubel/releases

if [ -t 2 ]; then blue=$'\033[1;36m' red=$'\033[1;31m' plain=$'\033[0m'; else blue='' red='' plain=''; fi
say() { echo "$blue==>$plain $*"; }
fail() { echo "${red}Error:$plain $*" >&2; exit 1; }

version='' binary='' port='' data='' proxy='' https='' old='' old_backups='' action=install
while [ $# -gt 0 ]; do
  case "$1" in
    --version) version="${2:?--version needs one, such as v0.1.0}"; shift 2 ;;
    --binary) binary="${2:?--binary needs a file}"; shift 2 ;;
    --port) port="${2:?--port needs a number}"; shift 2 ;;
    --data) data="${2:?--data needs a folder}"; shift 2 ;;
    --behind-proxy) proxy=true; shift ;;
    --no-proxy) proxy=false; shift ;;
    --https) https=true; shift ;;
    --no-https) https=false; shift ;;
    --import) old="${2:?--import needs a folder}"; shift 2 ;;
    --import-backups) old_backups="${2:?--import-backups needs a folder}"; shift 2 ;;
    --restart) action=restart; shift ;;
    --uninstall) action=uninstall; shift ;;
    -h | --help) sed -n '2,18s/^# \{0,1\}//p' "$0"; exit ;;
    *) fail "unknown option: $1 (see --help)" ;;
  esac
done

[ "$(id -u)" = 0 ] || fail "run it as root, for example with sudo"
[ -d /run/systemd/system ] || fail "this installer needs systemd"

as_user() {
  local id
  id=$(id -u "$user")
  runuser -u "$user" -- env -C "$home" HOME="$home" XDG_RUNTIME_DIR="/run/user/$id" \
    DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/$id/bus" "$@"
}
setting() { if [ -f "$settings" ]; then sed -nE "s/^$1=//p" "$settings" | tail -n 1; fi; }
set_setting() {
  if grep -q "^$1=" "$settings"; then sed -i "s|^$1=.*|$1=$2|" "$settings"; else echo "$1=$2" >> "$settings"; fi
}
logs() { journalctl _SYSTEMD_USER_UNIT=cubel.service --since "@$1" -o cat --no-pager 2> /dev/null || true; }
healthy() {
  local good=0 port
  port=$(setting CUBEL_SERVER_PORT)
  # Three times in a row: one that dies and starts again also answers at times.
  for _ in $(seq 60); do
    if curl -fsS -o /dev/null --max-time 2 "http://$(address):${port:-8080}/" 2> /dev/null; then
      good=$((good + 1))
    else
      good=0
    fi
    [ "$good" -lt 3 ] || return 0
    sleep 1
  done
  return 1
}
address() {
  local host
  host=$(setting CUBEL_SERVER_HOST)
  case "${host:-0.0.0.0}" in 0.0.0.0 | ::) echo 127.0.0.1 ;; *:*) echo "[$host]" ;; *) echo "$host" ;; esac
}

if [ "$action" != install ]; then
  [ -f "$unit" ] || fail "Cubel is not installed"
fi
if [ "$action" = restart ]; then
  [ -z "$proxy" ] || set_setting CUBEL_SERVER_TRUST_PROXY "$proxy"
  [ -z "$https" ] || set_setting CUBEL_SERVER_HTTPS "$https"
  since=$(date +%s)
  as_user systemctl --user restart cubel.service
  healthy || { logs "$since" | tail -n 15; fail "it did not start"; }
  say "Cubel is running with the new settings"
  exit
fi
if [ "$action" = uninstall ]; then
  data=$(setting CUBEL_STORAGE_DATA_DIR)
  say "Closing Cubel and its servers (each one saves first)"
  as_user systemctl --user disable --now --quiet cubel.service || true
  as_user podman stop --all --time 120 > /dev/null || true
  loginctl disable-linger "$user" || true
  rm -f "$unit" "$program" "$program.old" "$delegate"
  rmdir --ignore-fail-on-non-empty "$(dirname "$delegate")" 2> /dev/null || true
  systemctl daemon-reload
  say "Cubel is gone. Your servers and backups are still in $data"
  echo "    and its settings in $settings. To delete everything, once nobody needs it:"
  echo "    userdel --remove $user; rm -rf /etc/cubel '$data'"
  exit
fi

# ------------------------------------------------------------- What it needs
case "$(uname -m)" in
  x86_64) kind=linux-amd64 ;;
  aarch64) kind=linux-arm64 ;;
  *) fail "there is no Cubel for $(uname -m)" ;;
esac
if [ -n "$port" ] && { ! [[ "$port" =~ ^[0-9]{4,5}$ ]] || [ "$port" -lt 1024 ] || [ "$port" -gt 65535 ]; }; then
  fail "use a port from 1024 to 65535"
fi
if [ -n "$data" ]; then
  data=$(realpath -m "$data")
  [[ "$data" =~ ^/[A-Za-z0-9._/-]+$ ]] || fail "use a folder without spaces or symbols: $data"
fi
[ -z "$binary" ] || [ -f "$binary" ] || fail "$binary does not exist"
if [ -n "$old_backups" ] && [ -z "$old" ]; then fail "--import-backups goes with --import"; fi
for folder in $old $old_backups; do [ -d "$folder" ] || fail "$folder does not exist"; done
if [ -n "$old" ]; then
  old=$(realpath "$old")
  [ -f "$old/cubel.db" ] || fail "there is no cubel.db in $old: it is not the data folder of Cubel 0.0.x"
  current=${data:-$(setting CUBEL_STORAGE_DATA_DIR)}
  if [ -f "${current:-$home/data}/panel.db" ]; then
    fail "this Cubel already has data in ${current:-$home/data}. Things are only brought to a new one."
  fi
  if command -v docker > /dev/null && docker ps -q 2> /dev/null | xargs -r docker inspect \
    --format '{{range .Mounts}}{{println .Source}}{{end}}' | grep -qE "^$old(/|$)"; then
    fail "the old Cubel or one of its servers is still running. Stop them all first, so that nothing changes while it is copied."
  fi
fi

missing=()
for name in podman pasta ss curl newuidmap dbus-daemon; do
  command -v "$name" > /dev/null || missing+=("$name")
done
if [ ${#missing[@]} -gt 0 ]; then
  say "Installing what is missing: ${missing[*]}"
  if command -v apt-get > /dev/null; then
    apt-get update -q > /dev/null
    DEBIAN_FRONTEND=noninteractive apt-get install -y -q podman passt uidmap iproute2 curl dbus-user-session > /dev/null
  elif command -v dnf > /dev/null; then
    dnf install -y -q podman passt shadow-utils iproute curl dbus-daemon > /dev/null
  else
    fail "install these and try again: podman, passt, uidmap (newuidmap), iproute2, curl and dbus"
  fi
fi
podman=$(podman version --format '{{.Client.Version}}')
[ "$(printf '5.0\n%s\n' "$podman" | sort -V | head -n 1)" = 5.0 ] \
  || fail "Podman $podman is too old: 5.0 or later is needed (Debian 13 and Ubuntu 25.04 have it)"
[ -c /dev/net/tun ] || fail "/dev/net/tun is missing, and the network of the servers needs it.
  In a container of Proxmox: Resources > Add > Device Passthrough > /dev/net/tun, and restart it."

# ----------------------------------------------------------------- Its user
if ! id "$user" > /dev/null 2>&1; then
  say "Creating the user $user"
  useradd --create-home --home-dir "$home" --shell /usr/sbin/nologin --comment "Cubel" "$user"
fi
# Containers of Proxmox only have 65536 identifiers, and the usual range for
# Podman starts after them.
last=$(awk '{ if ($1 + $3 > n) n = $1 + $3 } END { print n }' /proc/self/uid_map)
for file in /etc/subuid /etc/subgid; do
  range=$(awk -F: -v user="$user" '$1 == user { print $2 + $3; exit }' "$file" 2> /dev/null || true)
  if [ -z "$range" ] || [ "$range" -gt "$last" ]; then
    if [ "$last" -le 65536 ]; then new=10000:55000; else new=''; fi
    [ -n "$new" ] || fail "the user $user has no range of its own in $file. Add one with:
  usermod --add-subuids 100000-165535 --add-subgids 100000-165535 $user"
    sed -i "/^$user:/d" "$file"
    echo "$user:$new" >> "$file"
  fi
done
if [ ! -f "$delegate" ]; then
  mkdir -p "$(dirname "$delegate")"
  # Without this, the memory and processor of a server could not be limited.
  printf '[Service]\nDelegate=cpu cpuset io memory pids\n' > "$delegate"
  systemctl daemon-reload
fi
loginctl enable-linger "$user"
for _ in $(seq 30); do [ ! -S "/run/user/$(id -u "$user")/bus" ] || break; sleep 1; done
as_user systemctl --user show-environment > /dev/null || fail "the session of the user $user did not start"
as_user podman unshare true || fail "Podman does not work for the user $user"
as_user systemctl --user enable --now --quiet podman.socket

# -------------------------------------------------------------- The program
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
if [ -z "$binary" ]; then
  from="$releases/latest/download"
  [ -z "$version" ] || from="$releases/download/$version"
  say "Downloading Cubel ${version:-(the newest version)}"
  for file in "cubel-$kind.tar.gz" SHA256SUMS; do
    curl -fsSL --proto '=https' -o "$work/$file" "$from/$file" || fail "could not download $from/$file"
  done
  (cd "$work" && sha256sum --check --quiet --ignore-missing SHA256SUMS) || fail "the download is damaged: try again"
  tar -xzf "$work/cubel-$kind.tar.gz" -C "$work" cubel
  binary="$work/cubel"
fi
install -m 755 "$binary" "$program.new"
new=$("$program.new" --version) || { rm -f "$program.new"; fail "this program does not work in this machine"; }

# ------------------------------------------------------------- Its settings
here=$(dirname "$(readlink -f "$0")")
mkdir -p /etc/cubel
if [ ! -f "$settings" ]; then
  if [ -f "$here/deploy/cubel.env" ]; then cp "$here/deploy/cubel.env" "$settings"; else tar -xzOf "$work/cubel-$kind.tar.gz" cubel.env > "$settings"; fi
fi
# It may have passwords of other services.
chown "root:$user" "$settings"
chmod 640 "$settings"
if [ -n "$data" ] && [ -f "$(setting CUBEL_STORAGE_DATA_DIR)/panel.db" ] && [ "$data" != "$(setting CUBEL_STORAGE_DATA_DIR)" ]; then
  rm -f "$program.new"
  fail "Cubel already has its data in $(setting CUBEL_STORAGE_DATA_DIR). Move that folder and change $settings instead."
fi
[ -z "$port" ] || set_setting CUBEL_SERVER_PORT "$port"
[ -z "$data" ] || set_setting CUBEL_STORAGE_DATA_DIR "$data"
[ -z "$proxy" ] || set_setting CUBEL_SERVER_TRUST_PROXY "$proxy"
[ -z "$https" ] || set_setting CUBEL_SERVER_HTTPS "$https"
data=$(setting CUBEL_STORAGE_DATA_DIR)
[ -n "$data" ] || fail "CUBEL_STORAGE_DATA_DIR is missing in $settings"
if [ ! -d "$data" ]; then install -d -m 700 -o "$user" -g "$user" "$data"; fi
as_user test -w "$data" || fail "the user $user cannot write in $data. It needs to own that folder (chown $user: $data) and to be able to enter the ones above."
if [ -f "$here/deploy/cubel.service" ]; then cp "$here/deploy/cubel.service" "$unit"; else tar -xzOf "$work/cubel-$kind.tar.gz" cubel.service > "$unit"; fi
chmod 644 "$unit"
as_user systemctl --user daemon-reload

# ------------------------------------------------------------- The old data
if [ -n "$old" ]; then
  needed=$(du -sm "$old" ${old_backups:+"$old_backups"} | awk '{ n += $1 } END { print n }')
  free=$(df --output=avail -BM "$data" | tail -n 1 | tr -dc 0-9)
  [ "$free" -gt "$needed" ] || fail "there is not enough room in $data: $needed MB are needed and $free are free"
  say "Copying $needed MB of the old Cubel, which stays as it is"
  copy="$data/.old"
  rm -rf "$copy"
  mkdir "$copy"
  cp -a "$old" "$copy/data"
  [ -z "$old_backups" ] || cp -a "$old_backups" "$copy/backups"
  chown -R "$user:$user" "$copy"
  mv "$program.new" "$program"
  given=("$copy/data")
  [ -z "$old_backups" ] || given+=("$copy/backups")
  if ! as_user env CUBEL_STORAGE_DATA_DIR="$data" "$program" import "${given[@]}" --move; then
    rm -rf "$copy"
    rm -f "$data"/panel.db*
    fail "nothing was brought. The old data is as it was."
  fi
  rm -rf "$copy"
fi

# ------------------------------------------------------------------ Start it
since=$(date +%s)
kept=''
if [ -f "$program" ] && [ -f "$program.new" ] && [ -f "$data/panel.db" ]; then
  say "Updating from $("$program" --version) to $new"
  as_user systemctl --user stop cubel.service
  kept="$data/before-update"
  # As its user: root would follow the links that a panel taken over left.
  as_user rm -rf "$kept"
  as_user mkdir -m 700 "$kept"
  # shellcheck disable=SC2016
  as_user sh -c 'cp -a "$1"/panel.db* "$2/"' - "$data" "$kept"
  cp -a "$program" "$program.old"
fi
[ ! -f "$program.new" ] || mv "$program.new" "$program"
as_user systemctl --user enable --quiet cubel.service
as_user systemctl --user restart cubel.service || true
if ! healthy; then
  logs "$since" | tail -n 15
  [ -n "$kept" ] || fail "Cubel did not start. What it says is above."
  say "The new version does not work: going back to the one there was"
  as_user systemctl --user stop cubel.service || true
  # shellcheck disable=SC2016
  as_user sh -c 'rm -f "$1"/panel.db*; cp -a "$2"/panel.db* "$1/"' - "$data" "$kept"
  mv "$program.old" "$program"
  as_user systemctl --user restart cubel.service
  healthy || fail "it does not start either. See:  journalctl _SYSTEMD_USER_UNIT=cubel.service"
  fail "the update was undone, and Cubel is running as before."
fi

ip=$(ip -4 route get 1.1.1.1 2> /dev/null | sed -nE 's/.* src ([0-9.]+).*/\1/p' | head -n 1 || true)
scheme=https
case "$(setting CUBEL_SERVER_HTTPS | tr '[:upper:]' '[:lower:]')" in 0 | false | no | off) scheme=http ;; esac
say "$new is running:  $scheme://${ip:-localhost}:$(setting CUBEL_SERVER_PORT)"
if [ "$scheme" = https ] && [ ! -f "$data/tls/own.crt" ]; then
  echo "    The browser warns the first time, as Cubel makes its own certificate: go on"
  echo "    to the page. Settings -> HTTPS explains how to remove the warning."
fi
code=$(logs "$since" | sed -nE 's/.*setup code: ([^ ]+).*/\1/p' | tail -n 1)
[ -z "$code" ] || echo "    Setup code, to create the first account:  $code"
echo "    Its settings are in $settings"
