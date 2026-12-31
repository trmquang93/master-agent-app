//! `stt`: on-device dictation with tinyasr (third_party/tinyasr, Apache-2.0). The phone's own Swift/Kotlin
//! half (ios/App/SttPlugin.swift, android/.../SttPlugin.kt) records the microphone as 16 kHz mono float samples
//! and sends them; the model runs here, on a worker thread, and the text goes into the message box. The audio
//! never leaves the phone: nothing here opens a socket.
//!
//! Wire (Rust calls the native half; `stt` events come back):
//!   call `start`  -> record (debug build: replay `-sttAudio <file>` instead of the microphone)
//!        `stop`   -> event `audio` {seconds} + bytes (f32 LE, 16 kHz mono), or `failed` {error}
//!        `cancel` -> drop what was recorded, no event
//!   events: `ready` {resources} (app bundle's resource folder, once at startup), `started`, `denied`,
//!           `audio`, `failed`; `result` {ok, text, lang} or {ok: false, why, error} is posted by the worker.
use crate::Key;
use rustcanvas::plugin::Fake;
use rustcanvas::{Cx, Mailbox, Plugin, PluginCall, PluginEvent};
use serde_json::{json, Value};
use std::any::Any;
use std::path::{Path, PathBuf};

pub const NS: &str = "stt";

/// The language packs bundled in the app (assets/stt, fetched by fetch-stt-models.sh; the weights are not in git).
const LID_GZ: &str = "tinylid.bin.gz";
const LID_RAW: &str = "tinylid.bin";
const VAD_GZ: &str = "silero_vad.onnx.gz";
const VAD_RAW: &str = "silero_vad.onnx";
const VI_GZ: &str = "vi.tzf.gz";
const VI_RAW: &str = "vi.tzf";
const EN_GZ: &str = "en-es-it-pt.tzf.gz";
const EN_RAW: &str = "en-es-it-pt.tzf";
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

/// Dictation state the UI draws and the app keeps.
#[derive(Default)]
pub struct Ui {
    pub phase: Phase,
    /// the message box the dictation belongs to
    pub key: Option<Key>,
    /// the app bundle's resource folder, from the native half's `ready` event
    pub resources: Option<String>,
    /// what was last put into a message box: (text, language), for tests and diagnostics
    pub last: Option<(String, String)>,
}

impl Ui {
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
    Ready { resources: String },
    Started,
    Denied,
    Audio { pcm: Vec<f32> },
    Failed(String),
    Result { ok: bool, text: String, lang: String, why: String },
}

