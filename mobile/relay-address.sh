# Sourced by build-ios.sh and build-android.sh: the one relay the app is built with (src/lib.rs, BUILT_RELAY).
# MA_RELAY_URL, else the line the Mac release is built from (scripts/sign-release.sh). Empty or neither: the app uses no relay.
if [ -z "${MA_RELAY_URL+set}" ]; then
  MA_RELAY_URL="$(cat "$HOME/.config/master-agent/hub/relay.url" 2>/dev/null | tr -d '[:space:]' || true)"
fi
case "$MA_RELAY_URL" in
  "") echo "relay: none. The app uses no relay: no notifications, no remote access" ;;
  https://?*|http://127.0.0.1:?*) echo "relay: built in" ;;
  *) echo "error: MA_RELAY_URL must start with https://" >&2; exit 1 ;;
esac
export MA_RELAY_URL
