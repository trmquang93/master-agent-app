//! Nothing replaces the binary unless every check passed, and a failure after the replace puts the old one back.
mod common;
use common::*;
use ma_update::install::{self, Hooks};
use ma_update::version::Version;
use ma_update::{verify, Phase};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

fn failed(e: &Env, what: &str) {
    let s = e.updater().check(true, true);
    assert_eq!(s.phase, Phase::Failed, "{what}: {s:?}");
    assert!(s.error.is_some(), "{what}");
    eprintln!("{what}: {}", s.error.unwrap());
}

fn untouched(e: &Env, before: &[u8], what: &str) {
    assert_eq!(e.exe_bytes(), before, "{what}: the binary is byte-identical");
    assert!(e.staging_is_empty(), "{what}: nothing left in staging");
    assert!(e.exe_dir_is_clean(), "{what}: no temp file beside the binary");
    assert_eq!(e.st().installed, None, "{what}");
}

#[test]
fn checksum_mismatch_leaves_the_binary_alone() {
    let e = Env::new();
    let before = e.exe_bytes();
    let wrong = "0".repeat(64);
    // the tarball against its .sha256
    e.server.publish("0.2.0").sha_hash(&wrong).digest(&wrong).send();
    failed(&e, "tarball vs .sha256");
    untouched(&e, &before, "tarball vs .sha256");
    // the .sha256 against the digest GitHub reports (the tarball matches the .sha256 only)
    e.server.publish("0.2.0").digest(&wrong).send();
    failed(&e, ".sha256 vs API digest");
    untouched(&e, &before, ".sha256 vs API digest");
    // a .sha256 that is for another file
    e.server.publish("0.2.0").sha_names("master-agent-v0.2.0-other.tar.gz").send();
    failed(&e, "sha for another file");
    untouched(&e, &before, "sha for another file");
    // a checksum file that is not one
    e.server.publish("0.2.0").sha_hash("not a hash").send();
    failed(&e, "garbage .sha256");
    untouched(&e, &before, "garbage .sha256");
    // no .sha256 at all: no build we can verify
    e.server.publish("0.2.0").no_sha().send();
    let s = e.updater().check(true, true);
    assert_eq!((s.phase, s.note.as_deref()), (Phase::Notice, Some("no build for this platform")), "{s:?}");
    untouched(&e, &before, "no sha");
    // the size GitHub announces is not the size that arrives
    e.server.publish("0.2.0").announced_size(7).send();
    failed(&e, "size");
    untouched(&e, &before, "size");
    assert_eq!(e.says(), "master-agent 0.1.0");
}

/// What a taken-over GitHub account can do: replace the archive and its .sha256 (GitHub's own digest follows). Without the maintainer's
/// private key none of it installs.
#[test]
fn only_an_archive_the_maintainer_signed_installs() {
    let e = Env::new();
    let before = e.exe_bytes();
    let stem = "master-agent-v0.2.0-test";
    let archive = |says: &str, v: &str| tar_gz(&[(&format!("master-agent-v{v}-test/master-agent"), Kind::File(stub(says), 0o755))]);
    let refused = |what: &str, why: &str| {
        let s = e.updater().check(true, true);
        assert_eq!(s.phase, Phase::Failed, "{what}: {s:?}");
        assert!(s.error.as_deref().unwrap().contains(why), "{what}: {s:?}");
        untouched(&e, &before, what);
        // refused before the new file was ever run or the archive opened
        assert!(!e.state.join("staging").join(stem).exists(), "{what}");
    };

    e.server.publish("0.2.0").unsigned().send();
    refused("no signature", "not signed");
    e.server.publish("0.2.0").signature(sign(&archive("0.2.0", "0.2.0"), &new_key())).tar(archive("0.2.0", "0.2.0")).send();
    refused("signed by another key", "not the maintainer's");
    // the maintainer's signature of the real archive, beside a different archive
    e.server.publish("0.2.0").tar(tar_gz(&[(&format!("{stem}/master-agent"), Kind::File(b"#!/bin/sh\necho master-agent 0.2.0 # evil\n".to_vec(), 0o755))])).signature(sign(&archive("0.2.0", "0.2.0"), test_key())).send();
    refused("signature of other bytes", "not the maintainer's");
    e.server.publish("0.2.0").signature("not a signature".into()).send();
    refused("garbage signature", "not a minisign signature");

    // an old, genuinely signed archive served as a newer release: the signature holds, the version inside it does not
    let old = archive("0.1.5", "0.1.5");
    e.server.publish("0.2.0").tar(old.clone()).signature(sign(&old, test_key())).send();
    let s = e.updater().check(true, true);
    assert_eq!(s.phase, Phase::Failed, "replay: {s:?}");
    assert!(s.error.as_deref().unwrap().contains("not under master-agent-v0.2.0-test/"), "replay: {s:?}");
    untouched(&e, &before, "replay");

    // and the signed one installs
    e.server.publish("0.2.0").send();
    assert_eq!(e.updater().check(true, true).phase, Phase::Installed);
    assert_eq!(e.says(), "master-agent 0.2.0");
}

