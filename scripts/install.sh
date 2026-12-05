#!/usr/bin/env bash
# =====================================================================
#  Tinker Agent installer: sets up EVERYTHING on the Linux server PC.
#
#  You normally don't run this yourself: scripts/deploy.sh (on your Mac)
#  copies it over and runs it. To run it by hand on the server:
#      sudo bash install.sh /path/to/tinker-agent
#
#  Supports Debian/Ubuntu (apt) and Arch-based distributions (pacman).
#  Safe to run again: it updates the Agent and keeps your token,
#  settings and Minecraft servers.
#
#  The graphical installer (installer/) runs this same script. It can set:
#      TINKER_USER         the account the Agent runs as
#      TINKER_DATA_DIR     where Minecraft servers live (default ~/tinker/servers)
#      TINKER_PORT         the Agent's port (default 7122)
#      TINKER_RESULT_FILE  where to write the connection details as JSON
#      TINKER_GUI=1        print "##tinker-step <name>" progress markers
# =====================================================================
set -euo pipefail

say()  { printf '\n\033[1;32m==>\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m!!\033[0m %s\n' "$*"; }
die()  { printf '\n\033[1;31mERROR:\033[0m %s\n' "$*" >&2; exit 1; }
step() { if [ -n "${TINKER_GUI:-}" ]; then printf '##tinker-step %s\n' "$1"; fi; }

# ---- 0. Checks ------------------------------------------------------
[ "$(id -u)" -eq 0 ] || exec sudo bash "$0" "$@"   # re-run with sudo

BINARY="${1:-$(dirname "$0")/tinker-agent}"
[ -f "$BINARY" ] || die "Can't find the tinker-agent program at $BINARY"
if command -v apt-get >/dev/null; then
  PKG_MANAGER=apt
elif command -v pacman >/dev/null; then
  PKG_MANAGER=pacman
else
  die "Supported package managers are apt-get (Debian/Ubuntu) and pacman (Arch/CachyOS)."
fi
command -v systemctl >/dev/null || die "systemd is required."

# The Agent runs as your normal user (not root), the same as in Part 1.
RUN_USER="${TINKER_USER:-${SUDO_USER:-}}"
[ -n "$RUN_USER" ] && [ "$RUN_USER" != "root" ] \
  || die "Run this with sudo from your normal account, or set TINKER_USER=yourname."
id "$RUN_USER" >/dev/null 2>&1 || die "User $RUN_USER doesn't exist."
RUN_HOME="$(getent passwd "$RUN_USER" | cut -d: -f6)"
DATA_DIR="${TINKER_DATA_DIR:-$RUN_HOME/tinker/servers}"
case "$DATA_DIR" in
  "~") DATA_DIR="$RUN_HOME" ;;
  "~/"*) DATA_DIR="$RUN_HOME/${DATA_DIR#\~/}" ;;
esac
ENV_FILE=/etc/tinker-agent.env
SERVICE_FILE=/etc/systemd/system/tinker-agent.service
PORT="${TINKER_PORT:-7122}"
case "$PORT" in '' | *[!0-9]*) die "The port must be a number, like 7122." ;; esac

# ---- 1. Tools + Java 25 ---------------------------------------------
step java
say "Installing tools (curl)…"
if [ "$PKG_MANAGER" = apt ]; then
  apt-get update -qq
  apt-get install -y -qq curl ca-certificates >/dev/null
else
  pacman -Syu --needed --noconfirm curl ca-certificates
fi

# Prints the major version of a java program, like 25.
java_major() { "$1" -version 2>&1 | sed -n 's/.* version "\([0-9]*\).*/\1/p' | head -n1; }

