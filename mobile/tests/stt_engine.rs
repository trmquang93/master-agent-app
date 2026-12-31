//! The real recognizer (tinyasr) on generated speech: Vietnamese, English and the two mixed.
//! The model weights are not in git; the test runs when it is given them:
//!   MA_STT_DIR=<folder with the .gz models, as ./fetch-stt-models.sh leaves them in assets/stt>
//!   MA_STT_AUDIO=<folder with vi.wav, en.wav and mixed.wav, 16 kHz mono PCM16>
//! Without them it says so and passes.
use ma_mobile::stt;
use std::path::PathBuf;

fn read_wav(path: &std::path::Path) -> Vec<f32> {
    let b = std::fs::read(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    assert!(&b[0..4] == b"RIFF" && &b[8..12] == b"WAVE", "{}: not a wav", path.display());
    let mut i = 12;
    let (mut rate, mut ch, mut bits, mut fmt) = (0u32, 0u16, 0u16, 0u16);
    let mut data = &b[b.len()..];
    while i + 8 <= b.len() {
        let id = &b[i..i + 4];
        let len = u32::from_le_bytes(b[i + 4..i + 8].try_into().unwrap()) as usize;
        let body = &b[i + 8..(i + 8 + len).min(b.len())];
        if id == b"fmt " {
            fmt = u16::from_le_bytes(body[0..2].try_into().unwrap());
            ch = u16::from_le_bytes(body[2..4].try_into().unwrap());
            rate = u32::from_le_bytes(body[4..8].try_into().unwrap());
            bits = u16::from_le_bytes(body[14..16].try_into().unwrap());
        } else if id == b"data" {
            data = body;
            break;
        }
        i += 8 + len + (len & 1);
    }
    assert_eq!((fmt, ch, bits), (1, 1, 16), "{}: expected 16 kHz mono PCM16", path.display());
    assert_eq!(rate, 16000, "{}: expected 16 kHz", path.display());
    data.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0).collect()
}

