//! `stt`: on-device dictation with tinyasr (third_party/tinyasr, Apache-2.0). The phone's own Swift/Kotlin
//! half (ios/App/SttPlugin.swift, android/.../SttPlugin.kt) records the microphone as 16 kHz mono float samples
//! and sends them; the model runs here, on a worker thread, and the text goes into the message box. The audio
//! never leaves the phone: nothing here opens a socket.
//!
//! The model packs are not in the app: the native half downloads them from the base URL configured at build time
//! (`MA_STT_BASE`, see `stt-address.sh`) into the app's storage (left out of backups) when the person asks,
//! and this module checks each pack's size and sha256 before using it. Dictation works offline afterwards.
//! A build without that URL hides dictation and says it is not available.
//!
//! Wire (Rust calls the native half; `stt` events come back):
//!   call `start`  -> record (debug build: replay `-sttAudio <file>` instead of the microphone)
//!        `stop`   -> event `audio` {seconds} + bytes (f32 LE, 16 kHz mono), or `failed` {error}
//!        `cancel` -> drop what was recorded, no event
//!        `download` {dir, gen, name, url, bytes} -> one pack, resumed from `<dir>/<name>.part` when it is there;
//!                    events `download` {gen, file, done}, `download-done` {gen, file} or `download-failed` {gen, file, error}
//!        `download-cancel` -> stops it; the `.part` stays for the next try
//!   events: `started`, `denied`, `audio`, `failed`; `result` {ok, text, lang} or {ok: false, why, error} is posted by the worker.
use crate::Key;
use rustcanvas::plugin::Fake;
use rustcanvas::{Cx, Mailbox, Plugin, PluginCall, PluginEvent};
use serde_json::{json, Value};
use std::any::Any;
use std::path::{Path, PathBuf};

pub const NS: &str = "stt";

/// The base URL the model packs are fetched from, from `MA_STT_BASE` at build time (build-ios.sh,
/// build-android.sh, stt-address.sh). The base is a pinned upstream release of the public Apache-2.0 repository, so a
/// changed `main` can never slip in a different file (each is checked again against its size and sha256). None: this
/// build has no dictation.
const BUILT_STT_BASE: Option<&str> = option_env!("MA_STT_BASE");
/// The upstream release the sizes and hashes pin: the commit of the public Apache-2.0 repository the packs come from.
pub const REVISION: &str = "0b8ad96c026b90e3d47e20fa2b3d7b0c87a68239";

const LID_GZ: &str = "tinylid.bin.gz";
const LID_RAW: &str = "tinylid.bin";
const VAD_GZ: &str = "silero_vad.onnx.gz";
const VAD_RAW: &str = "silero_vad.onnx";
const VI_GZ: &str = "vi.tzf.gz";
const VI_RAW: &str = "vi.tzf";
const EN_GZ: &str = "en-es-it-pt.tzf.gz";
const EN_RAW: &str = "en-es-it-pt.tzf";

/// One model pack: what it is, how big the download is and the sha256 it must have.
pub struct Model {
    pub gz: &'static str,
    pub raw: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
}

/// The packs the app downloads, smallest first. The sizes and hashes are those of [`REVISION`].
pub const MODELS: [Model; 4] = [
    Model { gz: LID_GZ, raw: LID_RAW, bytes: 3_877_996, sha256: "40237963d6012b31ac8a62a3efe887f0a1a1a07ed6dd99bf0b3e48b739029876" },
    Model { gz: VAD_GZ, raw: VAD_RAW, bytes: 1_936_861, sha256: "4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13" },
    Model { gz: VI_GZ, raw: VI_RAW, bytes: 36_794_068, sha256: "57435cb0ccc03aabd571b15fe550dcb5474f7abc75d4e7f541aaa7d5cf6d25fe" },
    Model { gz: EN_GZ, raw: EN_RAW, bytes: 32_201_841, sha256: "7f2dcfcf16abd076769291aff538afa48ae08697c1ec69b90c7b9896f28b2e20" },
];

/// The languages tinylid chooses between, and the pack each is recognized with.
const LANGS: [&str; 2] = ["vi", "en"];
/// The longest recording kept (s): the Swift half stops itself at this length too.
const MAX_SECONDS: usize = 120;