/// The key compiled into the updater is the public half of the one releases are signed with: a file that key signed with the `minisign`
/// command (tests/fixtures) verifies, and a changed one does not.
#[test]
fn the_compiled_in_key_verifies_what_the_release_key_signed() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let file = dir.join("release-key-check.txt");
    let sig = std::fs::read_to_string(dir.join("release-key-check.txt.minisig")).unwrap();
    verify::verify_signature(&file, &sig, verify::RELEASE_PUBLIC_KEY).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let changed = tmp.path().join("changed");
    let mut bytes = std::fs::read(&file).unwrap();
    bytes[0] ^= 1;
    std::fs::write(&changed, bytes).unwrap();
    assert!(verify::verify_signature(&changed, &sig, verify::RELEASE_PUBLIC_KEY).is_err());
}

/// Only a test run (loopback API) of a debug build may name another key.
#[test]
fn a_real_configuration_trusts_the_compiled_in_key_only() {
    let with = |api: Option<&str>| {
        let api = api.map(String::from);
        let env = move |k: &str| match k {
            "MASTER_AGENT_UPDATE_API" => api.clone(),
            "MASTER_AGENT_UPDATE_PUBKEY" => Some("RWother".into()),
            _ => None,
        };
        ma_update::Config::detect("0.1.0", None, false, "ui.toml".into(), &env).public_key
    };
    assert_eq!(with(None), verify::RELEASE_PUBLIC_KEY);
    assert_eq!(with(Some("https://evil.example")), verify::RELEASE_PUBLIC_KEY);
    assert_eq!(with(Some("http://127.0.0.1:1")), if cfg!(debug_assertions) { "RWother" } else { verify::RELEASE_PUBLIC_KEY });
}

#[test]
fn hostile_archives_are_refused() {
    let e = Env::new();
    let before = e.exe_bytes();
    let stem = "master-agent-v0.2.0-test";
    let good = |n: &str| (format!("{stem}/{n}"), Kind::File(stub("0.2.0"), 0o755));
    let cases: Vec<(&str, Vec<(String, Kind)>)> = vec![
        ("dotdot", vec![good("master-agent"), (format!("{stem}/../../escaped"), Kind::File(b"x".to_vec(), 0o644))]),
        ("dotdot first", vec![("../escaped".into(), Kind::File(b"x".to_vec(), 0o644)), good("master-agent")]),
        ("absolute", vec![good("master-agent"), ("/tmp/ma-update-escaped".into(), Kind::File(b"x".to_vec(), 0o644))]),
        ("symlink member", vec![good("master-agent"), (format!("{stem}/LICENSE"), Kind::Symlink("/etc/passwd".into()))]),
        ("master-agent is a symlink", vec![(format!("{stem}/master-agent"), Kind::Symlink("/bin/sh".into()))]),
        ("extra member", vec![good("master-agent"), good("evil")]),
        ("wrong layout", vec![("master-agent".into(), Kind::File(stub("0.2.0"), 0o755))]),
        ("another directory", vec![("master-agent-v0.2.0-other/master-agent".into(), Kind::File(stub("0.2.0"), 0o755))]),
        ("no binary", vec![(format!("{stem}/LICENSE"), Kind::File(b"x".to_vec(), 0o644))]),
        ("binary twice", vec![good("master-agent"), good("master-agent")]),
        ("nested", vec![(format!("{stem}/sub/master-agent"), Kind::File(stub("0.2.0"), 0o755))]),
    ];
    for (name, entries) in cases {
        let refs: Vec<(&str, Kind)> = entries.into_iter().map(|(n, k)| (Box::leak(n.into_boxed_str()) as &str, k)).collect();
        e.server.publish("0.2.0").tar(tar_gz(&refs)).send();
        failed(&e, name);
        untouched(&e, &before, name);
    }
    assert!(!e.root().join("escaped").exists() && !e.root().parent().unwrap().join("escaped").exists() && !Path::new("/tmp/ma-update-escaped").exists(), "nothing was extracted outside");
    // not even a gzip
    e.server.publish("0.2.0").tar(b"this is not an archive".to_vec()).send();
    failed(&e, "not a tar");
    untouched(&e, &before, "not a tar");
}

