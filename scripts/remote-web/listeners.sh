#!/bin/sh
# Which TCP ports a headless master-agent listens on: no flag (none), --remote-web on the loopback, --remote-web alone (this Mac's LAN address, never *).
# usage: listeners.sh <bin> <out-file>
BIN=$1; OUT=$2; : > "$OUT"
run() { # label, args...
  label=$1; shift
  d=$(mktemp -d /tmp/rw-lsof-XXXXXX)
  MASTER_AGENT_DIR=$d "$BIN" serve --headless --sock "$d/s.sock" --state-file "$d/st.json" "$@" >"$d/out" 2>"$d/err" &
  pid=$!
  i=0; while [ ! -f "$d/st.json" ] && [ $i -lt 100 ]; do sleep 0.1; i=$((i+1)); done
  sleep 0.5
  { echo "== $label"; lsof -nP -a -iTCP -sTCP:LISTEN -p $pid | sed 1d; [ -s "$d/err" ] && sed 's/^/stderr: /' "$d/err"; grep -o 'REMOTE-WEB listening on [^ ]*' "$d/out"; echo "(end)"; } >> "$OUT"
  kill $pid 2>/dev/null; wait $pid 2>/dev/null; rm -rf "$d"
}
run "no flag: nothing listens"
run "--remote-web 127.0.0.1:0" --remote-web 127.0.0.1:0
run "--remote-web (the LAN address)" --remote-web
run "--remote-web 10.9.9.9 (not an address of this Mac)" --remote-web 10.9.9.9
cat "$OUT"
