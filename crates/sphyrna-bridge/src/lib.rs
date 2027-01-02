//! Which networks of this computer a machine can be connected to, and who may do that.
use std::path::Path;

/// Who may use what: lines with the name of a network card or bridge, and the number of a user or `everybody`.
pub const RULES: &str = "/etc/sphyrna/bridge.conf";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A bridge of Linux. It gets one more port.
    Bridge,
    /// A network card with a cable. The machine sends and hears with it directly.
    Card,
}

/// What this network is, or why no machine can be connected to it.
pub fn kind(name: &str) -> Result<Kind, String> {
    // It becomes a part of paths, and has to fit into what the kernel takes.
    if name.is_empty() || name.len() > 15 || name.starts_with('.') || !name.bytes().all(|b| b.is_ascii_graphic() && b != b'/') {
        return Err(format!("{name:?} cannot be the name of a network card"))
    }
    let at = Path::new("/sys/class/net").join(name);
    if !at.exists() { return Err(format!("there is no network card {name}")) }
    if at.join("bridge").exists() { return Ok(Kind::Bridge) }
    if let Ok(m) = at.join("master").canonicalize() { return Err(format!("{name} belongs to {}: use that", m.file_name().unwrap_or_default().display())) }
    if at.join("phy80211").exists() || at.join("wireless").exists() {
        return Err(format!("{name} is wireless, and a base station only talks to computers that it knows: use NAT"))
    }
    if std::fs::read_to_string(at.join("type")).unwrap_or_default().trim() != "1" || at.join("tun_flags").exists() { return Err(format!("{name} is no Ethernet card")) }
    Ok(Kind::Card)
}

/// Everything that a machine can be connected to, by name.
pub fn all() -> Vec<(String, Kind)> {
    let names = std::fs::read_dir("/sys/class/net").into_iter().flatten().flatten().filter_map(|e| e.file_name().into_string().ok());
    let mut v: Vec<_> = names.filter_map(|n| { let k = kind(&n).ok()?; Some((n, k)) }).collect();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

/// Whether these rules let the user have this network.
pub fn allows(rules: &str, name: &str, user: u32) -> bool {
    rules.lines().any(|l| {
        let mut w = l.split('#').next().unwrap_or_default().split_whitespace();
        w.next() == Some(name) && w.next().is_some_and(|u| u == "everybody" || u.parse() == Ok(user)) && w.next().is_none()
    })
}

pub type Mac = [u8; 6];
/// The address of a machine's card. Only those that emulators use, so that nobody can take the place of a real computer with it.
pub fn mac(s: &str) -> Option<Mac> {
    let v: Vec<u8> = s.split(':').map(|p| if p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()) { u8::from_str_radix(p, 16).ok() } else { None }).collect::<Option<_>>()?;
    Mac::try_from(v).ok().filter(|m| m[..3] == [0x52, 0x54, 0])
}
pub fn text(m: Mac) -> String { m.map(|b| format!("{b:02x}")).join(":") }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules() {
        let r = "# who may use what\n\neth0 1000   # somebody\n br0\teverybody\neth1\neth2 1000 1001\n#eth3 1000\neth4 x\n";
        let may: Vec<_> = ["eth0", "br0", "eth1", "eth2", "eth3", "#eth3", "eth4", "eth", "", "#"].iter().map(|n| (allows(r, n, 1000), allows(r, n, 1001))).collect();
        let (no, all) = ((false, false), (true, true));
        assert_eq!(may, [(true, false), all, no, no, no, no, no, no, no, no]);
    }

    #[test]
    fn names() {
        for n in ["", ".", "..", "../lo", "a/b", "a b", "a\n", "sixteen-letters-", "\u{e4}"] { assert!(kind(n).unwrap_err().contains("cannot be"), "{n:?}") }
        assert!(kind("none-such").unwrap_err().contains("there is no"));
        // Every computer has it, and it leads nowhere.
        assert!(kind("lo").is_err() && !all().iter().any(|a| a.0 == "lo"));
    }

    #[test]
    fn addresses() {
        assert_eq!(mac("52:54:00:0a:b0:ff"), Some([0x52, 0x54, 0, 10, 0xb0, 255]));
        assert_eq!(text([0x52, 0x54, 0, 10, 0xb0, 255]), "52:54:00:0a:b0:ff");
        for s in ["", "52:54:00:0a:b0", "52:54:00:0a:b0:ff:01", "52:54:00:0a:b0:+1", "52:54:00:a:b0:ff", "02:54:00:0a:b0:ff", "ff:ff:ff:ff:ff:ff"] { assert_eq!(mac(s), None, "{s}") }
    }
}