/// Generic developer vocabulary the Vietnamese pack is biased toward (tinyasr context phrases, default score 1.3).
/// The Vietnamese anchors ("xem branch", "kiểm tra GitHub"...) matter: English-only phrases left the vi pack unable to
/// recover these terms. Measured on Vietnamese/English dictation at ~20% -> ~3% WER. Nothing personal belongs here.
pub const CONTEXT_PHRASES: [&str; 40] = [
    "pull request",
    "review pull request",
    "merge",
    "merge vào",
    "commit",
    "commit nào",
    "có commit",
    "push",
    "branch",
    "branch nào",
    "xem branch",
    "build",
    "release",
    "TestFlight",
    "unit test",
    "CI",
    "log",
    "gửi log",
    "GitHub",
    "GitLab",
    "worker",
    "review",
    "hub",
    "terminal",
    "update",
    "Master Agent",
    "analytics",
    "speech to text",
    "text to speech",
    "development",
    "deploy",
    "server",
    "API",
    "token",
    "prompt",
    "window",
    "App Store",
    "Screw Out",
    "Merge Fight",
    "game",
];

/// Conservative post-corrections for English developer terms the Vietnamese pack still hears as Vietnamese syllables.
/// Each rule matches whole words separated only by whitespace (case-insensitive) and replaces them; a pattern is a
/// sequence of tokens, `|` separates alternatives of one token. Only unambiguous phonetic spellings are listed: ordinary
/// Vietnamese and English sentences must pass through unchanged (tests in tests/stt_text.rs).
const POSTCORRECT: &[(&str, &str)] = &[
    ("u|iu ni tet|tét", "unit test"),
    ("unitest", "unit test"),
    ("tếch|téch|tách|téc|tếc tu sờ pít|pit", "text to speech"),
    ("sờ|spích|spich pít|pit tu tếch|téch", "speech to text"),
    ("reviewpool", "review pull"),
    ("pul|pull|pòn ri|rì quét|quet", "pull request"),
    ("gift|git hub", "GitHub"),
    ("gít|ghít hắp|hấp|húp", "GitHub"),
    ("sembranc|sembrant|sembrance|sembranch", "xem branch"),
    ("sem branch", "xem branch"),
    ("sờ bờ|bơ rành", "branch"),
    ("có mid|mit|mịt", "commit"),
    ("cò|cờ mít", "commit"),
    ("merch|mợt|mớt vào", "merge vào"),
    ("master agen", "Master Agent"),
    ("sờ cua ao", "Screw Out"),
    ("mợt phai", "Merge Fight"),
    ("a na lít tịch", "analytics"),
];

/// Rewrites the known misheard English developer terms in `text`; see [`POSTCORRECT`].
pub fn postcorrect(text: &str) -> String {
    // word tokens with their byte spans in the original string
    let words: Vec<(&str, usize, usize)> = {
        let mut out = Vec::new();
        let mut start: Option<usize> = None;
        for (i, c) in text.char_indices() {
            if c.is_alphanumeric() {
                start.get_or_insert(i);
            } else if let Some(s) = start.take() {
                out.push((&text[s..i], s, i));
            }
        }
        if let Some(s) = start {
            out.push((&text[s..], s, text.len()));
        }
        out
    };
    let lower: Vec<String> = words.iter().map(|(w, _, _)| w.to_lowercase()).collect();
    let rules: Vec<(Vec<Vec<&str>>, &str)> = POSTCORRECT
        .iter()
        .map(|(pattern, to)| {
            let tokens = pattern.split_whitespace().map(|tok| tok.split('|').collect::<Vec<_>>()).collect();
            (tokens, *to)
        })
        .collect();

    let mut out = String::new();
    let mut cursor = 0;
    let mut i = 0;
    'scan: while i < words.len() {
        for (pat, to) in &rules {
            let n = pat.len();
            if n == 0 || i + n > words.len() {
                continue;
            }
            let matched = pat.iter().enumerate().all(|(k, variants)| {
                let sep_ok = k == 0 || {
                    let sep = &text[words[i + k - 1].2..words[i + k].1];
                    !sep.is_empty() && sep.chars().all(char::is_whitespace)
                };
                sep_ok && variants.contains(&lower[i + k].as_str())
            });
            if matched {
                let (start, end) = (words[i].1, words[i + n - 1].2);
                out.push_str(&text[cursor..start]);
                out.push_str(to);
                cursor = end;
                i += n;
                continue 'scan;
            }
        }
        i += 1;
    }
    out.push_str(&text[cursor..]);
    out
}

