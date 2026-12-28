//! Indirizzi per aprire Navigate da un altro apparecchio (Setup → Stato).
//!
//! Un Raspberry a bordo può avere più indirizzi: il Wi-Fi del router, la presa di rete e, su
//! questa, spesso la rete interna delle schede (192.168.50.x), dove un tablet non arriva. Qui si
//! elencano quelli buoni, prima quello della rete che porta a Internet, e si segna quello delle
//! schede. In Docker gli indirizzi sono del contenitore e non servono: l'elenco non si dà.

use serde_json::{Value, json};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::OnceLock;

static BOUND: OnceLock<SocketAddr> = OnceLock::new();

/// L'indirizzo su cui il server web ascolta davvero (dopo il bind).
pub fn set_bound(a: SocketAddr) {
    let _ = BOUND.set(a);
}

#[derive(Clone, Debug, PartialEq)]
struct Net {
    iface: String,
    ip: Ipv4Addr,
    mask: Ipv4Addr,
}

#[derive(Debug, PartialEq)]
struct Addr {
    iface: String,
    ip: Ipv4Addr,
    boards: bool,
}

/// Interfacce che non portano a un altro apparecchio di bordo (contenitori, ponti virtuali).
fn virtual_iface(name: &str) -> bool {
    ["docker", "veth", "br-", "virbr", "podman", "cni"]
        .iter()
        .any(|p| name.starts_with(p))
}

/// Gli indirizzi IPv4 delle interfacce accese, senza loopback e collegamenti punto-punto (VPN).
fn interfaces() -> Vec<Net> {
    let mut out = vec![];
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return out;
    }
    let v4 = |p: *const libc::sockaddr| {
        let s = unsafe { &*(p as *const libc::sockaddr_in) };
        Ipv4Addr::from(u32::from_be(s.sin_addr.s_addr))
    };
    let mut cur = list;
    while !cur.is_null() {
        let a = unsafe { &*cur };
        cur = a.ifa_next;
        let flags = a.ifa_flags as libc::c_int;
        if a.ifa_addr.is_null()
            || a.ifa_netmask.is_null()
            || unsafe { (*a.ifa_addr).sa_family } as libc::c_int != libc::AF_INET
            || flags & libc::IFF_RUNNING == 0
            || flags & (libc::IFF_LOOPBACK | libc::IFF_POINTOPOINT) != 0
        {
            continue;
        }
        let iface = unsafe { std::ffi::CStr::from_ptr(a.ifa_name) }
            .to_string_lossy()
            .into_owned();
        out.push(Net {
            iface,
            ip: v4(a.ifa_addr),
            mask: v4(a.ifa_netmask),
        });
    }
    unsafe { libc::freeifaddrs(list) };
    out
}

/// L'interfaccia della rotta predefinita (quella con la metrica più bassa) da /proc/net/route.
fn default_iface(route: &str) -> Option<String> {
    route
        .lines()
        .skip(1)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            (*f.get(1)? == "00000000" && *f.get(7)? == "00000000")
                .then(|| Some((f.get(6)?.parse::<u32>().ok()?, f[0].to_string())))?
        })
        .min()
        .map(|(_, i)| i)
}

/// Gli indirizzi da mostrare, il migliore per primo. La rete delle schede si segna solo se c'è
/// un altro indirizzo da usare: con tutto sulla stessa rete quell'indirizzo è quello giusto.
fn choose(
    nets: Vec<Net>,
    default: Option<&str>,
    boards: &[Ipv4Addr],
    bound: Ipv4Addr,
) -> Vec<Addr> {
    let mut out: Vec<Addr> = nets
        .into_iter()
        .filter(|n| !virtual_iface(&n.iface) && !n.ip.is_link_local() && !n.ip.is_loopback())
        .filter(|n| bound.is_unspecified() || n.ip == bound)
        .map(|n| Addr {
            boards: default != Some(n.iface.as_str())
                && boards.iter().any(|b| b & n.mask == n.ip & n.mask),
            iface: n.iface,
            ip: n.ip,
        })
        .collect();
    if out.iter().all(|a| a.boards) {
        out.iter_mut().for_each(|a| a.boards = false);
    }
    out.sort_by_key(|a| (a.boards, default != Some(a.iface.as_str())));
    out
}

