use std::{io, net::Ipv4Addr};
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalIpv4Subnet {
    pub interface_name: String,
    pub address: Ipv4Addr,
    pub netmask: Ipv4Addr,
    pub physical: bool,
}

impl LocalIpv4Subnet {
    pub fn contains(&self, candidate: Ipv4Addr) -> bool {
        if !self.physical {
            return false;
        }
        let mask = u32::from(self.netmask);
        u32::from(self.address) & mask == u32::from(candidate) & mask
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocalNetworkSnapshot {
    pub has_path: bool,
    pub subnets: Vec<LocalIpv4Subnet>,
}

impl LocalNetworkSnapshot {
    pub fn authorizes_lan_address(&self, address: Ipv4Addr) -> bool {
        self.subnets.iter().any(|subnet| subnet.contains(address))
    }
}

#[cfg(unix)]
pub fn system_local_network_snapshot() -> io::Result<LocalNetworkSnapshot> {
    let mut head = std::ptr::null_mut();
    // SAFETY: getifaddrs initializes a linked list owned by libc on success;
    // every sockaddr is read only after its family and pointers are checked.
    if unsafe { libc::getifaddrs(&mut head) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let mut subnets = Vec::new();
    let mut has_path = false;
    let mut cursor = head;
    while !cursor.is_null() {
        // SAFETY: cursor belongs to the live getifaddrs list.
        let entry = unsafe { &*cursor };
        if !entry.ifa_addr.is_null()
            && entry.ifa_flags as i32 & libc::IFF_UP != 0
            && entry.ifa_flags as i32 & libc::IFF_LOOPBACK == 0
        {
            // SAFETY: non-null address is owned by the live getifaddrs list.
            let family = unsafe { (*entry.ifa_addr).sa_family as i32 };
            // A disconnected interface often retains its self-assigned
            // link-local address. Do not wake every remote for that alone.
            has_path |= match family {
                libc::AF_INET => {
                    // SAFETY: AF_INET selects sockaddr_in.
                    let ip = unsafe { &*entry.ifa_addr.cast::<libc::sockaddr_in>() };
                    let address = Ipv4Addr::from(u32::from_be(ip.sin_addr.s_addr));
                    !address.is_unspecified() && !address.is_link_local()
                }
                libc::AF_INET6 => {
                    // SAFETY: AF_INET6 selects sockaddr_in6.
                    let ip = unsafe { &*entry.ifa_addr.cast::<libc::sockaddr_in6>() };
                    let address = std::net::Ipv6Addr::from(ip.sin6_addr.s6_addr);
                    !address.is_unspecified() && !address.is_unicast_link_local()
                }
                _ => false,
            };
        }
        if !entry.ifa_addr.is_null()
            && !entry.ifa_netmask.is_null()
            // SAFETY: both sockaddr pointers are non-null for this entry.
            && unsafe { (*entry.ifa_addr).sa_family as i32 } == libc::AF_INET
        {
            // SAFETY: AF_INET permits casting to sockaddr_in.
            let address = unsafe { *(entry.ifa_addr as *const libc::sockaddr_in) };
            // SAFETY: the netmask for an AF_INET entry is sockaddr_in.
            let netmask = unsafe { *(entry.ifa_netmask as *const libc::sockaddr_in) };
            // SAFETY: getifaddrs provides a NUL-terminated interface name.
            let name = unsafe { std::ffi::CStr::from_ptr(entry.ifa_name) }
                .to_string_lossy()
                .into_owned();
            let flags = entry.ifa_flags as i32;
            let physical = flags & libc::IFF_UP != 0
                && flags & libc::IFF_LOOPBACK == 0
                && flags & libc::IFF_POINTOPOINT == 0
                && flags & libc::IFF_BROADCAST != 0
                && physical_interface_name(&name);
            subnets.push(LocalIpv4Subnet {
                interface_name: name,
                address: Ipv4Addr::from(u32::from_be(address.sin_addr.s_addr)),
                netmask: Ipv4Addr::from(u32::from_be(netmask.sin_addr.s_addr)),
                physical,
            });
        }
        cursor = entry.ifa_next;
    }
    // SAFETY: head is the exact list returned by getifaddrs.
    unsafe { libc::freeifaddrs(head) };
    Ok(LocalNetworkSnapshot { has_path, subnets })
}

#[cfg(not(unix))]
pub fn system_local_network_snapshot() -> io::Result<LocalNetworkSnapshot> {
    Ok(LocalNetworkSnapshot::default())
}

pub fn physical_interface_name(name: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        name.strip_prefix("en").is_some_and(|suffix| {
            !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_digit())
        })
    }
    #[cfg(target_os = "linux")]
    {
        ["en", "eth", "wl", "wlan"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = name;
        false
    }
}