pub fn start(cx: &mut Cx) {
    cx.plugin(NS).call("start", json!({}));
}

pub fn stop(cx: &mut Cx) {
    cx.plugin(NS).call("stop", json!({}));
}

pub fn cancel(cx: &mut Cx) {
    cx.plugin(NS).call("cancel", json!({}));
}

// ---- the model packs on disk and their download ----------------------------------------------------------------

/// Where the packs (and their unpacked files) live: under the app's own storage, left out of backups.
pub fn models_dir(data_dir: &str) -> PathBuf {
    Path::new(data_dir).join("stt")
}

/// Total download size of all the packs, bytes.
pub fn total_bytes() -> u64 {
    MODELS.iter().map(|m| m.bytes).sum()
}

/// A size the way the screen shows it: "75 MB", "1.9 MB".
pub fn size_words(bytes: u64) -> String {
    let mb = bytes as f64 / 1e6;
    if mb >= 9.95 {
        format!("{mb:.0} MB")
    } else if mb >= 0.1 {
        format!("{mb:.1} MB")
    } else {
        format!("{:.0} KB", bytes as f64 / 1e3)
    }
}

/// Whether `url` can be a base URL: https, or a local test server in a debug build.
fn safe_base(url: &str) -> bool {
    if url.starts_with("https://") {
        return url.len() > "https://".len();
    }
    cfg!(debug_assertions) && url.strip_prefix("http://127.0.0.1:").is_some_and(|rest| !rest.is_empty())
}

fn built_base() -> Option<String> {
    let b = BUILT_STT_BASE?.trim().trim_end_matches('/');
    safe_base(b).then(|| b.to_string())
}

/// The base URL the packs are fetched from, or None in a build made without one. A debug build (QA on the simulator)
/// can point it elsewhere at run time with `MA_STT_BASE`, to try a failing or resuming server; release builds always
/// use the URL they were built with.
pub fn base() -> Option<String> {
    #[cfg(debug_assertions)]
    if let Some(b) = std::env::var_os("MA_STT_BASE") {
        let b = b.to_string_lossy().trim().trim_end_matches('/').to_string();
        if !b.is_empty() && safe_base(&b) {
            return Some(b);
        }
    }
    built_base()
}

/// Whether this build has dictation: the model packs have a base URL to be downloaded from.
pub fn available() -> bool {
    base().is_some()
}

/// The URL of one pack at the configured base, or None when this build has no base URL.
pub fn model_url(m: &Model) -> Option<String> {
    base().map(|b| format!("{b}/{}", m.gz))
}

/// The name of the downloaded (still compressed) pack.
pub fn model_path(dir: &Path, m: &Model) -> PathBuf {
    dir.join(m.gz)
}

/// The name of a pack still on its way.
pub fn part_path(dir: &Path, m: &Model) -> PathBuf {
    dir.join(format!("{}.part", m.gz))
}

/// Every pack is in `dir` with its exact size. (The hashes are checked when a download finishes.)
pub fn installed(dir: &Path) -> bool {
    MODELS.iter().all(|m| std::fs::metadata(model_path(dir, m)).is_ok_and(|meta| meta.is_file() && meta.len() == m.bytes))
}

/// The first pack that is not completely on disk, and how much of it is there already (a `.part` to resume).
pub fn next_missing(dir: &Path) -> Option<(usize, u64)> {
    for (i, m) in MODELS.iter().enumerate() {
        let whole = std::fs::metadata(model_path(dir, m)).is_ok_and(|meta| meta.is_file() && meta.len() == m.bytes);
        if whole {
            continue;
        }
        let part = std::fs::metadata(part_path(dir, m)).map_or(0, |meta| meta.len()).min(m.bytes);
        return Some((i, part));
    }
    None
}

/// The bytes of all packs before `index` (they are complete when it is downloaded).
pub fn bytes_before(index: usize) -> u64 {
    MODELS[..index].iter().map(|m| m.bytes).sum()
}

