#!/usr/bin/env bash
# Idempotent install/update for the Camel Up service on this box.
# Requires passwordless sudo. Backs up the nginx vhost before touching it.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VHOST=/etc/nginx/sites-enabled/apps.dymitruk.com.conf
STAMP="$(date +%Y%m%d-%H%M%S)"

echo "== build =="
cd "$ROOT"
./scripts/build-wasm.sh >/dev/null
cargo build --release -p camelup-server

echo "== install files =="
sudo install -d -o ubuntu -g ubuntu /var/lib/camelup/rooms
sudo install -d -o ubuntu -g ubuntu /opt/camelup
sudo rsync -a --delete dist/ /opt/camelup/dist/
sudo install -m755 target/release/camelup-server /opt/camelup/camelup-server

echo "== systemd =="
sudo install -m644 deploy/camelup.service /etc/systemd/system/camelup.service
sudo systemctl daemon-reload
sudo systemctl enable camelup >/dev/null 2>&1 || true
sudo systemctl restart camelup

echo "== nginx =="
if ! sudo grep -q 'location /camelup/' "$VHOST"; then
  mkdir -p "$HOME/backups/nginx"
  sudo cp -p "$VHOST" "$HOME/backups/nginx/apps.dymitruk.com.conf.bak.$STAMP"
  sudo chown ubuntu:ubuntu "$HOME/backups/nginx/apps.dymitruk.com.conf.bak.$STAMP"
  # insert the snippet just before the certbot-managed listen line
  sudo awk '
    /^[[:space:]]*listen 443/ && !done {
      while ((getline line < "/home/ubuntu/repos/camelup/deploy/nginx-camelup.conf") > 0) print line
      close("/home/ubuntu/repos/camelup/deploy/nginx-camelup.conf")
      done = 1
    }
    { print }
  ' "$VHOST" | sudo tee "$VHOST.new" >/dev/null
  sudo mv "$VHOST.new" "$VHOST"
  echo "   inserted /camelup/ location (backup: ~/backups/nginx/apps.dymitruk.com.conf.bak.$STAMP)"
else
  echo "   /camelup/ location already present"
fi
sudo nginx -t
sudo systemctl reload nginx

echo "== verify =="
systemctl is-active camelup
for url in https://apps.dymitruk.com/camelup/ https://apps.dymitruk.com/camelup/api/state; do
  printf '   %-52s %s\n' "$url" "$(curl -s -o /dev/null -w '%{http_code}' "$url")"
done
