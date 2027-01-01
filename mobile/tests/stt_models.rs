//! The dictation model packs: the pinned upstream release, their real sizes, the on-disk checks and the cleanup.
use ma_mobile::stt;
use std::path::PathBuf;

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ma-stt-models-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn the_packs_have_real_sizes_and_hashes_and_use_the_build_time_base_url() {
    assert_eq!(stt::total_bytes(), 74_810_766);
    assert_eq!(stt::size_words(stt::total_bytes()), "75 MB");
    let mut seen = std::collections::HashSet::new();
    for m in stt::MODELS {
        assert!(seen.insert(m.gz), "one entry per pack: {}", m.gz);
        assert_eq!(m.sha256.len(), 64, "{}: sha256 is 64 hex digits", m.gz);
        assert!(m.sha256.bytes().all(|b| b.is_ascii_hexdigit()), "{}: hex", m.gz);
        assert!(m.bytes > 1_000_000, "{}: a real pack", m.gz);
    }
    for want in ["vi.tzf.gz", "en-es-it-pt.tzf.gz", "tinylid.bin.gz", "silero_vad.onnx.gz"] {
        assert!(seen.contains(want), "missing {want}");
    }
    // The URL comes from MA_STT_BASE at build time, never from a default in the source: a build with it fetches each
    // pack from that base, a build without it has no dictation and no URL at all.
    match stt::base() {
        Some(base) => {
            assert!(stt::available());
            assert!(base.starts_with("https://"), "the base is an https URL: {base}");
            assert!(!base.ends_with('/'));
            for m in stt::MODELS {
                assert_eq!(stt::model_url(&m), Some(format!("{base}/{}", m.gz)));
            }
        }
        None => {
            assert!(!stt::available());
            for m in stt::MODELS {
                assert_eq!(stt::model_url(&m), None);
            }
        }
    }
}

#[test]
fn installed_needs_every_pack_at_its_exact_size_and_next_missing_reports_the_part() {
    let dir = tmp("state");
    assert!(!stt::installed(&dir));
    assert_eq!(stt::next_missing(&dir), Some((0, 0)));

    // a partial first pack
    std::fs::write(stt::part_path(&dir, &stt::MODELS[0]), vec![0u8; 1234]).unwrap();
    assert_eq!(stt::next_missing(&dir), Some((0, 1234)));

    // a finished pack of the wrong size does not count as installed
    std::fs::File::create(stt::model_path(&dir, &stt::MODELS[0])).unwrap().set_len(stt::MODELS[0].bytes - 1).unwrap();
    assert_eq!(stt::next_missing(&dir), Some((0, 1234)));

    // every pack at its exact size
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    for m in stt::MODELS {
        std::fs::File::create(stt::model_path(&dir, &m)).unwrap().set_len(m.bytes).unwrap();
    }
    assert!(stt::installed(&dir));
    assert_eq!(stt::next_missing(&dir), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn check_file_refuses_a_wrong_size_and_a_wrong_hash() {
    let dir = tmp("check");
    let m = &stt::MODELS[0];
    let path = dir.join(m.gz);
    assert!(stt::check_file(&path, m).unwrap_err().contains("missing"));

    std::fs::write(&path, b"too short").unwrap();
    let err = stt::check_file(&path, m).unwrap_err();
    assert!(err.contains("bytes, expected"), "{err}");

    // the right size, the wrong contents
    std::fs::File::create(&path).unwrap().set_len(m.bytes).unwrap();
    let err = stt::check_file(&path, m).unwrap_err();
    assert!(err.contains("corrupt (sha256"), "{err}");

    // install_part never moves a bad file into place
    std::fs::rename(&path, stt::part_path(&dir, m)).unwrap();
    assert!(stt::install_part(&dir, 0).is_err());
    assert!(!stt::model_path(&dir, m).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn delete_removes_the_packs_and_their_unpacked_copies() {
    let dir = tmp("delete");
    std::fs::write(dir.join("vi.tzf.gz"), b"x").unwrap();
    std::fs::write(dir.join("vi.tzf"), b"y").unwrap();
    std::fs::write(dir.join(".vi.tzf.1.tmp"), b"z").unwrap();
    stt::delete_models(&dir).unwrap();
    assert!(!dir.exists());
    stt::delete_models(&dir).unwrap(); // deleting again is fine
}

/// The real packs on this machine (assets/stt after `./fetch-stt-models.sh`, or MA_STT_DIR) match the pinned sizes and
/// sha256. Skipped when they are not there.
#[test]
fn the_real_packs_match_the_pinned_hashes() {
    let dir = match std::env::var("MA_STT_DIR") {
        Ok(d) => PathBuf::from(d),
        Err(_) => PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/stt"),
    };
    if !stt::installed(&dir) {
        eprintln!("skipped: no model packs in {} (run ./fetch-stt-models.sh)", dir.display());
        return;
    }
    for m in stt::MODELS {
        stt::check_file(&stt::model_path(&dir, &m), &m).unwrap_or_else(|e| panic!("{}", e));
    }
}