/// Checks a downloaded pack: the exact size, then the sha256 pinned in [`MODELS`].
pub fn check_file(path: &Path, m: &Model) -> Result<(), String> {
    use sha2::Digest as _;
    let meta = std::fs::metadata(path).map_err(|_| format!("{} is missing", m.gz))?;
    if meta.len() != m.bytes {
        return Err(format!("{} is {} bytes, expected {}", m.gz, meta.len(), m.bytes));
    }
    let mut file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", m.gz))?;
    let mut hasher = sha2::Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = std::io::Read::read(&mut file, &mut buf).map_err(|e| format!("{}: {e}", m.gz))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let got: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if got != m.sha256 {
        return Err(format!("{} is corrupt (sha256 {got})", m.gz));
    }
    Ok(())
}

/// Checks the `.part` of pack `index`, then puts it in place as the finished pack, dropping any file unpacked from the
/// pack it replaces.
pub fn install_part(dir: &Path, index: usize) -> Result<(), String> {
    let m = &MODELS[index];
    let part = part_path(dir, m);
    check_file(&part, m)?;
    std::fs::rename(&part, model_path(dir, m)).map_err(|e| format!("{}: {e}", m.gz))?;
    match std::fs::remove_file(dir.join(m.raw)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{}: {e}", m.raw)),
    }
}

/// Removes the downloaded packs, what was unpacked from them and any partial download.
pub fn delete_models(dir: &Path) -> Result<(), String> {
    match std::fs::remove_dir_all(dir) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("the models folder: {e}")),
    }
}

/// Asks the native half to download pack `index` into `dir`; events carry `gen` back so an old download's are ignored.
/// Without a base URL nothing is fetched.
pub fn fetch(cx: &mut Cx, dir: &str, gen: u64, index: usize) {
    let m = &MODELS[index];
    let Some(url) = model_url(m) else { return };
    cx.plugin(NS).call("download", json!({ "dir": dir, "gen": gen, "name": m.gz, "url": url, "bytes": m.bytes }));
}

/// Stops the download under way; what arrived is kept to resume.
pub fn fetch_cancel(cx: &mut Cx) {
    cx.plugin(NS).call("download-cancel", json!({}));
}

/// Where the app is in a dictation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Phase {
    #[default]
    Idle,
    /// `start` was called: the microphone (or its permission) is starting.
    Starting,
    /// `started` came back: the microphone is being recorded.
    Listening,
    /// `stop` was called or the audio arrived: the model is working on it.
    Transcribing,
}

/// Where the model packs are: one state shared by the microphone button, the download sheet and Settings.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum Models {
    /// Not downloaded; a `.part` may be waiting for a resume.
    #[default]
    Missing,
    /// Downloading pack `file` (index into [`MODELS`]); `got` bytes are on disk across all packs.
    Downloading { file: usize, got: u64 },
    /// The last try failed; `error` says what to tell the person.
    Failed { error: String },
    /// Every pack was checked and is ready; dictation works offline.
    Ready,
}

/// Dictation state the UI draws and the app keeps.
#[derive(Default)]
pub struct Ui {
    pub phase: Phase,
    /// the message box the dictation belongs to
    pub key: Option<Key>,
    /// the model packs (shared by Settings, the sheet and the microphone)
    pub models: Models,
    /// the message box that asked for a dictation while the models were not downloaded yet
    pub queued: Option<Key>,
    /// counts the downloads, so that an event of an old one is ignored
    pub gen: u64,
    /// what was last put into a message box: (text, language), for tests and diagnostics
    pub last: Option<(String, String)>,
}

impl Ui {
    /// Whether this build has dictation (a base URL for the model packs).
    pub fn available(&self) -> bool {
        available()
    }
    pub fn active(&self, key: &Key) -> bool {
        self.key.as_ref() == Some(key) && matches!(self.phase, Phase::Starting | Phase::Listening)
    }
    pub fn transcribing(&self, key: &Key) -> bool {
        self.key.as_ref() == Some(key) && self.phase == Phase::Transcribing
    }
    pub fn listening(&self, key: &Key) -> bool {
        self.key.as_ref() == Some(key) && self.phase == Phase::Listening
    }
}

