#!/usr/bin/env bash
# start-server.sh <out-dir>: build and start the self-signed WSS test server in the background,
# cross-check its pin with openssl, and export PH0_* for the app build.
set -euo pipefail
out="$1"
mkdir -p "$out"
cargo build -q -p ph0-test-server --bin ph0-test-server
nohup target/debug/ph0-test-server "$out" 127.0.0.1 8443 8444 > "$out/server.log" 2>&1 &
echo "$!" > "$out/server.pid"
for _ in $(seq 1 60); do [[ -s "$out/server.json" ]] && break; sleep 1; done
[[ -s "$out/server.json" ]] || { echo "server did not start"; cat "$out/server.log"; exit 1; }
pin=$(jq -r .pin "$out/server.json")
# Independent pin: SHA-256 of the DER SPKI as openssl extracts it.
ossl=$(openssl x509 -in "$out/server-cert.pem" -pubkey -noout | openssl pkey -pubin -outform der | openssl dgst -sha256 -r | cut -d' ' -f1)
echo "server pin  $pin"
echo "openssl pin $ossl"
[[ "$pin" == "$ossl" ]] || { echo "pin disagrees with openssl"; exit 1; }
{
  echo "PH0_PIN=$pin"
  echo "PH0_HOST=127.0.0.1"
  echo "PH0_GOOD_PORT=8443"
  echo "PH0_IMPOSTOR_PORT=8444"
} >> "$GITHUB_ENV"
