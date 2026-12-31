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

Run `../../fetch-stt-models.sh` to download them here (checked by sha256). The app build bundles them; delete
them from this folder and the dev build still works, without dictation.