pub enum Event {
    Started,
    Denied,
    Audio { pcm: Vec<f32> },
    Failed(String),
    Result { ok: bool, text: String, lang: String, why: String },
    Download { gen: u64, file: String, done: u64 },
    DownloadDone { gen: u64, file: String },
    DownloadFailed { gen: u64, file: String, error: String },
    /// The worker checked a finished pack's size and sha256 and put it in place (or refused it).
    Install { gen: u64, file: String, ok: bool, error: String },
}

pub fn parse(ev: &PluginEvent) -> Option<Event> {
    if ev.ns != NS {
        return None;
    }
    let v = ev.value();
    match ev.name.as_str() {
        "started" => Some(Event::Started),
        "denied" => Some(Event::Denied),
        "failed" => Some(Event::Failed(v["error"].as_str().unwrap_or("").to_string())),
        "audio" => Some(Event::Audio { pcm: pcm_from_bytes(&ev.bytes) }),
        "result" => Some(Event::Result {
            ok: v["ok"].as_bool().unwrap_or(false),
            text: v["text"].as_str().unwrap_or("").to_string(),
            lang: v["lang"].as_str().unwrap_or("").to_string(),
            why: v["why"].as_str().unwrap_or("").to_string(),
        }),
        "download" => Some(Event::Download {
            gen: v["gen"].as_u64().unwrap_or(0),
            file: v["file"].as_str().unwrap_or("").to_string(),
            done: v["done"].as_u64().unwrap_or(0),
        }),
        "download-done" => Some(Event::DownloadDone { gen: v["gen"].as_u64().unwrap_or(0), file: v["file"].as_str().unwrap_or("").to_string() }),
        "download-failed" => Some(Event::DownloadFailed {
            gen: v["gen"].as_u64().unwrap_or(0),
            file: v["file"].as_str().unwrap_or("").to_string(),
            error: v["error"].as_str().unwrap_or("").to_string(),
        }),
        "install" => Some(Event::Install {
            gen: v["gen"].as_u64().unwrap_or(0),
            file: v["file"].as_str().unwrap_or("").to_string(),
            ok: v["ok"].as_bool().unwrap_or(false),
            error: v["error"].as_str().unwrap_or("").to_string(),
        }),
        _ => None,
    }
}

/// The samples the native half sent: little-endian f32 at 16 kHz, mono.
fn pcm_from_bytes(bytes: &[u8]) -> Vec<f32> {
    bytes
        .chunks_exact(4)
        .map(|c| {
            let x = f32::from_le_bytes([c[0], c[1], c[2], c[3]]);
            if x.is_finite() {
                x.clamp(-1.0, 1.0)
            } else {
                0.0
            }
        })
        .collect()
}

/// Checks the samples that arrived; the reason a recording cannot be used, or its duration in seconds.
pub fn usable(pcm: &[f32]) -> Result<f32, &'static str> {
    let seconds = pcm.len() as f32 / tinyasr::SAMPLE_RATE as f32;
    if pcm.is_empty() || seconds < 0.2 {
        return Err("audio");
    }
    if seconds > MAX_SECONDS as f32 + 1.0 {
        return Err("audio");
    }
    Ok(seconds)
}

/// The headless (desktop tests) half: `start` answers `started` at once; `stop` and `cancel` do nothing more.
/// A test that wants the transcription result sends the `audio`/`result` events itself; downloads only record the calls.
#[derive(Default)]
pub struct Stt {
    pub starts: usize,
    pub stops: usize,
    pub cancels: usize,
    /// `download` calls: (dir, name, url, gen)
    pub downloads: Vec<(String, String, String, u64)>,
    pub download_cancels: usize,
}

impl Plugin for Stt {
    fn ns(&self) -> &'static str {
        NS
    }
    fn fake(&mut self, call: &PluginCall, fx: &mut Fake) {
        let v = call.value();
        match call.op.as_str() {
            "start" => {
                self.starts += 1;
                fx.emit("started", json!({}));
            }
            "stop" => self.stops += 1,
            "cancel" => self.cancels += 1,
            "download" => {
                let field = |k: &str| v[k].as_str().unwrap_or("").to_string();
                self.downloads.push((field("dir"), field("name"), field("url"), v["gen"].as_u64().unwrap_or(0)));
            }
            "download-cancel" => self.download_cancels += 1,
            _ => {}
        }
    }
    fn state(&self) -> Value {
        json!({
            "starts": self.starts, "stops": self.stops, "cancels": self.cancels,
            "downloads": self.downloads.len(), "download_cancels": self.download_cancels,
        })
    }
    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}

