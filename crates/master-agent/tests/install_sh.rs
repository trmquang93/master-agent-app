//! install.sh, the one-line install of the README and the phone app, run against a stand-in curl and uname.
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const SCRIPT: &str = include_str!("../../../install.sh");

/// Answers the "where is latest" request and serves the archive; `FAKE_DOWNLOAD=fail` loses the archive.
const CURL: &str = r#"#!/bin/sh
echo "$@" >> "$FAKE_ROOT/curl.log"
out=
while [ $# -gt 0 ]; do
  [ "$1" = -o ] && { out=$2; shift; }
  url=$1; shift
done
case $url in
  */releases/latest) printf https://github.com/trmquang93/master-agent-app/releases/tag/v9.8.7 ;;
  *) [ "${FAKE_DOWNLOAD:-}" != fail ] || exit 22; cp "$FAKE_ROOT/${url##*/}" "$out" ;;
esac
"#;

struct Mac {
    root: PathBuf,
}

impl Mac {
    fn new(name: &str) -> Mac {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("install-sh-{name}"));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["fake", "home"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        let exe = |name: &str, body: &str| {
            let path = root.join("fake").join(name);
            std::fs::write(&path, body).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        exe("curl", CURL);
        exe("uname", "#!/bin/sh\n[ \"$1\" = -s ] && echo \"${FAKE_OS:-Darwin}\" || echo \"${FAKE_ARCH:-arm64}\"\n");
        for arch in ["aarch64", "x86_64"] {
            let name = format!("master-agent-v9.8.7-{arch}-apple-darwin");
            std::fs::create_dir_all(root.join(&name)).unwrap();
            std::fs::write(root.join(&name).join("master-agent"), format!("new {arch}")).unwrap();
            let tar = Command::new("tar").args(["-czf", &format!("{name}.tar.gz"), &name]).current_dir(&root).status().unwrap();
            assert!(tar.success());
        }
        Mac { root }
    }

    fn bin(&self) -> PathBuf {
        self.root.join("home/.local/bin")
    }

    /// `curl … | sh`: the script arrives on standard input.
    fn run(&self, script: &str, env: &[(&str, &str)]) -> (Output, String) {
        let path = format!("{}:/usr/bin:/bin", self.root.join("fake").display());
        let mut c = Command::new("/bin/sh");
        c.env_clear().env("HOME", self.root.join("home")).env("PATH", path).env("FAKE_ROOT", &self.root).envs(env.iter().copied());
        let mut child = c.current_dir(self.root.join("home")).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(script.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        (out, said)
    }

    fn asked(&self) -> String {
        std::fs::read_to_string(self.root.join("curl.log")).unwrap_or_default()
    }
}

#[test]
fn it_installs_the_latest_release_for_this_processor_and_says_what_is_next() {
    for (machine, arch) in [("arm64", "aarch64"), ("x86_64", "x86_64")] {
        let mac = Mac::new(arch);
        let (out, said) = mac.run(SCRIPT, &[("FAKE_ARCH", machine)]);
        assert!(out.status.success(), "{said}");
        let exe = mac.bin().join("master-agent");
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), format!("new {arch}"));
        assert_eq!(std::fs::metadata(&exe).unwrap().permissions().mode() & 0o777, 0o755);
        assert!(mac.asked().contains(&format!("/releases/download/v9.8.7/master-agent-v9.8.7-{arch}-apple-darwin.tar.gz")), "{}", mac.asked());
        for part in ["v9.8.7 is installed", "is not on your PATH", r#"echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.zshrc"#, "cd your-project\n  master-agent"] {
            assert!(said.contains(part), "{part} is not said:\n{said}");
        }
    }
}

#[test]
fn the_path_line_is_left_out_when_the_folder_is_already_on_the_path() {
    let mac = Mac::new("on-path");
    let path = format!("{}:/usr/bin:/bin:{}", mac.root.join("fake").display(), mac.bin().display());
    let (out, said) = mac.run(SCRIPT, &[("PATH", &path)]);
    assert!(out.status.success(), "{said}");
    assert!(!said.contains("PATH"), "{said}");
}

#[test]
fn a_failure_is_said_and_the_installed_copy_is_left_alone() {
    for (name, env, why) in [("linux", ("FAKE_OS", "Linux"), "needs macOS"), ("lost", ("FAKE_DOWNLOAD", "fail"), "could not download")] {
        let mac = Mac::new(name);
        std::fs::create_dir_all(mac.bin()).unwrap();
        std::fs::write(mac.bin().join("master-agent"), "old").unwrap();
        let (out, said) = mac.run(SCRIPT, &[env]);
        assert!(!out.status.success(), "{said}");
        assert!(said.contains("was not installed") && said.contains(why), "{said}");
        assert_eq!(std::fs::read_to_string(mac.bin().join("master-agent")).unwrap(), "old");
    }
}

#[test]
fn a_script_cut_short_runs_nothing() {
    let mac = Mac::new("cut");
    let whole = SCRIPT.trim_end();
    for end in (0..whole.len()).filter(|&i| whole.is_char_boundary(i) && (i % 13 == 0 || whole.as_bytes()[i] == b'\n' || i + 8 > whole.len())) {
        mac.run(&whole[..end], &[]);
        assert_eq!(mac.asked(), "", "cut at {end}");
        assert!(!mac.bin().exists(), "cut at {end}");
    }
}