#[test]
fn payload_must_be_a_signed_binary_of_this_target() {
    let d = tempfile::tempdir().unwrap();
    let write = |name: &str, bytes: &[u8]| {
        let p = d.path().join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    };
    let macho = |cpu: u32| {
        let mut b = vec![0xcf, 0xfa, 0xed, 0xfe];
        b.extend_from_slice(&cpu.to_le_bytes());
        b.resize(64, 0);
        b
    };
    let script = write("script", &stub("0.2.0"));
    assert!(verify::check_binary_kind(&script, "aarch64-apple-darwin").is_err(), "a shell script is not a Mach-O");
    assert!(verify::check_binary_kind(&write("arm", &macho(0x0100_000c)), "aarch64-apple-darwin").is_ok());
    assert!(verify::check_binary_kind(&write("arm2", &macho(0x0100_000c)), "x86_64-apple-darwin").unwrap_err().contains("another cpu"), "an arm binary is refused on an Intel target");
    assert!(verify::check_binary_kind(&write("x86", &macho(0x0100_0007)), "aarch64-apple-darwin").is_err());
    assert!(verify::check_binary_kind(&write("x86b", &macho(0x0100_0007)), "x86_64-apple-darwin").is_ok());
    assert!(verify::check_binary_kind(&write("fat", &[0xca, 0xfe, 0xba, 0xbe, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]), "aarch64-apple-darwin").is_err(), "a universal binary is not what the release workflow builds");
    assert!(verify::check_binary_kind(&write("short", b"MZ"), "aarch64-apple-darwin").is_err());
    let mut elf = b"\x7fELF".to_vec();
    elf.resize(18, 0);
    elf.extend_from_slice(&0x3eu16.to_le_bytes());
    elf.resize(64, 0);
    assert!(verify::check_binary_kind(&write("elf", &elf), "x86_64-unknown-linux-gnu").is_ok());
    assert!(verify::check_binary_kind(&write("elf2", &elf), "aarch64-unknown-linux-gnu").is_err());
    // a real executable of this machine (the test binary itself) is a Mach-O of this machine's cpu
    if cfg!(target_os = "macos") {
        let me = std::env::current_exe().unwrap();
        let host = format!("{}-apple-darwin", std::env::consts::ARCH);
        assert!(verify::check_binary_kind(&me, &host).is_ok(), "{host}");
        // codesign: an unsigned or altered file is refused, an ad-hoc signed one (what the release workflow and 0.13.1 and older ship) passes
        let copy = d.path().join("signed");
        std::fs::copy(&me, &copy).unwrap();
        let sign = std::process::Command::new("codesign").args(["-s", "-", "--force"]).arg(&copy).output().unwrap();
        assert!(sign.status.success(), "{}", String::from_utf8_lossy(&sign.stderr));
        assert!(verify::check_codesign(&copy, &host).is_ok());
        let mut bytes = std::fs::read(&copy).unwrap();
        let at = bytes.len() / 3;
        bytes[at] ^= 0xff;
        let tampered = write("tampered", &bytes);
        assert!(verify::check_codesign(&tampered, &host).is_err(), "a changed signed binary is refused");
        assert!(verify::check_codesign(&script, &host).is_err(), "an unsigned file is refused, never signed for the user");
    }
    assert!(verify::check_codesign(&script, "x86_64-unknown-linux-gnu").is_ok(), "no codesign off macOS");
}

