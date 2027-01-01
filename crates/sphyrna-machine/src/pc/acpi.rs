//! The tables that tell the guest what there is. Only what a machine without old PC hardware needs.
use sphyrna_mem::Ram;

pub const SLEEP: u16 = 0x600;
pub const RESET: u16 = 0x602;
/// Type of sleep that is power off.
pub const OFF: u8 = 5;

/// A device behind a window of memory, with an interrupt.
pub struct Window { pub at: u32, pub size: u32, pub pin: u32 }

fn package_length(n: usize) -> Vec<u8> {
    match n {
        0..=62 => vec![n as u8 + 1],
        63..=4093 => vec![0x40 | (n + 2) as u8 & 15, ((n + 2) >> 4) as u8],
        _ => vec![0x80 | (n + 3) as u8 & 15, ((n + 3) >> 4) as u8, ((n + 3) >> 12) as u8],
    }
}
fn package(op: &[u8], body: &[u8]) -> Vec<u8> { [op, &package_length(body.len()), body].concat() }
fn name(n: &[u8; 4], v: &[u8]) -> Vec<u8> { [&[8], &n[..], v].concat() }
fn text(s: &str) -> Vec<u8> { [&[0x0d], s.as_bytes(), &[0]].concat() }
/// `PNP0501` as a number.
fn eisa(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let l = |k: usize| (b[k] - b'@') as u32;
    let v = l(0) << 26 | l(1) << 21 | l(2) << 16 | u32::from_str_radix(&s[3..], 16).unwrap();
    [&[0x0c], &v.to_be_bytes()[..]].concat()
}
fn device(n: &[u8; 4], parts: &[Vec<u8>]) -> Vec<u8> { package(&[0x5b, 0x82], &[&n[..], &parts.concat()].concat()) }
fn resources(parts: &[Vec<u8>]) -> Vec<u8> {
    let r = [&parts.concat()[..], &[0x79, 0]].concat();
    name(b"_CRS", &package(&[0x11], &[&[0x0b], &(r.len() as u16).to_le_bytes()[..], &r].concat()))
}
/// An edge, active high, not shared.
fn interrupt(pin: u32) -> Vec<u8> { [&[0x89, 6, 0, 3, 1], &pin.to_le_bytes()[..]].concat() }

fn dsdt(windows: &[Window], keyboard: bool) -> Vec<u8> {
    let port = vec![0x47, 1, 0xf8, 3, 0xf8, 3, 1, 8];
    let mut d = device(b"COM1", &[name(b"_HID", &eisa("PNP0501")), name(b"_UID", &[1]), resources(&[port, interrupt(4)])]);
    let clock = vec![0x47, 1, 0x70, 0, 0x70, 0, 1, 2];
    d.extend(device(b"RTC0", &[name(b"_HID", &eisa("PNP0B00")), resources(&[clock])]));
    if keyboard {
        let ports = [0x60, 0x64].map(|p| vec![0x47, 1, p, 0, p, 0, 1, 1]).concat();
        d.extend(device(b"KBD0", &[name(b"_HID", &eisa("PNP0303")), resources(&[ports, interrupt(1)])]))
    }
    for (k, w) in windows.iter().enumerate() {
        let n = [b'V', b'I', b'0' + k as u8 / 10, b'0' + k as u8 % 10];
        let memory = [&[0x86, 9, 0, 1], &w.at.to_le_bytes()[..], &w.size.to_le_bytes()].concat();
        d.extend(device(&n, &[name(b"_HID", &text("LNRO0005")), name(b"_UID", &[0x0a, k as u8]), name(b"_CCA", &[1]), resources(&[memory, interrupt(w.pin)])]));
    }
    let scope = package(&[0x10], &[&b"_SB_"[..], &d].concat());
    let off = name(b"_S5_", &package(&[0x12], &[4, 0x0a, OFF, 0, 0, 0]));
    [scope, off].concat()
}

fn table(n: &[u8; 4], revision: u8, body: &[u8]) -> Vec<u8> {
    let mut t = [&n[..], &(body.len() as u32 + 36).to_le_bytes(), &[revision, 0], b"SPHYRN", b"SPHYRNA ", &1u32.to_le_bytes(), b"SPHY", &1u32.to_le_bytes(), body].concat();
    t[9] = t.iter().fold(0u8, |s, b| s.wrapping_sub(*b));
    t
}