// ---- the recognizer -------------------------------------------------------------------------------

struct Spoken {
    text: String,
    lang: String,
}

struct Fail {
    code: &'static str,
    message: String,
}

impl Fail {
    fn models(message: impl Into<String>) -> Fail {
        Fail { code: "models", message: message.into() }
    }
    fn nospeech() -> Fail {
        Fail { code: "nospeech", message: "no speech found".into() }
    }
}

/// A worker's loaded state: tinyasr keeps the last language pack in memory between dictations.
struct Worker {
    dir: PathBuf,
    lid: Option<tinyasr::lid::Model>,
    model: Option<(String, tinyasr::Models)>,
    threads: usize,
}

impl Worker {
    fn new(dir: &Path, threads: usize) -> Worker {
        Worker { dir: dir.to_path_buf(), lid: None, model: None, threads }
    }

    fn transcribe(&mut self, dir: &Path, pcm: &[f32]) -> Result<Spoken, Fail> {
        if self.dir != dir {
            self.dir = dir.to_path_buf();
            self.lid = None;
            self.model = None;
        }
        if !installed(dir) {
            return Err(Fail::models("the dictation models are not downloaded"));
        }
        std::fs::create_dir_all(dir).map_err(|e| Fail::models(format!("models folder: {e}")))?;

        if self.lid.is_none() {
            let lid_path = unpack(dir, LID_GZ, LID_RAW)?;
            let vad_path = unpack(dir, VAD_GZ, VAD_RAW)?;
            let mut lid = tinyasr::lid::Model::from_file(&lid_path).map_err(|e| Fail::models(format!("tinylid: {e}")))?;
            let vad = std::fs::read(&vad_path).map_err(|e| Fail::models(format!("vad: {e}")))?;
            lid.set_vad(&vad).map_err(|_| Fail::models("vad: not a Silero VAD model"))?;
            lid.set_threads(self.threads);
            self.lid = Some(lid);
        }
        let lang = self
            .lid
            .as_ref()
            .and_then(|lid| lid.detect(pcm, &LANGS))
            .map(|(lang, _p)| lang)
            .ok_or_else(Fail::nospeech)?;

        // the pack named by tinylid; only one stays in memory (each is ~120 MiB)
        if self.model.as_ref().is_none_or(|(have, _)| *have != lang) {
            let (gz, raw) = match lang.as_str() {
                "vi" => (VI_GZ, VI_RAW),
                "en" => (EN_GZ, EN_RAW),
                other => return Err(Fail::models(format!("no pack for language {other}"))),
            };
            let asr = unpack(dir, gz, raw)?;
            let vad = dir.join(VAD_RAW);
            let mut models = tinyasr::Models::load_file(&asr, &vad).map_err(|e| Fail::models(format!("{raw}: {e}")))?;
            models.set_threads(self.threads);
            self.model = Some((lang.clone(), models));
        }
        let models = &self.model.as_ref().expect("just loaded").1;
        let mut tr = tinyasr::Transcription::new(models, &lang, tinyasr::DEFAULT_BEAM).map_err(|e| Fail::models(e.to_string()))?;
        // the Vietnamese pack reads English terms as Vietnamese syllables; bias it toward developer vocabulary
        if lang == "vi" {
            let phrases: Vec<&str> = CONTEXT_PHRASES.to_vec();
            tr.set_context_phrases(&phrases, tinyasr::DEFAULT_CONTEXT_SCORE);
        }
        tr.push(pcm);
        tr.finish();
        let mut text = String::new();
        for piece in tr {
            for word in piece {
                if !text.is_empty() && !word.join && !text.ends_with('\n') {
                    text.push(' ');
                }
                text.push_str(&word.text);
            }
        }
        let text = postcorrect(text.trim());
        if text.is_empty() {
            return Err(Fail::nospeech());
        }
        Ok(Spoken { text, lang })
    }
}

