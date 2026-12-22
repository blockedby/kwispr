//! What the network mode of the local URL needs: its key and the addresses to give out.

use std::{fs::File, io, io::Read as _, net::Ipv4Addr, path::Path};

/// A new key from the system's secure random source.
pub fn new_key() -> io::Result<String> {
    let mut bytes = [0; 24];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().fold("kw-".to_owned(), |mut key, byte| {
        key += &format!("{byte:02x}");
        key
    }))
}

/// Compares in a time that depends on the length of `given` only.
pub fn same(given: &str, key: &str) -> bool {
    let key = key.as_bytes();
    if key.is_empty() {
        return false;
    }
    let differences = given
        .bytes()
        .enumerate()
        .fold(given.len() ^ key.len(), |found, (i, byte)| {
            found | usize::from(byte ^ key[i % key.len()])
        });
    std::hint::black_box(differences) == 0
}

/// Whether another device can reach the computer through this interface: a network card,
/// something built on one, or Tailscale. Bridges of containers and virtual machines and
/// their tunnels are not.
fn leads_outside(sys: &Path, name: &str, depth: u8) -> bool {
    let interface = sys.join(name);
    if name.starts_with("tailscale") || interface.join("device").exists() {
        return true;
    }
    depth < 3
        && std::fs::read_dir(&interface).is_ok_and(|entries| {
            entries.flatten().any(|entry| {
                (entry.file_name().to_str())
                    .and_then(|n| n.strip_prefix("lower_"))
                    .is_some_and(|lower| leads_outside(sys, lower, depth + 1))
            })
        })
}

/// The IPv4 addresses of the interfaces that are up, with their names.
pub fn interfaces() -> Vec<(String, Ipv4Addr)> {
    let mut found = Vec::new();
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: `list` is filled on success and freed below.
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return found;
    }
    let mut next = list;
    // SAFETY: the entries, their names and addresses live until `freeifaddrs`, and an
    // address of the family AF_INET is a `sockaddr_in`.
    unsafe {
        while let Some(entry) = next.as_ref() {
            next = entry.ifa_next;
            let up = entry.ifa_flags & (libc::IFF_UP | libc::IFF_RUNNING) as u32
                == (libc::IFF_UP | libc::IFF_RUNNING) as u32;
            if !up
                || entry.ifa_addr.is_null()
                || i32::from((*entry.ifa_addr).sa_family) != libc::AF_INET
            {
                continue;
            }
            let address = &*entry.ifa_addr.cast::<libc::sockaddr_in>();
            let ip = Ipv4Addr::from(u32::from_be(address.sin_addr.s_addr));
            let name = std::ffi::CStr::from_ptr(entry.ifa_name);
            if !ip.is_loopback() && !ip.is_link_local() {
                found.push((name.to_string_lossy().into_owned(), ip));
            }
        }
        libc::freeifaddrs(list);
    }
    found
}

/// The addresses to use from another device.
pub fn addresses() -> Vec<Ipv4Addr> {
    let sys = Path::new("/sys/class/net");
    interfaces()
        .into_iter()
        .filter(|(name, _)| leads_outside(sys, name, 0))
        .map(|(_, ip)| ip)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_long_distinct_and_compared_whole() {
        let (a, b) = (new_key().unwrap(), new_key().unwrap());
        assert_eq!(a.len(), 3 + 48);
        assert_ne!(a, b);
        assert!(same(&a, &a));
        for wrong in ["", "kw-", &b, &a[..a.len() - 1], &format!("{a}0")] {
            assert!(!same(wrong, &a), "{wrong}");
        }
        assert!(!same("", ""));
    }

    #[test]
    fn bridges_of_containers_are_left_out() {
        let sys = std::env::temp_dir().join(format!("kwispr-net-{}", std::process::id()));
        for path in [
            "enp1s0/device",
            "br0/lower_enp1s0",
            "docker0/lower_veth1",
            "veth1",
            "tun0",
            "tailscale0",
        ] {
            std::fs::create_dir_all(sys.join(path)).unwrap();
        }
        let outside: Vec<_> = ["enp1s0", "br0", "docker0", "veth1", "tun0", "tailscale0"]
            .into_iter()
            .filter(|name| leads_outside(&sys, name, 0))
            .collect();
        assert_eq!(outside, ["enp1s0", "br0", "tailscale0"]);
        std::fs::remove_dir_all(sys).unwrap();
    }
}