#[test]
fn vietnamese_english_and_mixed_speech_become_text_without_a_network() {
    let (Ok(models), Ok(audio)) = (std::env::var("MA_STT_DIR"), std::env::var("MA_STT_AUDIO")) else {
        eprintln!("skipped: set MA_STT_DIR and MA_STT_AUDIO to run the real recognizer");
        return;
    };
    // the packs are unpacked next to the copies, so the given folder (assets/stt) is left as it is
    let dir = std::env::temp_dir().join(format!("ma-stt-engine-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for m in stt::MODELS {
        let src = PathBuf::from(&models).join(m.gz);
        std::os::unix::fs::symlink(&src, dir.join(m.gz)).unwrap_or_else(|e| panic!("{}: {e}", src.display()));
    }

    // Vietnamese, spoken by the Vietnamese voice (say -v Linh)
    let pcm = read_wav(&PathBuf::from(&audio).join("vi.wav"));
    let (lang, text) = stt::run_dir(&dir, &pcm).expect("Vietnamese recognized");
    assert_eq!(lang, "vi");
    assert!(text.contains("Hà Nội"), "Vietnamese text: {text}");

    // English (say -v Samantha): tinylid picks en and the English pack reads it
    let pcm = read_wav(&PathBuf::from(&audio).join("en.wav"));
    let (lang, text) = stt::run_dir(&dir, &pcm).expect("English recognized");
    assert_eq!(lang, "en");
    let lower = text.to_lowercase();
    assert!(lower.contains("master agent") && lower.contains("build status"), "English text: {text}");

    // Vietnamese and English in one recording (the Vietnamese pack reads both)
    let pcm = read_wav(&PathBuf::from(&audio).join("mixed.wav"));
    let (lang, text) = stt::run_dir(&dir, &pcm).expect("mixed speech recognized");
    assert_eq!(lang, "vi");
    let lower = text.to_lowercase();
    assert!(lower.contains("please run") && lower.contains("hà nội"), "mixed text: {text}");

    // silence: nothing said
    let silence = vec![0.0f32; 16000 * 2];
    let err = stt::run_dir(&dir, &silence).expect_err("silence is not speech");
    assert!(err.starts_with("nospeech:"), "{err}");

    let _ = std::fs::remove_dir_all(&dir);
}

fn norm(s: &str) -> Vec<String> {
    let lower = s.to_lowercase();
    let mut cleaned = String::with_capacity(lower.len());
    for c in lower.chars() {
        if c.is_alphanumeric() || c.is_whitespace() {
            cleaned.push(c);
        } else {
            cleaned.push(' ');
        }
    }
    // old and new Vietnamese tone-mark placement are the same word
    const TONE_OLD: [(&str, &str); 15] = [
        ("òa", "oà"), ("óa", "oá"), ("ỏa", "oả"), ("õa", "oã"), ("ọa", "oạ"),
        ("òe", "oè"), ("óe", "oé"), ("ỏe", "oẻ"), ("õe", "oẽ"), ("ọe", "oẹ"),
        ("ùy", "uỳ"), ("úy", "uý"), ("ủy", "uỷ"), ("ũy", "uỹ"), ("ụy", "uỵ"),
    ];
    let cleaned = TONE_OLD.iter().fold(cleaned, |s, (a, b)| s.replace(a, b));
    let cleaned = cleaned.replace("test flight", "testflight");
    cleaned.split_whitespace().map(String::from).collect()
}

fn wer(ref_tokens: &[String], hyp_tokens: &[String]) -> f32 {
    let (n, m) = (ref_tokens.len(), hyp_tokens.len());
    let mut d = vec![vec![0usize; m + 1]; n + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for j in 0..=m {
        d[0][j] = j;
    }
    for i in 1..=n {
        for j in 1..=m {
            let c = usize::from(ref_tokens[i - 1] != hyp_tokens[j - 1]);
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + c);
        }
    }
    100.0 * d[n][m] as f32 / n as f32
}

/// A private recording (not in git) and its reference text, given by path: checks the app's pipeline accuracy.
///   MA_STT_DIR=<models .gz folder> MA_STT_AUDIO_FILE=<16 kHz mono wav> MA_STT_REF=<reference .txt>
#[test]
fn the_app_pipeline_recovers_a_private_recording() {
    let (Ok(models), Ok(audio), Ok(reference)) = (std::env::var("MA_STT_DIR"), std::env::var("MA_STT_AUDIO_FILE"), std::env::var("MA_STT_REF")) else {
        eprintln!("skipped: set MA_STT_DIR, MA_STT_AUDIO_FILE and MA_STT_REF to measure a recording");
        return;
    };
    let dir = std::env::temp_dir().join(format!("ma-stt-private-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for m in stt::MODELS {
        let src = PathBuf::from(&models).join(m.gz);
        std::os::unix::fs::symlink(&src, dir.join(m.gz)).unwrap_or_else(|e| panic!("{}: {e}", src.display()));
    }
    let pcm = read_wav(std::path::Path::new(&audio));
    let (lang, text) = stt::run_dir(&dir, &pcm).expect("recognized");
    let reference = std::fs::read_to_string(&reference).expect("reference text");
    let score = wer(&norm(&reference), &norm(&text));
    eprintln!("private recording: lang={lang} WER={score:.1}%\n{text}");
    assert_eq!(lang, "vi");
    assert!(score <= 5.0, "WER {score:.1}% (expected ~3%)");
    let hyp = norm(&text);
    let terms = [
        "speech to text", "worker", "review", "pull request", "merge", "development", "unit test", "ci", "log", "build",
        "testflight", "release", "github", "branch", "commit", "push", "master agent", "hub", "terminal", "update",
        "analytics", "screw out", "merge fight", "all the tests",
    ];
    let ok = terms
        .iter()
        .filter(|t| {
            let t: Vec<&str> = t.split(' ').collect();
            hyp.windows(t.len()).any(|w| w.iter().map(String::as_str).eq(t.iter().copied()))
        })
        .count();
    assert!(ok >= 23, "developer terms recovered: {ok}/{}", terms.len());
    let _ = std::fs::remove_dir_all(&dir);
}
