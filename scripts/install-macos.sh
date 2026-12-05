#!/usr/bin/env bash
# =====================================================================
#  Tinker Agent installer for macOS: the same job as install.sh, but
#  with launchd instead of systemd. The graphical installer runs it;
#  to run it by hand:
#      sudo TINKER_USER=you bash install-macos.sh /path/to/tinker-agent
#
#  Settings (all optional except TINKER_USER when not using sudo):
#      TINKER_USER, TINKER_DATA_DIR, TINKER_PORT, TINKER_RESULT_FILE, TINKER_GUI
#  Safe to run again: it updates the Agent and keeps your token.
# =====================================================================
set -euo pipefail

say()  { printf '\n==> %s\n' "$*"; }
warn() { printf '!! %s\n' "$*"; }
die()  { printf '\nERROR: %s\n' "$*" >&2; exit 1; }
step() { if [ -n "${TINKER_GUI:-}" ]; then printf '##tinker-step %s\n' "$1"; fi; }

# ---- 0. Checks ------------------------------------------------------
[ "$(id -u)" -eq 0 ] || exec sudo bash "$0" "$@"

BINARY="${1:-$(dirname "$0")/tinker-agent}"
[ -f "$BINARY" ] || die "Can't find the tinker-agent program at $BINARY"

RUN_USER="${TINKER_USER:-${SUDO_USER:-}}"
[ -n "$RUN_USER" ] && [ "$RUN_USER" != "root" ] \
  || die "Choose the account the Agent should run as (not root)."
id "$RUN_USER" >/dev/null 2>&1 || die "User $RUN_USER doesn't exist."
RUN_HOME="$(dscl . -read "/Users/$RUN_USER" NFSHomeDirectory | awk '{print $2}')"
RUN_GROUP="$(id -gn "$RUN_USER")"

APP_DIR="/Library/Application Support/Tinker"
CONFIG_FILE="$APP_DIR/agent.env"
JAVA_DIR="$APP_DIR/java"
BIN_PATH="${BIN_PATH:-/usr/local/bin/tinker-agent}"
LABEL=gg.tinker.agent
PLIST="/Library/LaunchDaemons/$LABEL.plist"
LOG_FILE=/Library/Logs/tinker-agent.log
DATA_DIR="${TINKER_DATA_DIR:-$RUN_HOME/tinker/servers}"
case "$DATA_DIR" in
  "~") DATA_DIR="$RUN_HOME" ;;
  "~/"*) DATA_DIR="$RUN_HOME/${DATA_DIR#\~/}" ;;
esac
PORT="${TINKER_PORT:-7122}"
case "$PORT" in '' | *[!0-9]*) die "The port must be a number, like 7122." ;; esac

# ---- 1. Java 25 -----------------------------------------------------
step java
java_major() { "$1" -version 2>&1 | sed -n 's/.* version "\([0-9]*\).*/\1/p' | head -n1; }

