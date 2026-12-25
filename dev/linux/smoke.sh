#!/bin/sh
# Installs the .deb on a clean desktop, opens the app and takes pictures of it.
# Runs inside the container, with target/linux mounted at /out.
set -e
[ -n "$DBUS_SESSION_BUS_ADDRESS" ] || exec dbus-run-session -- xvfb-run -a -s "-screen 0 1440x900x24" sh "$0" "$@"
apt-get install -y /out/*.deb >/dev/null 2>&1 || { apt-get update -qq; apt-get install -y /out/*.deb >/dev/null; }
desktop-file-validate /usr/share/applications/NovaInsight.desktop
printf 'smoke\n' | gnome-keyring-daemon --unlock --components=secrets >/dev/null
# The local test servers, if they run.
data=$HOME/.local/share/io.novapizza.novainsight
mkdir -p "$data"
cat > "$data/connections.json" <<'END'
[
  { "id": "a", "name": "shop", "address": "redis://127.0.0.1:16379/0", "env": "Local", "hasPassword": false },
  { "id": "b", "name": "orders", "address": "postgres://nova:nova-dev@127.0.0.1:15432/shop", "env": "Local", "hasPassword": false },
  { "id": "c", "name": "billing", "address": "sqlserver://sa:Nova-dev-2026@127.0.0.1:11433/Billing?trustServerCertificate=true", "env": "Local", "hasPassword": false }
]
END
app=${1:-novainsight}
"$app" >/out/app.log 2>&1 &
pid=$!
sleep 12
kill -0 $pid
import -window root /out/start.png
xdotool key ctrl+k
sleep 1
xdotool type orders
sleep 6
import -window root /out/search.png
kill -0 $pid
echo "keychain entries:"
secret-tool search --all service NovaInsight 2>&1 | grep -E "^attribute" || true
ls -A "$data"
kill $pid
