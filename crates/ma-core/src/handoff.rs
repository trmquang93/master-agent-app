//! Handing a running window's panes to another process: what travels (serde), and the fd passing it needs.
//!
//! The sender freezes the manager (`Manager::handoff_freeze`: readers parked, requests held, nothing written), sends the master fds with
//! SCM_RIGHTS and this snapshot, and lets go (its exec closes its copies) once the receiver took over. The receiver builds the same panes
//! around those fds (`Manager::adopt`). Everything here is additive: a reader ignores fields it does not know.
use crate::detect::{Work, S1};
use base64::Engine;
use ma_proto::{SpawnReq, Ui};
use serde::{Deserialize, Serialize};
use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

/// Bumped when a field changes meaning; a receiver refuses a snapshot of a version it does not know.
pub const HANDOFF_V: u32 = 1;

/// The hook state of a pane (S1), with the instant as an age.
#[derive(Serialize, Deserialize, Default, Debug, Clone)]
pub struct S1Snap {
    pub busy: bool,
    pub submits: u64,
    pub stops: u64,
    pub session_id: Option<String>,
    pub transcript: Option<String>,
    pub attention: Option<String>,
    pub ended: bool,
    /// (the last hook event, how long ago)
    pub last: Option<(String, u64)>,
    #[serde(default)]
    pub work: Work,
    #[serde(default)]
    pub cloud: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session: Option<String>,
}

impl S1Snap {
    pub fn of(s: &S1) -> S1Snap {
        S1Snap {
            busy: s.busy,
            submits: s.submits,
            stops: s.stops,
            session_id: s.session_id.clone(),
            transcript: s.transcript.clone(),
            attention: s.attention.clone(),
            ended: s.ended,
            last: s.last.as_ref().map(|(e, t)| (e.clone(), t.elapsed().as_millis() as u64)),
            work: s.work.clone(),
            cloud: s.cloud,
            agent_session: s.agent_session.clone(),
        }
    }

    pub fn into_s1(self) -> S1 {
        S1 {
            busy: self.busy,
            submits: self.submits,
            stops: self.stops,
            session_id: self.session_id,
            transcript: self.transcript,
            attention: self.attention,
            ended: self.ended,
            last: self.last.map(|(e, ms)| (e, ago(ms))),
            work: self.work,
            cloud: self.cloud,
            agent_session: self.agent_session,
            // not carried over a restart: a dialog too tall for its pane is then answered at the screen
            ..Default::default()
        }
    }
}

/// `now - ms` (now itself when the clock is too young for that).
pub fn ago(ms: u64) -> Instant {
    let now = Instant::now();
    now.checked_sub(Duration::from_millis(ms)).unwrap_or(now)
}

pub fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

pub fn unb64(s: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(s.as_bytes()).unwrap_or_default()
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct PaneSnap {
    pub id: u32,
    pub spec: SpawnReq,
    pub pid: u32,
    /// the child runs (its master fd is `fd`); false: an ended pane's card, kept with its screen
    pub alive: bool,
    pub exit_status: Option<i32>,
    pub ended_ms: Option<u64>,
    pub rows: u16,
    pub cols: u16,
    /// the screen as bytes (scrollback, visible state, the unfinished tail): what an attach gets
    pub ansi: String,
    /// the end of the output the screen's parser has taken but not finished
    pub partial: String,
    /// the end of the output the query scanner has not finished
    pub carry: String,
    pub quiet_ms: u64,
    pub since_send_ms: Option<u64>,
    pub ui: Ui,
    pub ui_since_ms: u64,
    pub s1: S1Snap,
    pub hold: Option<String>,
    pub title: String,
    pub stopped: bool,
    pub bell: bool,
    pub mcp: bool,
    /// index of the master fd in the fds that travel with the snapshot
    pub fd: Option<usize>,
}

/// What the manager knows besides its panes.
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct ManagerSnap {
    pub v: u32,
    /// the next pane id
    pub next: u32,
    pub master: u32,
    pub ask_master: bool,
    pub master_account: Option<String>,
    #[serde(default)]
    pub master_seen: Option<crate::account::Seen>,
    pub restore_report: Option<String>,
    pub panes: Vec<PaneSnap>,
}

// ---- SCM_RIGHTS --------------------------------------------------------------------------------------------------------------------------

/// Most descriptors one message carries (Linux allows 253).
pub const MAX_FDS: usize = 200;

/// One message: `data` (at least one byte) and the descriptors `fds` as ancillary data.
pub fn send_fds(sock: &UnixStream, data: &[u8], fds: &[RawFd]) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    if fds.len() > MAX_FDS || data.is_empty() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "too many descriptors, or no data"));
    }
    unsafe {
        let bytes = std::mem::size_of_val(fds);
        let space = libc::CMSG_SPACE(bytes as u32) as usize;
        let mut ctl = vec![0u64; (space + 7) / 8];
        let mut iov = libc::iovec { iov_base: data.as_ptr() as *mut _, iov_len: data.len() };
        let mut msg: libc::msghdr = std::mem::zeroed();
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        if !fds.is_empty() {
            msg.msg_control = ctl.as_mut_ptr().cast();
            msg.msg_controllen = space as _;
            let c = libc::CMSG_FIRSTHDR(&msg);
            (*c).cmsg_level = libc::SOL_SOCKET;
            (*c).cmsg_type = libc::SCM_RIGHTS;
            (*c).cmsg_len = libc::CMSG_LEN(bytes as u32) as _;
            std::ptr::copy_nonoverlapping(fds.as_ptr() as *const u8, libc::CMSG_DATA(c), bytes);
        }
        loop {
            let n = libc::sendmsg(sock.as_raw_fd(), &msg, 0);
            if n >= 0 {
                return if n as usize == data.len() { Ok(()) } else { Err(std::io::Error::new(std::io::ErrorKind::WriteZero, "short sendmsg")) };
            }
            let e = std::io::Error::last_os_error();
            if e.kind() != std::io::ErrorKind::Interrupted {
                return Err(e);
            }
        }
    }
}

