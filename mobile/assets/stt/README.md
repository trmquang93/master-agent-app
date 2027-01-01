# Dictation models (not in git)

On-device speech recognition uses [tinyasr](https://github.com/dkaraush/tinyasr) (Apache-2.0, see
`third_party/tinyasr` and `THIRD_PARTY_NOTICES`), with these language packs from
[huggingface.co/TelegramMessenger/TinyASR](https://huggingface.co/TelegramMessenger/TinyASR):

| file | use |
| --- | --- |
| `vi.tzf.gz` | Vietnamese (and English words and sentences) |
| `en-es-it-pt.tzf.gz` | English |
| `tinylid.bin.gz` | spoken language identification (vi or en) |
| `silero_vad.onnx.gz` | voice activity detection |

The app does not bundle them: it downloads the same files from the base URL configured at build time
(`MA_STT_BASE`, else `~/.config/master-agent/hub/stt.url`; see `../README.md`), a pinned upstream release
(`REVISION` in `src/stt.rs`), when the person asks, in Settings or on the first dictation, and checks each one's
size and sha256. This folder is only for development and the tests: run `../../fetch-stt-models.sh` (it reads the
same base URL) to download them here (checked by sha256), and point the recognizer tests at the folder (`MA_STT_DIR`).
