//! Dictation text after the recognizer: the context phrase list and the small, conservative post-correction.
use ma_mobile::stt::{postcorrect, CONTEXT_PHRASES};

#[test]
fn context_phrases_are_generic_developer_vocabulary() {
    assert_eq!(CONTEXT_PHRASES.len(), 40, "the measured generic list has 40 phrases");
    for p in CONTEXT_PHRASES {
        assert!(!p.trim().is_empty() && !p.contains('\n') && p.trim() == p, "clean phrase: {p:?}");
    }
    for want in ["pull request", "merge", "commit", "branch", "GitHub", "xem branch", "unit test", "TestFlight", "Master Agent", "speech to text"] {
        assert!(CONTEXT_PHRASES.contains(&want), "missing {want:?}");
    }
    let unique: std::collections::HashSet<_> = CONTEXT_PHRASES.iter().collect();
    assert_eq!(unique.len(), CONTEXT_PHRASES.len(), "no duplicate phrases");
}

#[test]
fn misheard_developer_terms_are_rewritten() {
    let cases = [
        ("Chạy lại Unitest.", "Chạy lại unit test."),
        ("chạy u ni tét đi", "chạy unit test đi"),
        ("bật tách tu sờ pít", "bật text to speech"),
        ("dùng sờ pít tu tếch", "dùng speech to text"),
        ("xem reviewpool", "xem review pull"),
        ("pòn rì quét nào", "pull request nào"),
        ("pull ri quét nào", "pull request nào"),
        ("kiểm tra gift hub.", "kiểm tra GitHub."),
        ("kiểm tra git hub nhé", "kiểm tra GitHub nhé"),
        ("ghít hấp", "GitHub"),
        ("sembrance nào đã xoá", "xem branch nào đã xoá"),
        ("sembranch nào", "xem branch nào"),
        ("sem branch nào", "xem branch nào"),
        ("sờ bờ rành nào", "branch nào"),
        ("có mid nào chưa push", "commit nào chưa push"),
        ("cò mít nào", "commit nào"),
        ("merch vào development", "merge vào development"),
        ("Master agen khởi động lại", "Master Agent khởi động lại"),
        ("chơi sờ cua ao", "chơi Screw Out"),
        ("chơi mợt phai", "chơi Merge Fight"),
        ("báo cáo a na lít tịch", "báo cáo analytics"),
        // case-insensitive, and the rest of the sentence is untouched
        ("GIFT HUB và Git Hub", "GitHub và GitHub"),
    ];
    for (input, want) in cases {
        assert_eq!(postcorrect(input), want, "input: {input}");
    }
}

#[test]
fn ordinary_vietnamese_and_english_pass_unchanged() {
    let sentences = [
        "Hôm nay trời đẹp quá, mình đi ăn phở nhé.",
        "Mau vào nhà đi trời mưa.",
        "Mình có mít chín ở nhà.",
        "Xin chào hôm nay thời tiết ở Hà Nội thế nào?",
        "Chạy lại unit test, nếu CI báo lỗi thì gửi log cho mình xem.",
        "Review Pull Request rồi merge vào development giúp mình.",
        "Please send a review request to the team.",
        "We should review the pool of candidates.",
        "The test flight succeeded.",
        "The semblance of order returned.",
        "A gift, hub and spoke.",
        "I sold a git hubcap.",
        "Hello, can you check the build status of the Master Agent project?",
        "Please run all the tests again and tell me if anything fails.",
        "It was a nice day, so we went for a walk in the park.",
        "Tôi đã gửi báo cáo cho sếp hôm qua.",
    ];
    for s in sentences {
        assert_eq!(postcorrect(s), s, "rewritten: {s}");
    }
}