/// One message into `buf`: (bytes read, the descriptors that came with it, close-on-exec set on each).
pub fn recv_fds(sock: &UnixStream, buf: &mut [u8]) -> std::io::Result<(usize, Vec<OwnedFd>)> {
    use std::os::fd::AsRawFd;
    unsafe {
        let space = libc::CMSG_SPACE((MAX_FDS * 4) as u32) as usize;
        let mut ctl = vec![0u64; (space + 7) / 8];
        let mut iov = libc::iovec { iov_base: buf.as_mut_ptr().cast(), iov_len: buf.len() };
        let mut msg: libc::msghdr = std::mem::zeroed();
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = ctl.as_mut_ptr().cast();
        msg.msg_controllen = space as _;
        let n = loop {
            let n = libc::recvmsg(sock.as_raw_fd(), &mut msg, 0);
            if n >= 0 {
                break n as usize;
            }
            let e = std::io::Error::last_os_error();
            if e.kind() != std::io::ErrorKind::Interrupted {
                return Err(e);
            }
        };
        let mut out = vec![];
        let mut c = libc::CMSG_FIRSTHDR(&msg);
        while !c.is_null() {
            if (*c).cmsg_level == libc::SOL_SOCKET && (*c).cmsg_type == libc::SCM_RIGHTS {
                let len = (*c).cmsg_len as usize - libc::CMSG_LEN(0) as usize;
                for i in 0..len / 4 {
                    let fd = std::ptr::read_unaligned(libc::CMSG_DATA(c).add(i * 4) as *const i32);
                    libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
                    out.push(OwnedFd::from_raw_fd(fd));
                }
            }
            c = libc::CMSG_NXTHDR(&msg, c);
        }
        Ok((n, out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::os::fd::AsRawFd;

    #[test]
    fn descriptors_travel_with_their_message_and_arrive_close_on_exec() {
        let (a, b) = UnixStream::pair().unwrap();
        let (mut r, w) = UnixStream::pair().unwrap();
        send_fds(&a, b"FDS1", &[w.as_raw_fd(), r.as_raw_fd()]).unwrap();
        let mut buf = [0u8; 16];
        let (n, fds) = recv_fds(&b, &mut buf).unwrap();
        assert_eq!((&buf[..n], fds.len()), (&b"FDS1"[..], 2));
        for f in &fds {
            assert!(unsafe { libc::fcntl(f.as_raw_fd(), libc::F_GETFD) } & libc::FD_CLOEXEC != 0, "close-on-exec");
        }
        // the received copy of w's end writes to r's end
        let mut w2 = std::fs::File::from(fds.into_iter().next().unwrap());
        w2.write_all(b"hi").unwrap();
        let mut got = [0u8; 2];
        r.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"hi");
        // no descriptors: just data
        send_fds(&a, b"plain", &[]).unwrap();
        let (n, fds) = recv_fds(&b, &mut buf).unwrap();
        assert_eq!((&buf[..n], fds.len()), (&b"plain"[..], 0));
    }
}