# Finds an installed Java that's 25 or newer.
find_java() {
  local j
  for j in "$(command -v java 2>/dev/null || true)" /usr/lib/jvm/*/bin/java; do
    [ -x "$j" ] || continue
    if [ "$(java_major "$j")" -ge 25 ] 2>/dev/null; then
      readlink -f "$j"
      return 0
    fi
  done
  return 1
}

if JAVA_BIN="$(find_java)"; then
  say "Java $(java_major "$JAVA_BIN") is already installed"
else
  say "Installing Java 25 (Minecraft 26.x needs it)… this can take a few minutes"
  if [ "$PKG_MANAGER" = apt ]; then
    if ! apt-get install -y -qq openjdk-25-jre-headless >/dev/null 2>&1; then
      say "Java 25 isn't available in the configured repositories, so using Eclipse Temurin instead…"
      apt-get install -y -qq gpg >/dev/null
      curl -fsSL https://packages.adoptium.net/artifactory/api/gpg/key/public \
        | gpg --dearmor --yes -o /usr/share/keyrings/adoptium.gpg
      CODENAME="$(. /etc/os-release && echo "${VERSION_CODENAME:-}")"
      echo "deb [signed-by=/usr/share/keyrings/adoptium.gpg] https://packages.adoptium.net/artifactory/deb $CODENAME main" \
        > /etc/apt/sources.list.d/adoptium.list
      apt-get update -qq
      apt-get install -y -qq temurin-25-jre >/dev/null
    fi
  else
    pacman -S --needed --noconfirm jre-openjdk-headless
  fi
  JAVA_BIN="$(find_java)" || die "Java 25 didn't install. Paste this whole output to the Tinker team."
  say "Installed Java $(java_major "$JAVA_BIN")"
fi

# ---- 2. The Agent program -------------------------------------------
step agent
say "Installing the Agent program to /usr/local/bin/tinker-agent…"
install -m 0755 "$BINARY" /usr/local/bin/tinker-agent.new
mv -f /usr/local/bin/tinker-agent.new /usr/local/bin/tinker-agent

say "Making sure the servers folder exists: $DATA_DIR"
if ! sudo -u "$RUN_USER" mkdir -p "$DATA_DIR" 2>/dev/null; then
  mkdir -p "$DATA_DIR"
  chown "$RUN_USER":"$(id -gn "$RUN_USER")" "$DATA_DIR"
fi

# ---- 3. Settings + token (password) ---------------------------------
step token
TOKEN=""
if [ -f "$ENV_FILE" ]; then
  TOKEN="$(sed -n 's/^TINKER_TOKEN=//p' "$ENV_FILE" | head -n1)"
fi
if [ -n "$TOKEN" ]; then
  say "Keeping your existing token"
else
  say "Creating a new token (the password Dash uses)…"
  TOKEN="$(head -c 16 /dev/urandom | od -An -tx1 | tr -d ' \n')"
fi
cat > "$ENV_FILE" <<EOF
# Tinker Agent settings. After editing: sudo systemctl restart tinker-agent
TINKER_TOKEN=$TOKEN
TINKER_DATA_DIR=$DATA_DIR
TINKER_LISTEN=:$PORT
TINKER_JAVA=$JAVA_BIN
EOF
chmod 600 "$ENV_FILE" # only root can read the token

# ---- 4. Run it 24/7 with systemd ------------------------------------
step service
say "Setting up the background service…"
cat > "$SERVICE_FILE" <<EOF
[Unit]
Description=Tinker Agent
After=network-online.target
Wants=network-online.target

[Service]
User=$RUN_USER
EnvironmentFile=$ENV_FILE
ExecStart=/usr/local/bin/tinker-agent
Restart=on-failure
RestartSec=3
# On stop, only the Agent is told to quit. It then stops each Minecraft
# server properly so worlds are saved. Anything left after 90s is killed.
KillMode=mixed
TimeoutStopSec=90

[Install]
WantedBy=multi-user.target
EOF

# ---- 5. Crafty Controller (for importing) ---------------------------
if getent group crafty >/dev/null; then
  say "Found Crafty Controller: letting the Agent read its servers (for importing)"
  usermod -aG crafty "$RUN_USER"
fi

# ---- 6. Firewall ----------------------------------------------------
if command -v ufw >/dev/null && ufw status | grep -q "Status: active"; then
  say "Opening the firewall (Agent: home network only; Minecraft: 25565-25575)…"
  ufw allow from 192.168.0.0/16 to any port "$PORT" proto tcp >/dev/null
  ufw allow from 10.0.0.0/8 to any port "$PORT" proto tcp >/dev/null
  ufw allow 25565:25575/tcp >/dev/null
fi

# ---- 7. Start (or restart) it ---------------------------------------
step start
systemctl daemon-reload
systemctl enable tinker-agent >/dev/null 2>&1
if systemctl is-active --quiet tinker-agent; then
  say "Restarting the Agent (running Minecraft servers are saved and stopped first)…"
else
  say "Starting the Agent…"
fi
systemctl restart tinker-agent

# ---- 8. Check it really answers -------------------------------------
OK=""
for _ in $(seq 1 20); do
  if curl -fsS -X POST -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
       -d '{}' "http://127.0.0.1:$PORT/tinker.v1.AgentService/GetInfo" >/dev/null 2>&1; then
    OK=yes
    break
  fi
  sleep 0.5
done
[ -n "$OK" ] || die "The Agent didn't start. See why with: journalctl -u tinker-agent -n 50"

if [ -x "$RUN_HOME/tinker-agent" ]; then
  warn "The old copy at $RUN_HOME/tinker-agent isn't used any more. You can delete it."
fi

IP="$(hostname -I 2>/dev/null | awk '{print $1}' || true)"
[ -n "$IP" ] || IP="$(ip -4 route get 1.1.1.1 2>/dev/null | awk '{for(i=1;i<=NF;i++) if($i=="src"){print $(i+1); exit}}' || true)"
[ -n "$IP" ] || IP="127.0.0.1"
PID="$(systemctl show -p MainPID --value tinker-agent 2>/dev/null || true)"

# The graphical installer reads the connection details from here.
if [ -n "${TINKER_RESULT_FILE:-}" ]; then
  json_esc() { printf '%s' "$1" | sed 's/\\/\\\\/g; s/"/\\"/g'; }
  ( umask 077
    printf '{"token":"%s","address":"%s","port":%s,"dataDir":"%s","configFile":"%s","pid":"%s"}\n' \
      "$(json_esc "$TOKEN")" "$(json_esc "$IP")" "$PORT" "$(json_esc "$DATA_DIR")" "$(json_esc "$ENV_FILE")" "$(json_esc "$PID")" > "$TINKER_RESULT_FILE" )
  chown "${PKEXEC_UID:-${SUDO_UID:-$RUN_USER}}" "$TINKER_RESULT_FILE" # whoever ran the installer
fi

cat <<EOF

  ┌────────────────────────────────────────────────────────────┐
     ✅ Tinker Agent is running!

     In Tinker Dash → Connection tab, enter:
        Address:  $IP
        Port:     $PORT
        Token:    $TOKEN

     See the token again any time:  sudo cat $ENV_FILE
     Watch the Agent's log:          journalctl -u tinker-agent -f
  └────────────────────────────────────────────────────────────┘

EOF