pub fn parse(ev: &PluginEvent) -> Option<Event> {
    if ev.ns != NS {
        return None;
    }
    let v = ev.value();
    match ev.name.as_str() {
        "ready" => Some(Event::Ready { resources: v["resources"].as_str().unwrap_or("").to_string() }),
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
/// A test that wants the transcription result sends the `audio`/`result` events itself.
#[derive(Default)]
pub struct Stt {
    pub starts: usize,
    pub stops: usize,
    pub cancels: usize,
}

impl Plugin for Stt {
    fn ns(&self) -> &'static str {
        NS
    }
    fn fake(&mut self, call: &PluginCall, fx: &mut Fake) {
        match call.op.as_str() {
            "start" => {
                self.starts += 1;
                fx.emit("started", json!({}));
            }
            "stop" => self.stops += 1,
            "cancel" => self.cancels += 1,
            _ => {}
        }
    }
    fn state(&self) -> Value {
        json!({ "starts": self.starts, "stops": self.stops, "cancels": self.cancels })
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
    resources: String,
    cache: PathBuf,
    lid: Option<tinyasr::lid::Model>,
    model: Option<(String, tinyasr::Models)>,
    threads: usize,
}

impl Worker {
    fn new(resources: &str, cache: PathBuf, threads: usize) -> Worker {
        Worker { resources: resources.to_string(), cache, lid: None, model: None, threads }
    }

    fn reset(&mut self, resources: &str) {
        self.resources = resources.to_string();
        self.lid = None;
        self.model = None;
    }

    fn transcribe(&mut self, resources: &str, pcm: &[f32]) -> Result<Spoken, Fail> {
        if self.resources != resources {
            self.reset(resources);
        }
        let src = PathBuf::from(resources);
        if !src.is_dir() {
            return Err(Fail::models("the models' folder is missing from the app bundle"));
        }
        std::fs::create_dir_all(&self.cache).map_err(|e| Fail::models(format!("cache folder: {e}")))?;

        if self.lid.is_none() {
            let lid_path = unpack(&src, &self.cache, LID_GZ, LID_RAW)?;
            let vad_path = unpack(&src, &self.cache, VAD_GZ, VAD_RAW)?;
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
            let asr = unpack(&src, &self.cache, gz, raw)?;
            let vad = self.cache.join(VAD_RAW);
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

/// Makes the uncompressed file of a bundled `.gz` model in the cache folder (once), and returns its path.
fn unpack(resources: &Path, cache: &Path, gz: &str, raw: &str) -> Result<PathBuf, Fail> {
    let out = cache.join(raw);
    if out.metadata().is_ok_and(|m| m.len() > 0) {
        return Ok(out);
    }
    let src = resources.join(gz);
    let file = std::fs::File::open(&src).map_err(|_| Fail::models(format!("{gz} is missing from the app bundle")))?;
    let tmp = cache.join(format!(".{raw}.{}.tmp", std::process::id()));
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

/// Recognizes a whole recording with the bundled models in `resources`, keeping the unpacked ones in `cache`.
/// Used by the worker and by the tests (which point it at the downloaded models).
pub fn run_dir(resources: &Path, cache: &Path, pcm: &[f32]) -> Result<(String, String), String> {
    let threads = std::thread::available_parallelism().map(|n| n.get().clamp(1, 4)).unwrap_or(1);
    let mut w = Worker::new(resources.to_str().unwrap_or(""), cache.to_path_buf(), threads);
    w.transcribe(resources.to_str().unwrap_or(""), pcm).map(|s| (s.lang, s.text)).map_err(|e| format!("{}: {}", e.code, e.message))
}

// ---- the worker thread ----------------------------------------------------------------------------

struct Request {
    pcm: Vec<f32>,
    resources: String,
    data_dir: String,
    mailbox: Mailbox,
}

static TX: std::sync::OnceLock<std::sync::Mutex<std::sync::mpsc::Sender<Request>>> = std::sync::OnceLock::new();

/// Runs the model on `pcm` on the worker thread; the answer arrives at the app as an `stt` `result` event.
pub fn spawn(mailbox: Mailbox, pcm: Vec<f32>, resources: String, data_dir: String) {
    let tx = TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<Request>();
        // if the thread cannot start, the spawn error drops `rx`, and every send below fails at once
        let _ = std::thread::Builder::new().name("stt".into()).spawn(move || {
            let threads = tune_thread();
            let mut worker: Option<Worker> = None;
            while let Ok(req) = rx.recv() {
                let cache = PathBuf::from(&req.data_dir).join("stt");
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let w = worker.get_or_insert_with(|| Worker::new(&req.resources, cache, threads));
                    w.transcribe(&req.resources, &req.pcm)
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
                req.mailbox.post(PluginEvent::new(NS, "result", &event));
            }
        });
        std::sync::Mutex::new(tx)
    });
    let sent = tx
        .lock()
        .ok()
        .and_then(|tx| tx.send(Request { pcm, resources, data_dir, mailbox: mailbox.clone() }).ok())
        .is_some();
    if !sent {
        mailbox.post(PluginEvent::new(NS, "result", &json!({ "ok": false, "why": "models", "error": "the recognizer thread could not start" })));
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