/// Makes the uncompressed file of a downloaded `.gz` pack (once per pack) and returns its path. An unpacked file older
/// than its `.gz` came from a pack that has since been replaced, so it is unpacked again.
fn unpack(dir: &Path, gz: &str, raw: &str) -> Result<PathBuf, Fail> {
    let out = dir.join(raw);
    let src = dir.join(gz);
    let fresh = match (out.metadata(), src.metadata()) {
        (Ok(o), Ok(s)) => o.len() > 0 && o.modified().ok().zip(s.modified().ok()).is_none_or(|(o, s)| o >= s),
        _ => false,
    };
    if fresh {
        return Ok(out);
    }
    let file = std::fs::File::open(&src).map_err(|_| Fail::models(format!("{gz} is missing")))?;
    let tmp = dir.join(format!(".{raw}.{}.tmp", std::process::id()));
    let done = (|| -> std::io::Result<()> {
        let mut decoder = flate2::read::GzDecoder::new(std::io::BufReader::new(file));
        let mut dst = std::fs::File::create(&tmp)?;
        std::io::copy(&mut decoder, &mut dst)?;
        dst.sync_all()?;
        Ok(())
    })();
    if let Err(e) = done {
        let _ = std::fs::remove_file(&tmp);
        return Err(Fail::models(format!("{gz}: {e}")));
    }
    std::fs::rename(&tmp, &out).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        Fail::models(format!("{raw}: {e}"))
    })?;
    Ok(out)
}

/// Recognizes a whole recording with the packs in `dir` (the folder `fetch-stt-models.sh` fills), keeping the
/// unpacked files there too. Used by the worker and by the tests.
pub fn run_dir(dir: &Path, pcm: &[f32]) -> Result<(String, String), String> {
    let threads = std::thread::available_parallelism().map(|n| n.get().clamp(1, 4)).unwrap_or(1);
    let mut w = Worker::new(dir, threads);
    w.transcribe(dir, pcm).map(|s| (s.lang, s.text)).map_err(|e| format!("{}: {}", e.code, e.message))
}

// ---- the worker thread ----------------------------------------------------------------------------

enum Job {
    Transcribe { pcm: Vec<f32>, dir: PathBuf, mailbox: Mailbox },
    /// Drop the loaded model: its files were deleted or replaced.
    Reset,
    /// Check a finished pack (size + sha256) and put it in place, off the thread that draws.
    Install { dir: PathBuf, index: usize, gen: u64, mailbox: Mailbox },
}

static TX: std::sync::OnceLock<std::sync::Mutex<std::sync::mpsc::Sender<Job>>> = std::sync::OnceLock::new();

fn channel() -> &'static std::sync::Mutex<std::sync::mpsc::Sender<Job>> {
    TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<Job>();
        // if the thread cannot start, the spawn error drops `rx`, and every send below fails at once
        let _ = std::thread::Builder::new().name("stt".into()).spawn(move || {
            let threads = tune_thread();
            let mut worker: Option<Worker> = None;
            while let Ok(job) = rx.recv() {
                let (pcm, dir, mailbox) = match job {
                    Job::Reset => {
                        worker = None;
                        continue;
                    }
                    Job::Install { dir, index, gen, mailbox } => {
                        let (ok, error) = match install_part(&dir, index) {
                            Ok(()) => (true, String::new()),
                            Err(e) => (false, e),
                        };
                        if ok {
                            // a new pack replaces what was loaded before
                            worker = None;
                        }
                        let file = MODELS.get(index).map(|m| m.gz).unwrap_or("");
                        mailbox.post(PluginEvent::new(NS, "install", &json!({ "gen": gen, "file": file, "ok": ok, "error": error })));
                        continue;
                    }
                    Job::Transcribe { pcm, dir, mailbox } => (pcm, dir, mailbox),
                };
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let w = worker.get_or_insert_with(|| Worker::new(&dir, threads));
                    w.transcribe(&dir, &pcm)
                }));
                let event = match result {
                    Ok(Ok(s)) => json!({ "ok": true, "text": s.text, "lang": s.lang }),
                    Ok(Err(e)) => {
                        if e.code == "models" {
                            worker = None;
                        }
                        json!({ "ok": false, "why": e.code, "error": e.message })
                    }
                    Err(_) => {
                        worker = None;
                        json!({ "ok": false, "why": "models", "error": "the recognizer stopped unexpectedly" })
                    }
                };
                mailbox.post(PluginEvent::new(NS, "result", &event));
            }
        });
        std::sync::Mutex::new(tx)
    })
}

