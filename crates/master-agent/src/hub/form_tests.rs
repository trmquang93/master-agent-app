use super::*;
use crate::hub::frames::{field_again, fields_in_frames, Row};

fn row(i: i64, role: &str, label: &str, frames: &[&str]) -> Row {
    Row { i, role: role.into(), subrole: String::new(), label: label.into(), frames: frames.iter().map(|s| s.to_string()).collect() }
}

#[test]
fn a_frame_field_is_typed_into_only_while_its_origin_is_the_one_shown() {
    let chain = ["https://shop.test/", "https://pay.other.test/card"];
    let rows = vec![
        row(0, "AXTextField", "Name", &["https://shop.test/"]),
        row(1, "AXTextField", "Card holder", &chain),
        row(2, "AXCheckBox", "Save it", &chain),
        row(3, "AXTextField", "Code", &["https://shop.test/", "http://plain.other.test/"]),
        row(4, "AXCheckBox", "I'm not a robot", &["https://shop.test/", "https://www.google.com/recaptcha/api2/anchor"]),
    ];
    let (found, left) = fields_in_frames(&rows);
    assert_eq!(found.iter().map(|f| f.origin.as_str()).collect::<Vec<_>>(), ["https://pay.other.test"]);
    assert_eq!(left, 2, "a box and an unverifiable frame are the person's; a captcha is not offered at all");
    let f = &found[0];
    assert_eq!(field_again(&rows, &f.frames, &f.origin, &f.label, 0, false).map(|r| r.i), Some(1));
    let moved = vec![row(1, "AXTextField", "Card holder", &["https://shop.test/", "https://evil.test/card"])];
    assert!(field_again(&moved, &f.frames, &f.origin, &f.label, 0, false).is_none());
    assert!(field_again(&rows, &f.frames, "https://evil.test", &f.label, 0, false).is_none());
}

fn field(label: &str, kind: &str, secret: bool, options: &[&str]) -> Field {
    let at = At::Page { ks: vec![0], sigs: vec!["s".into()], to: Value::Null, name: label.to_lowercase() };
    Field { label: label.into(), kind: kind.into(), options: options.iter().map(|s| s.to_string()).collect(), value: String::new(), required: false, secret, suggested: None, at }
}

#[test]
fn what_the_asker_suggests_never_goes_to_a_secret_or_to_a_field_it_does_not_name() {
    let mut f = vec![
        field("Password", "password", true, &[]),
        field("Email address", "email", false, &[]),
        field("Email again", "email", false, &[]),
        field("Country", "select", false, &["Choose", "Vietnam"]),
    ];
    let said = |n: &str, v: &str| (n.to_string(), v.to_string());
    prefill(&mut f, &[said("password", "x"), said("email", "a@b.test"), said("country", "VIETNAM"), said("phone", "1")]);
    assert_eq!(f.iter().map(|f| f.suggested.as_deref()).collect::<Vec<_>>(), [None, None, None, Some("1")], "a name two fields share picks neither");
    prefill(&mut f, &[said("Email address", "a@b.test")]);
    assert_eq!(f[1].suggested.as_deref(), Some("a@b.test"));
}
