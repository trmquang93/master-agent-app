# Sourced by build-ios.sh, build-android.sh and fetch-stt-models.sh: where the dictation model packs are downloaded from
# (src/stt.rs, BUILT_STT_BASE). MA_STT_BASE, else the line the Mac release is built from
# (~/.config/master-agent/hub/stt.url). Empty or neither: dictation is not available in the build.
if [ -z "${MA_STT_BASE+set}" ]; then
  MA_STT_BASE="$(cat "$HOME/.config/master-agent/hub/stt.url" 2>/dev/null | tr -d '[:space:]' || true)"
fi
MA_STT_BASE="${MA_STT_BASE%/}"
case "$MA_STT_BASE" in
  "") echo "stt: none. Dictation is not available in this build" ;;
  https://?*) echo "stt: built in" ;;
  *) echo "error: MA_STT_BASE must start with https://" >&2; exit 1 ;;
esac
export MA_STT_BASE
