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
    let resources = PathBuf::from(models);
    let cache = std::env::temp_dir().join(format!("ma-stt-engine-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&cache);

    // Vietnamese, spoken by the Vietnamese voice (say -v Linh)
    let pcm = read_wav(&PathBuf::from(&audio).join("vi.wav"));
    let (lang, text) = stt::run_dir(&resources, &cache, &pcm).expect("Vietnamese recognized");
    assert_eq!(lang, "vi");
    assert!(text.contains("Hà Nội"), "Vietnamese text: {text}");

    // English (say -v Samantha): tinylid picks en and the English pack reads it
    let pcm = read_wav(&PathBuf::from(&audio).join("en.wav"));
    let (lang, text) = stt::run_dir(&resources, &cache, &pcm).expect("English recognized");
    assert_eq!(lang, "en");
    let lower = text.to_lowercase();
    assert!(lower.contains("master agent") && lower.contains("build status"), "English text: {text}");

    // Vietnamese and English in one recording (the Vietnamese pack reads both)
    let pcm = read_wav(&PathBuf::from(&audio).join("mixed.wav"));
    let (lang, text) = stt::run_dir(&resources, &cache, &pcm).expect("mixed speech recognized");
    assert_eq!(lang, "vi");
    let lower = text.to_lowercase();
    assert!(lower.contains("please run") && lower.contains("hà nội"), "mixed text: {text}");

    // silence: nothing said
    let silence = vec![0.0f32; 16000 * 2];
    let err = stt::run_dir(&resources, &cache, &silence).expect_err("silence is not speech");
    assert!(err.starts_with("nospeech:"), "{err}");

    let _ = std::fs::remove_dir_all(&cache);
}