find_java() {
  local j home
  if home="$(/usr/libexec/java_home -v 25+ 2>/dev/null)"; then
    echo "$home/bin/java"
    return 0
  fi
  for j in "$JAVA_DIR"/*/Contents/Home/bin/java /opt/homebrew/opt/openjdk/bin/java \
           /usr/local/opt/openjdk/bin/java; do
    [ -x "$j" ] || continue
    if [ "$(java_major "$j")" -ge 25 ] 2>/dev/null; then
      echo "$j"
      return 0
    fi
  done
  return 1
}

if JAVA_BIN="$(find_java)"; then
  say "Java $(java_major "$JAVA_BIN") is already installed"
else
  case "$(uname -m)" in
    arm64) JARCH=aarch64 ;;
    x86_64) JARCH=x64 ;;
    *) die "Unknown processor type: $(uname -m)" ;;
  esac
  say "Downloading Java 25 (Eclipse Temurin)... this can take a few minutes"
  mkdir -p "$JAVA_DIR"
  TMP_TAR="$(mktemp -t tinker-java).tar.gz"
  curl -fL --retry 3 -o "$TMP_TAR" \
    "https://api.adoptium.net/v3/binary/latest/25/ga/mac/$JARCH/jre/hotspot/normal/eclipse" \
    || die "Couldn't download Java. Check your internet connection."
  rm -rf "${JAVA_DIR:?}"/*
  tar -xzf "$TMP_TAR" -C "$JAVA_DIR"
  rm -f "$TMP_TAR"
  JAVA_BIN="$(find_java)" || die "Java 25 didn't install."
  say "Installed Java $(java_major "$JAVA_BIN")"
fi

# ---- 2. The Agent program -------------------------------------------
step agent
say "Installing the Agent program to ${BIN_PATH}..."
mkdir -p /usr/local/bin
install -m 0755 "$BINARY" "${BIN_PATH}.new"
mv -f "${BIN_PATH}.new" "${BIN_PATH}"
xattr -d com.apple.quarantine "${BIN_PATH}" 2>/dev/null || true

say "Making sure the servers folder exists: $DATA_DIR"
if ! sudo -u "$RUN_USER" mkdir -p "$DATA_DIR" 2>/dev/null; then
  mkdir -p "$DATA_DIR"
  chown "$RUN_USER:$RUN_GROUP" "$DATA_DIR"
fi

# ---- 3. Settings + token --------------------------------------------
step token
mkdir -p "$APP_DIR"
TOKEN=""
if [ -f "$CONFIG_FILE" ]; then
  TOKEN="$(sed -n 's/^TINKER_TOKEN=//p' "$CONFIG_FILE" | head -n1)"
fi
if [ -n "$TOKEN" ]; then
  say "Keeping your existing token"
else
  say "Creating a new token (the password Dash uses)..."
  TOKEN="$(head -c 16 /dev/urandom | od -An -tx1 | tr -d ' \n')"
fi
cat > "$CONFIG_FILE" <<EOF
# Tinker Agent settings. After editing, restart the Agent:
#   sudo launchctl kickstart -k system/$LABEL
TINKER_TOKEN=$TOKEN
TINKER_DATA_DIR=$DATA_DIR
TINKER_LISTEN=:$PORT
TINKER_JAVA=$JAVA_BIN
EOF
# The Agent reads this file itself, as $RUN_USER. Nobody else can.
chown "$RUN_USER:$RUN_GROUP" "$CONFIG_FILE"
chmod 600 "$CONFIG_FILE"

# ---- 4. Run it 24/7 with launchd ------------------------------------
step service
say "Setting up the background service…"
touch "$LOG_FILE"
chown "$RUN_USER:$RUN_GROUP" "$LOG_FILE"
cat > "$PLIST" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>$LABEL</string>
  <key>ProgramArguments</key>
  <array>
    <string>${BIN_PATH}</string>
    <string>--config</string>
    <string>$CONFIG_FILE</string>
  </array>
  <key>UserName</key><string>$RUN_USER</string>
  <key>WorkingDirectory</key><string>$RUN_HOME</string>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
  <key>ExitTimeOut</key><integer>90</integer>
  <key>StandardOutPath</key><string>$LOG_FILE</string>
  <key>StandardErrorPath</key><string>$LOG_FILE</string>
</dict>
</plist>
EOF
chown root:wheel "$PLIST"
chmod 644 "$PLIST"

# ---- 5. Firewall ----------------------------------------------------
FW=/usr/libexec/ApplicationFirewall/socketfilterfw
if [ -x "$FW" ] && "$FW" --getglobalstate 2>/dev/null | grep -q "enabled"; then
  say "Allowing the Agent and Java through the macOS firewall…"
  for app in "${BIN_PATH}" "${JAVA_BIN:-}"; do
    "$FW" --add "$app" >/dev/null 2>&1 || true
    "$FW" --unblockapp "$app" >/dev/null 2>&1 || true
  done
fi

# ---- 6. Start (or restart) it ---------------------------------------
step start
if launchctl print "system/$LABEL" >/dev/null 2>&1; then
  say "Restarting the Agent (running Minecraft servers are saved and stopped first)…"
  launchctl bootout "system/$LABEL" 2>/dev/null || true
  for _ in $(seq 1 100); do
    launchctl print "system/$LABEL" >/dev/null 2>&1 || break
    sleep 1
  done
else
  say "Starting the Agent…"
fi
launchctl bootstrap system "$PLIST"
launchctl enable "system/$LABEL"

# ---- 7. Check it really answers -------------------------------------
OK=""
for _ in $(seq 1 20); do
  if curl -fsS -X POST -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
       -d '{}' "http://127.0.0.1:$PORT/tinker.v1.AgentService/GetInfo" >/dev/null 2>&1; then
    OK=yes
    break
  fi
  sleep 0.5
done
[ -n "$OK" ] || die "The Agent didn't start. See why in $LOG_FILE"

IFACE="$(route -n get default 2>/dev/null | awk '/interface:/{print $2}')"
IP="$(ipconfig getifaddr "${IFACE:-en0}" 2>/dev/null || true)"
[ -n "$IP" ] || IP="$(ipconfig getifaddr en1 2>/dev/null || echo 127.0.0.1)"

PID="$(launchctl list | awk -v l="$LABEL" '$3==l && $1 ~ /^[0-9]+$/ {print $1; exit}' || true)"
if [ -n "${TINKER_RESULT_FILE:-}" ]; then
  json_esc() { printf '%s' "$1" | sed 's/\\/\\\\/g; s/"/\\"/g'; }
  ( umask 077
    printf '{"token":"%s","address":"%s","port":%s,"dataDir":"%s","configFile":"%s","pid":"%s"}\n' \
      "$(json_esc "$TOKEN")" "$(json_esc "$IP")" "$PORT" "$(json_esc "$DATA_DIR")" "$(json_esc "$CONFIG_FILE")" "$(json_esc "$PID")" > "$TINKER_RESULT_FILE" )
  chown "${SUDO_UID:-$RUN_USER}" "$TINKER_RESULT_FILE" 2>/dev/null || true
fi

cat <<EOF

  Tinker Agent is running!
     Address:  $IP
     Port:     $PORT
     Token:    $TOKEN

  See the token again any time:  sudo cat "$CONFIG_FILE"
  Watch the Agent's log:          tail -f $LOG_FILE
EOF