/// Write the tables from `at` on. The first is where the search begins. `screen`: there is a text screen with a keyboard.
pub fn write(ram: &Ram, at: u64, cpus: u8, windows: &[Window], screen: bool) {
    let mut next = at + 64;
    let mut put = |t: Vec<u8>| { let a = next; ram.write_bytes(a, &t); next = (a + t.len() as u64).next_multiple_of(64); a };
    let dsdt = put(table(b"DSDT", 2, &dsdt(windows, screen)));
    let mut f = vec![0u8; 276 - 36];
    let mut set = |at: usize, b: &[u8]| f[at - 36..at - 36 + b.len()].copy_from_slice(b);
    let register = |port: u16| { let mut r = vec![1, 8, 0, 1]; r.extend((port as u64).to_le_bytes()); r };
    set(40, &(dsdt as u32).to_le_bytes());
    set(109, &if screen { 2u16 } else { 4 }.to_le_bytes()); // a keyboard controller, or no VGA
    set(112, &(1u32 | 1 << 4 | 1 << 5 | 1 << 10 | 1 << 20).to_le_bytes()); // no fixed hardware
    set(116, &register(RESET));
    set(128, &[1]);
    set(131, &[3]);
    set(140, &dsdt.to_le_bytes());
    set(244, &register(SLEEP));
    set(256, &register(SLEEP + 1));
    let fadt = put(table(b"FACP", 6, &f));
    let mut m = [0xfee0_0000u32.to_le_bytes(), 0u32.to_le_bytes()].concat();
    for k in 0..cpus { m.extend([0, 8, k, k, 1, 0, 0, 0]) }
    m.extend([1, 12, 1, 0]);
    m.extend(0xfec0_0000u32.to_le_bytes());
    m.extend(0u32.to_le_bytes());
    let madt = put(table(b"APIC", 5, &m));
    let xsdt = put(table(b"XSDT", 1, &[fadt.to_le_bytes(), madt.to_le_bytes()].concat()));
    let mut r = [&b"RSD PTR "[..], &[0], b"SPHYRN", &[2], &0u32.to_le_bytes(), &36u32.to_le_bytes(), &xsdt.to_le_bytes(), &[0; 4]].concat();
    r[8] = r[..20].iter().fold(0u8, |s, b| s.wrapping_sub(*b));
    r[32] = r.iter().fold(0u8, |s, b| s.wrapping_sub(*b));
    ram.write_bytes(at, &r);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A length counts itself, and says in its first byte how long it is.
    #[test]
    fn lengths() {
        for n in 0..10_000 {
            let v = package_length(n);
            assert_eq!(v[0] as usize >> 6, v.len() - 1);
            let r = if v.len() == 1 { v[0] as usize & 63 } else { v[1..].iter().rev().fold(0, |r, b| r << 8 | *b as usize) << 4 | v[0] as usize & 15 };
            assert_eq!(r, n + v.len());
        }
    }

    #[test]
    fn names_as_numbers() { assert_eq!(eisa("PNP0501"), [0x0c, 0x41, 0xd0, 0x05, 0x01]) }

    /// Follow the tables as a kernel does. All bytes of each add up to zero.
    #[test]
    fn tables() {
        let ram = Ram::new(1).unwrap();
        let bytes = |at: u64, n: u64| (at..at + n).map(|a| ram.read::<u8>(a)).collect::<Vec<_>>();
        let sum = |b: &[u8]| b.iter().fold(0u8, |s, b| s.wrapping_add(*b));
        let table = |at: u64, name: &[u8]| {
            let b = bytes(at, ram.read::<u32>(at + 4) as u64);
            assert_eq!((&b[..4], sum(&b)), (name, 0));
            b
        };
        let long = |b: &[u8], at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
        write(&ram, 0xe0000, 3, &[Window { at: 0xd000_0000, size: 0x1000, pin: 5 }, Window { at: 0xd000_1000, size: 0x1000, pin: 6 }], true);
        let r = bytes(0xe0000, 36);
        assert_eq!((&r[..8], sum(&r[..20]), sum(&r)), (&b"RSD PTR "[..], 0, 0));
        let x = table(long(&r, 24), b"XSDT");
        assert_eq!(x.len(), 36 + 16);
        let f = table(long(&x, 36), b"FACP");
        assert_eq!((f.len(), f[131]), (276, 3));
        let d = table(long(&f, 140), b"DSDT");
        for n in [&b"COM1"[..], b"RTC0", b"KBD0", b"VI00", b"VI01", b"_S5_"] { assert_eq!(d.windows(4).filter(|w| *w == n).count(), 1) }
        let m = table(long(&x, 44), b"APIC");
        // Three processors and an I/O APIC.
        assert_eq!((m.len(), m[44], m[45], m[44 + 16 + 3], m[44 + 24]), (44 + 3 * 8 + 12, 0, 8, 2, 1));
    }
}
