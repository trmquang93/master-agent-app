//! Which address to listen on: the Mac's own LAN address, never every interface. An up, non-loopback, private IPv4 address (10/8, 172.16/12,
//! 192.168/16); the en* interfaces (Wi-Fi, Ethernet) come before the rest, so a VPN's tunnel address is only a last choice.
use std::net::Ipv4Addr;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Iface {
    pub name: String,
    pub ip: Ipv4Addr,
}

pub fn is_private(ip: Ipv4Addr) -> bool {
    ip.is_private() && !ip.is_loopback()
}

/// The up, non-loopback, non point-to-point private IPv4 addresses, the best first.
pub fn interfaces() -> Vec<Iface> {
    let mut out: Vec<Iface> = vec![];
    let mut head: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills a list that is read here and freed once with freeifaddrs; nothing is kept past it.
    unsafe {
        if libc::getifaddrs(&mut head) != 0 {
            return out;
        }
        let mut p = head;
        while !p.is_null() {
            let a = &*p;
            p = a.ifa_next;
            let up = a.ifa_flags & (libc::IFF_UP as u32) != 0 && a.ifa_flags & (libc::IFF_RUNNING as u32) != 0;
            let bad = a.ifa_flags & ((libc::IFF_LOOPBACK | libc::IFF_POINTOPOINT) as u32) != 0;
            if !up || bad || a.ifa_addr.is_null() || (*a.ifa_addr).sa_family as i32 != libc::AF_INET {
                continue;
            }
            let sin = &*(a.ifa_addr as *const libc::sockaddr_in);
            let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
            if is_private(ip) {
                out.push(Iface { name: std::ffi::CStr::from_ptr(a.ifa_name).to_string_lossy().into_owned(), ip });
            }
        }
        libc::freeifaddrs(head);
    }
    sort(&mut out);
    out
}

fn sort(v: &mut [Iface]) {
    v.sort_by_key(|i| (!i.name.starts_with("en"), i.name.clone()));
}

pub const NO_ADDRESS: &str = "no LAN address: this Mac has no Wi-Fi or Ethernet connection with a private IPv4 address (192.168.x.x, 10.x.x.x, 172.16-31.x.x). Connect to the phone's network, or name an address: --remote-web <ip>[:port]";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_private_ranges_count_as_lan() {
        for ok in ["192.168.1.10", "10.0.0.5", "172.16.3.4", "172.31.255.1"] {
            assert!(is_private(ok.parse().unwrap()), "{ok}");
        }
        // 100.64/10 is what Tailscale and carrier NAT use: a phone on the Wi-Fi does not reach it
        for no in ["127.0.0.1", "100.93.218.72", "8.8.8.8", "169.254.1.1", "172.32.0.1", "0.0.0.0"] {
            assert!(!is_private(no.parse().unwrap()), "{no}");
        }
    }

    #[test]
    fn wifi_and_ethernet_come_before_tunnels() {
        let mk = |n: &str, ip: &str| Iface { name: n.into(), ip: ip.parse().unwrap() };
        let mut v = vec![mk("utun3", "10.8.0.2"), mk("en1", "192.168.1.10"), mk("bridge0", "172.16.0.1"), mk("en0", "192.168.0.7")];
        sort(&mut v);
        assert_eq!(v.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["en0", "en1", "bridge0", "utun3"]);
    }

    #[test]
    fn the_real_list_has_no_loopback_and_no_public_address() {
        for i in interfaces() {
            assert!(is_private(i.ip), "{i:?}");
        }
    }
}