/// `{ port, addresses: [{ ip, wifi, boards }] }`; `boards` = rete delle schede.
pub fn status(boards: &[Ipv4Addr], docker: bool) -> Value {
    let Some(bound) = BOUND.get() else {
        return Value::Null;
    };
    let bind_ip = match bound.ip() {
        IpAddr::V4(ip) => ip,
        IpAddr::V6(ip) if ip.is_unspecified() => Ipv4Addr::UNSPECIFIED,
        IpAddr::V6(_) => Ipv4Addr::LOCALHOST,
    };
    let found = if docker {
        vec![]
    } else {
        let route = std::fs::read_to_string("/proc/net/route").unwrap_or_default();
        choose(
            interfaces(),
            default_iface(&route).as_deref(),
            boards,
            bind_ip,
        )
    };
    json!({
        "port": bound.port(),
        "addresses": found.iter().map(|a| json!({
            "ip": a.ip.to_string(),
            "wifi": Path::new("/sys/class/net").join(&a.iface).join("wireless").exists(),
            "boards": a.boards,
        })).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(iface: &str, ip: &str) -> Net {
        Net {
            iface: iface.into(),
            ip: ip.parse().unwrap(),
            mask: "255.255.255.0".parse().unwrap(),
        }
    }
    fn ips(a: &[Addr]) -> Vec<(String, bool)> {
        a.iter().map(|x| (x.ip.to_string(), x.boards)).collect()
    }
    const ANY: Ipv4Addr = Ipv4Addr::UNSPECIFIED;

    #[test]
    fn boards_network_goes_last() {
        let boards = ["192.168.50.10".parse().unwrap()];
        let nets = vec![
            net("eth0", "192.168.50.1"),
            net("wlan0", "192.168.1.30"),
            net("docker0", "172.17.0.1"),
            net("eth1", "169.254.3.4"),
        ];
        let a = choose(nets, Some("wlan0"), &boards, ANY);
        assert_eq!(
            ips(&a),
            [
                ("192.168.1.30".into(), false),
                ("192.168.50.1".into(), true)
            ]
        );
    }

    #[test]
    fn hotspot_without_default_route() {
        let boards = ["192.168.50.10".parse().unwrap()];
        let nets = vec![net("eth0", "192.168.50.1"), net("wlan0", "10.42.0.1")];
        let a = choose(nets, None, &boards, ANY);
        assert_eq!(
            ips(&a),
            [("10.42.0.1".into(), false), ("192.168.50.1".into(), true)]
        );
    }

    #[test]
    fn single_network_is_the_right_one() {
        let boards = ["192.168.10.40".parse().unwrap()];
        let a = choose(vec![net("eth0", "192.168.10.21")], None, &boards, ANY);
        assert_eq!(ips(&a), [("192.168.10.21".into(), false)]);
        // stessa rete via cavo e via Wi-Fi: vanno bene tutti e due, prima la rotta predefinita
        let nets = vec![net("wlan0", "192.168.10.22"), net("eth0", "192.168.10.21")];
        let a = choose(nets, Some("eth0"), &boards, ANY);
        assert_eq!(a[0].ip.to_string(), "192.168.10.21");
        assert!(!a[0].boards);
    }

    #[test]
    fn listening_on_one_address_only() {
        let nets = vec![net("eth0", "192.168.50.1"), net("wlan0", "192.168.1.30")];
        let a = choose(nets.clone(), None, &[], "192.168.1.30".parse().unwrap());
        assert_eq!(ips(&a), [("192.168.1.30".into(), false)]);
        assert!(choose(nets, None, &[], Ipv4Addr::LOCALHOST).is_empty());
    }

    #[test]
    fn default_route() {
        let r = "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\tMTU\n\
                 eth0\t00000000\t0132A8C0\t0003\t0\t0\t700\t00000000\t0\n\
                 wlan0\t00000000\t0101A8C0\t0003\t0\t0\t600\t00000000\t0\n\
                 wlan0\t0001A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\t0\n";
        assert_eq!(default_iface(r).as_deref(), Some("wlan0"));
        assert_eq!(default_iface("Iface\n"), None);
    }
}