/// Runs the model on `pcm` (with the packs under `data_dir/stt`) on the worker thread; the answer arrives at the
/// app as an `stt` `result` event.
pub fn spawn(mailbox: Mailbox, pcm: Vec<f32>, data_dir: String) {
    let dir = models_dir(&data_dir);
    let sent = channel()
        .lock()
        .ok()
        .and_then(|tx| tx.send(Job::Transcribe { pcm, dir, mailbox: mailbox.clone() }).ok())
        .is_some();
    if !sent {
        mailbox.post(PluginEvent::new(NS, "result", &json!({ "ok": false, "why": "models", "error": "the recognizer thread could not start" })));
    }
}

/// Checks a finished pack on the worker thread (size + sha256, then moved into place); the answer is `install`.
pub fn install(mailbox: Mailbox, data_dir: String, index: usize, gen: u64) {
    let dir = models_dir(&data_dir);
    let sent = channel()
        .lock()
        .ok()
        .and_then(|tx| tx.send(Job::Install { dir, index, gen, mailbox: mailbox.clone() }).ok())
        .is_some();
    if !sent {
        let file = MODELS.get(index).map(|m| m.gz).unwrap_or("");
        mailbox.post(PluginEvent::new(NS, "install", &json!({ "gen": gen, "file": file, "ok": false, "error": "the worker thread could not start" })));
    }
}

/// Lets go of the loaded model (its files were deleted or will be downloaded again).
pub fn reset() {
    if let Some(tx) = TX.get().and_then(|tx| tx.lock().ok()) {
        let _ = tx.send(Job::Reset);
    }
}

/// The worker thread's priority and the library's thread count. On Apple platforms the calls should run on a
/// high-QoS thread, and the library's extra threads should be the performance cores (tinyasr.h).
#[cfg(target_os = "ios")]
fn tune_thread() -> usize {
    use std::ffi::{c_char, c_int, c_void};
    extern "C" {
        fn pthread_set_qos_class_self_np(qos_class: u32, priority: i32) -> i32;
        fn sysctlbyname(name: *const c_char, oldp: *mut c_void, oldlenp: *mut usize, newp: *mut c_void, newlen: usize) -> c_int;
    }
    unsafe { pthread_set_qos_class_self_np(0x19 /* QOS_CLASS_USER_INITIATED */, 0) };
    let mut n: i32 = 0;
    let mut len = std::mem::size_of::<i32>();
    let r = unsafe { sysctlbyname(b"hw.perflevel0.physicalcpu\0".as_ptr() as *const c_char, &mut n as *mut i32 as *mut c_void, &mut len, std::ptr::null_mut(), 0) };
    if r == 0 && n > 0 {
        (n as usize).clamp(1, 4)
    } else {
        2
    }
}

#[cfg(not(target_os = "ios"))]
fn tune_thread() -> usize {
    std::thread::available_parallelism().map(|n| n.get().clamp(1, 4)).unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn gz(dir: &Path, name: &str, contents: &[u8]) {
        let file = std::fs::File::create(dir.join(name)).unwrap();
        let mut enc = flate2::write::GzEncoder::new(file, flate2::Compression::default());
        enc.write_all(contents).unwrap();
        enc.finish().unwrap();
    }

    #[test]
    fn unpack_replaces_an_unpacked_file_from_an_older_pack() {
        let dir = std::env::temp_dir().join(format!("ma-stt-unpack-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        gz(&dir, "m.gz", b"old model");
        assert_eq!(std::fs::read(unpack(&dir, "m.gz", "m.raw").map_err(|e| e.message).unwrap()).unwrap(), b"old model");
        // the same pack is not unpacked again
        std::fs::write(dir.join("m.raw"), b"untouched").unwrap();
        assert_eq!(std::fs::read(unpack(&dir, "m.gz", "m.raw").map_err(|e| e.message).unwrap()).unwrap(), b"untouched");
        // a new pack arrives: the old unpacked copy must not be kept
        std::thread::sleep(std::time::Duration::from_millis(1100));
        gz(&dir, "m.gz", b"new model");
        assert_eq!(std::fs::read(unpack(&dir, "m.gz", "m.raw").map_err(|e| e.message).unwrap()).unwrap(), b"new model");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