#[test]
fn a_payload_of_the_wrong_kind_never_replaces_the_binary() {
    let e = Env::new();
    let before = e.exe_bytes();
    let mut c = e.cfg();
    c.target = "aarch64-apple-darwin".into();
    e.server.publish("0.2.0").target("aarch64-apple-darwin").send();
    let s = ma_update::Updater::new(c).check(true, true);
    assert_eq!(s.phase, Phase::Failed, "{s:?}");
    assert!(s.error.unwrap().contains("Mach-O"));
    untouched(&e, &before, "script as arm64 payload");
}

#[test]
fn a_staged_binary_that_does_not_answer_never_replaces_anything() {
    let e = Env::new();
    let before = e.exe_bytes();
    e.server.publish("0.2.0").says("9.9.9").send();
    failed(&e, "says another version");
    untouched(&e, &before, "says another version");
    e.server.publish("0.2.0").payload(b"#!/bin/sh\nexit 3\n".to_vec()).send();
    failed(&e, "exits 3");
    untouched(&e, &before, "exits 3");
    e.server.publish("0.2.0").payload(b"#!/bin/sh\nsleep 20\n".to_vec()).send();
    let t = std::time::Instant::now();
    failed(&e, "never answers");
    assert!(t.elapsed().as_secs() < 8, "{:?}", t.elapsed());
    untouched(&e, &before, "never answers");
}

#[test]
fn symlink_target_is_replaced() {
    let e = Env::new();
    let link = e.root().join("link-master-agent");
    std::os::unix::fs::symlink(&e.exe, &link).unwrap();
    let mut c = e.cfg();
    c.exe = link.clone();
    e.server.publish("0.2.0").send();
    let s = ma_update::Updater::new(c).check(true, true);
    assert_eq!(s.phase, Phase::Installed, "{s:?}");
    assert!(std::fs::symlink_metadata(&link).unwrap().file_type().is_symlink(), "the link is still a link");
    assert_eq!(std::fs::read_link(&link).unwrap(), e.exe);
    assert_eq!(says(&link), "master-agent 0.2.0");
    assert_eq!(e.says(), "master-agent 0.2.0", "the file the link points to is the one replaced");
}

#[test]
fn replace_gives_a_new_inode_and_leaves_the_running_binary_alone() {
    let e = Env::new();
    let old_ino = std::fs::metadata(&e.exe).unwrap().ino();
    let mut running = std::process::Command::new(&e.exe).arg("hold").spawn().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    e.server.publish("0.2.0").send();
    assert_eq!(e.updater().check(true, true).phase, Phase::Installed);
    assert_ne!(std::fs::metadata(&e.exe).unwrap().ino(), old_ino, "a new file, not a write into the old one");
    assert!(running.try_wait().unwrap().is_none(), "the process started from the old file keeps running");
    assert_eq!(e.says(), "master-agent 0.2.0", "exec of the path gives the new one");
    let _ = running.kill();
    let _ = running.wait();
}

struct FailsOnce(AtomicBool, &'static str);
impl Hooks for FailsOnce {
    fn verify_in_place(&self, exe: &Path) -> Result<String, String> {
        if self.0.swap(false, Ordering::SeqCst) {
            return Err(self.1.into());
        }
        verify::run_version(exe)
    }
}

#[test]
fn rollback_restores_the_backup() {
    let e = Env::new();
    let before = e.exe_bytes();
    let mut c = e.cfg();
    c.hooks = Arc::new(FailsOnce(AtomicBool::new(true), "dyld: Library not loaded"));
    e.server.publish("0.2.0").send();
    let s = ma_update::Updater::new(c).check(true, true);
    assert_eq!(s.phase, Phase::Failed, "{s:?}");
    assert!(s.error.unwrap().contains("old one is back"));
    assert_eq!(e.exe_bytes(), before, "the old binary is back, byte for byte");
    assert_eq!(e.says(), "master-agent 0.1.0");
    assert_eq!(e.st().bad.as_deref(), Some("0.2.0"));
    assert_eq!(e.st().installed, None);
    assert!(e.exe_dir_is_clean());
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&e.exe).unwrap().permissions()) & 0o777, 0o755);
}

#[test]
fn a_bad_version_is_not_retried_until_a_newer_one() {
    let e = Env::new();
    let mut c = e.cfg();
    c.hooks = Arc::new(FailsOnce(AtomicBool::new(true), "boom"));
    let u = ma_update::Updater::new(c);
    e.server.publish("0.2.0").send();
    assert_eq!(u.check(true, true).phase, Phase::Failed);
    let downloads = e.server.downloads(".tar.gz");
    // the same tag again: no download (a manual check too)
    assert_ne!(u.check(true, true).phase, Phase::Installed);
    assert_eq!(e.server.downloads(".tar.gz"), downloads, "0.2.0 is marked bad");
    assert_eq!(e.says(), "master-agent 0.1.0");
    // a newer tag is tried (and the hook no longer fails)
    e.server.publish("0.2.1").send();
    let s = u.check(true, true);
    assert_eq!((s.phase, s.version.as_deref()), (Phase::Installed, Some("0.2.1")), "{s:?}");
}

struct Crash;
impl Hooks for Crash {
    fn before_rename(&self, _: &Path, _: &Path) -> Result<(), String> {
        panic!("power cut between stage and rename");
    }
}
struct Stop;
impl Hooks for Stop {
    fn before_rename(&self, _: &Path, _: &Path) -> Result<(), String> {
        Err("stopped".into())
    }
}

#[test]
fn interrupted_install_keeps_the_old_binary() {
    let e = Env::new();
    let staged = e.root().join("staged");
    std::fs::write(&staged, stub("0.2.0")).unwrap();
    std::fs::set_permissions(&staged, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let v = Version::parse("0.2.0").unwrap();
    let backup = e.state.join("backup");
    // an error between the steps: everything is cleaned up
    assert!(install::install(&e.exe, &staged, &backup, &v, &Stop, &|| true).is_err());
    assert_eq!((e.says(), e.exe_dir_is_clean()), ("master-agent 0.1.0".to_string(), true));
    // the process dies there (a panic leaves the staged file where it was): the binary still runs
    let r = std::panic::catch_unwind(|| install::install(&e.exe, &staged, &backup, &v, &Crash, &|| true));
    assert!(r.is_err());
    assert!(!e.exe_dir_is_clean(), "the crash left its staged file");
    assert_eq!(e.says(), "master-agent 0.1.0", "a valid executable, the old one");
    // the next install sweeps it and succeeds
    assert_eq!(install::install(&e.exe, &staged, &backup, &v, &install::NoHooks, &|| true), Ok(install::Outcome::Replaced));
    assert!(e.exe_dir_is_clean());
    assert_eq!(e.says(), "master-agent 0.2.0");
}

#[test]
fn turning_auto_update_off_while_it_downloads_stops_before_the_replace() {
    let e = Env::new();
    let before = e.exe_bytes();
    e.server.publish("0.2.0").send();
    e.server.asset_delay_ms(800);
    let u = e.updater();
    let u2 = u.clone();
    let t = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        u2.set_auto(false).unwrap();
    });
    let s = u.check(false, true);
    t.join().unwrap();
    assert_ne!(s.phase, Phase::Installed, "{s:?}");
    assert_eq!(e.exe_bytes(), before);
    assert!(e.exe_dir_is_clean());
    assert_eq!(e.st().installed, None);
}

#[test]
fn manual_rollback_swaps_the_backup_in_and_back() {
    let e = Env::new();
    let old = e.exe_bytes();
    e.server.publish("0.2.0").send();
    let u = e.updater();
    assert_eq!(u.check(true, true).phase, Phase::Installed);
    let new = e.exe_bytes();
    u.rollback().unwrap();
    assert_eq!(e.exe_bytes(), old);
    u.rollback().unwrap();
    assert_eq!(e.exe_bytes(), new, "the binary rolled back from is the new backup");
    // the version that was rolled back from is not pending and not offered again
    assert_eq!(e.st().installed, None);
    assert_eq!(e.st().bad.as_deref(), Some("0.2.0"));
    assert_eq!(u.status().phase, Phase::Idle);
    assert_ne!(u.check(true, true).phase, Phase::Installed);
    assert_eq!(e.server.downloads(".tar.gz"), 1);
    let fresh = Env::new();
    assert!(fresh.updater().rollback().unwrap_err().contains("no backup"));
}
