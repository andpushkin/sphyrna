//! As much of UEFI as boot loaders need: they start from a disk image as on a real computer, and Linux after them.
//!
//! All services are here, outside of the guest. In the guest there are only tables with the addresses of a few instructions each,
//! which write their arguments down and tell this by a write to a port, or to an address on arm64. So it is the same for every engine.
//!
//! There is no display, no secure boot, and nothing is left when the kernel runs: it is told that there are no runtime services.
mod volume;

use crate::serial::Serial;
use crate::terminal::Front;
use sphyrna_mem::{End, Ram};
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{Error, Read, Result as Io};
use std::sync::Arc;
use std::time::{Duration, Instant};
use volume::{Entry, Fat, SECTOR};

/// The port that the instructions in the guest write to.
pub const PORT: u16 = 0x5e0;

#[derive(Clone)]
pub struct Disk { pub file: Arc<File>, pub sectors: u64, pub read_only: bool }

type Guid = [u8; 16];
const fn guid(a: u32, b: u16, c: u16, d: [u8; 8]) -> Guid {
    let (a, b, c) = (a.to_le_bytes(), b.to_le_bytes(), c.to_le_bytes());
    [a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]
}
const LOADED_IMAGE: Guid = guid(0x5b1b31a1, 0x9562, 0x11d2, [0x8e, 0x3f, 0, 0xa0, 0xc9, 0x69, 0x72, 0x3b]);
const DEVICE_PATH: Guid = guid(0x09576e91, 0x6d3f, 0x11d2, [0x8e, 0x39, 0, 0xa0, 0xc9, 0x69, 0x72, 0x3b]);
const LOADED_IMAGE_PATH: Guid = guid(0xbc62157e, 0x3e33, 0x4fec, [0x99, 0x20, 0x2d, 0x3b, 0x36, 0xd7, 0x50, 0xdf]);
const BLOCK_IO: Guid = guid(0x964e5b21, 0x6459, 0x11d2, [0x8e, 0x39, 0, 0xa0, 0xc9, 0x69, 0x72, 0x3b]);
const FILE_SYSTEM: Guid = guid(0x964e5b22, 0x6459, 0x11d2, [0x8e, 0x39, 0, 0xa0, 0xc9, 0x69, 0x72, 0x3b]);
const TEXT_OUT: Guid = guid(0x387477c2, 0x69c7, 0x11d2, [0x8e, 0x39, 0, 0xa0, 0xc9, 0x69, 0x72, 0x3b]);
const TEXT_IN: Guid = guid(0x387477c1, 0x69c7, 0x11d2, [0x8e, 0x39, 0, 0xa0, 0xc9, 0x69, 0x72, 0x3b]);
const RANDOM: Guid = guid(0x3152bca5, 0xeade, 0x433d, [0x86, 0x2e, 0xc0, 0x1c, 0xdc, 0x29, 0x1f, 0x44]);
const FILE_INFO: Guid = guid(0x09576e92, 0x6d3f, 0x11d2, [0x8e, 0x39, 0, 0xa0, 0xc9, 0x69, 0x72, 0x3b]);
const VOLUME_INFO: Guid = guid(0x09576e93, 0x6d3f, 0x11d2, [0x8e, 0x39, 0, 0xa0, 0xc9, 0x69, 0x72, 0x3b]);
const ACPI: Guid = guid(0x8868e871, 0xe4f1, 0x11d3, [0xbc, 0x22, 0, 0x80, 0xc7, 0x3c, 0x88, 0x81]);
const TREE: Guid = guid(0xb1b6_21d5, 0xf19c, 0x41a5, [0x83, 0x0b, 0xd9, 0x15, 0x2c, 0x69, 0xaa, 0xe0]);
const PROPERTIES: Guid = guid(0xeb66918a, 0x7eef, 0x402a, [0x84, 0x2e, 0x93, 0x1d, 0x21, 0xc3, 0x8a, 0xe9]);

const ERROR: u64 = 1 << 63;
const LOAD_ERROR: u64 = ERROR | 1;
const INVALID: u64 = ERROR | 2;
const UNSUPPORTED: u64 = ERROR | 3;
const TOO_SMALL: u64 = ERROR | 5;
const NOT_READY: u64 = ERROR | 6;
const DEVICE_ERROR: u64 = ERROR | 7;
const PROTECTED: u64 = ERROR | 8;
const NO_MEMORY: u64 = ERROR | 9;
const NOT_FOUND: u64 = ERROR | 14;
type Answer = std::result::Result<(), u64>;

/// Kinds of memory.
const RESERVED: u32 = 0;
const LOADER_CODE: u32 = 1;
const LOADER_DATA: u32 = 2;
const DATA: u32 = 4;
const FREE: u32 = 7;
const TABLES: u32 = 9;

/// What is where in the firmware's own memory, the last MiB.
const SIZE: u64 = 1 << 20;
const GDT: u64 = 0x6000;
const ARGUMENTS: u64 = 0x7000;
const CODE: u64 = 0x8000;
const CONFIGURATION: u64 = 0x9000;
const OBJECTS: u64 = 0xa000;
const STACK: u64 = 0x4_0000;
const STACK_END: u64 = 0x8_0000;
/// Page tables, one page for each GiB.
const TABLES_AT: u64 = 0x8_0000;

/// A kind of guest, and what the firmware has in it for that.
pub struct Guest {
    /// As Rust and `uname -m` call it.
    pub architecture: &'static str,
    /// Its name in the files of boot loaders, and its number in the head of programs.
    name: &'static str,
    number: u64,
    /// The instructions. They begin with `common`, which writes the arguments down, asks, and goes where the answer says.
    code: &'static [u8],
    /// `call` calls a program, `after` is where a program comes back to, and `back` returns.
    call: u64,
    after: u64,
    back: u64,
    /// What `call` has put on the stack of its caller.
    saved: u64,
}
/// The source is stubs_x86-64.s.
pub static X86: Guest = Guest { architecture: "x86_64", name: "x64", number: 0x8664, code: &[
    0x41, 0xba, 0, 0, 0, 0, 0x49, 0x89, 0x02, 0x49, 0x89, 0x4a, 0x08, 0x49, 0x89, 0x52, 0x10, 0x4d, 0x89, 0x42, 0x18, 0x4d, 0x89, 0x4a, 0x20, 0x49, 0x89, 0x62, 0x28,
    0xba, PORT as u8, (PORT >> 8) as u8, 0, 0, 0xef, 0x49, 0x8b, 0x42, 0x30, 0x49, 0x8b, 0x4a, 0x08, 0x49, 0x8b, 0x52, 0x10, 0x49, 0x8b, 0x62, 0x28, 0x41, 0xff, 0x62, 0x38,
    0x53, 0x55, 0x57, 0x56, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57, 0x48, 0x83, 0xec, 0x28, 0x41, 0xff, 0x52, 0x40,
    0x48, 0x83, 0xc4, 0x28, 0x41, 0x5f, 0x41, 0x5e, 0x41, 0x5d, 0x41, 0x5c, 0x5e, 0x5f, 0x5d, 0x5b, 0x48, 0x89, 0xc1, 0xb8, RETURNED as u8, 0, 0, 0, 0xeb, 0x9b,
    0xc3,
], call: 0x37, after: 0x4b, back: 0x65, saved: 8 * 8 + 0x28 };
/// The source is stubs_arm64.s.
pub static ARM: Guest = Guest { architecture: "aarch64", name: "aa64", number: 0xaa64, code: &bytes([
    0x58000891, 0xf9000230, 0xa9008620, 0xa9018e22, 0x910003ef, 0xf900162f, 0xa9049624, 0xa9059e26, 0x580007cf, 0xb90001f0, 0xf9401a20, 0xf940162f,
    0x910001ff, 0xf9401e2f, 0xd61f01e0, 0xa9b67bfd, 0xa90153f3, 0xa9025bf5, 0xa90363f7, 0xa9046bf9, 0xa90573fb, 0x6d0627e8, 0x6d072fea, 0x6d0837ec,
    0x6d093fee, 0xa9470e22, 0xd50b7b22, 0x91008042, 0xeb03005f, 0x54ffffa3, 0xd5033b9f, 0xd508751f, 0xd5033b9f, 0xd5033fdf, 0xa9408620, 0xf9402230,
    0xd63f0200, 0xa94153f3, 0xa9425bf5, 0xa94363f7, 0xa9446bf9, 0xa94573fb, 0x6d4627e8, 0x6d472fea, 0x6d4837ec, 0x6d493fee, 0xa8ca7bfd, 0x528012f0,
    0x17ffffd0, 0xd65f03c0, 0xd2801fe0, 0xd518a200, 0x58000280, 0xd5182000, 0x580002c0, 0xd5182040, 0xd2a00600, 0xd5181040, 0xd508871f, 0xd5033b9f,
    0xd5033fdf, 0x58000220, 0xd5181000, 0xd5033fdf, 0x58000140, 0x9100001f, 0x528012d0, 0x17ffffbd, 0x00000000, 0x00000000, 0x00000000, 0x00000000,
    0x00000000, 0x00000000, 0x00000000, 0x00000000, 0x0080351c, 0x00000001, 0x30d01985, 0x00000000,
]), call: 0x3c, after: 0x94, back: 0xc4, saved: 160 };
/// Where the machine begins on arm64, and what these instructions have to be told.
const ARM_START: u64 = 0xc8;
const ARM_NUMBERS: u64 = 0x110;
const fn bytes(w: [u32; 80]) -> [u8; 320] {
    let (mut b, mut k) = ([0; 320], 0);
    while k < 320 { b[k] = w[k / 4].to_le_bytes()[k % 4]; k += 1 }
    b
}

/// What the machine is, and where it is described: by ACPI tables, in 64 KiB that are theirs, or by a device tree and an address that asks the firmware.
#[derive(Clone, Copy)]
pub enum Platform { Pc { acpi: u64 }, Arm { tree: u64, door: u64, first: u64 } }
impl Platform { fn guest(&self) -> &'static Guest { match self { Platform::Pc { .. } => &X86, Platform::Arm { .. } => &ARM } } }

/// What kind of guest a disk image is for, if there is a boot loader on it.
pub fn guest(file: &File) -> Io<Option<&'static Guest>> {
    let file = Arc::new(file.try_clone()?);
    let sectors = file.metadata()?.len() / SECTOR;
    Ok([&X86, &ARM].into_iter().find(|g| volume::parts(&file, sectors).iter().any(|p| Fat::open(file.clone(), p).is_ok_and(|f| !loaders(&f, g).is_empty()))))
}
/// Boot loaders, that of an installed system first: the usual one only looks for it then, and starts the computer again.
fn loaders(f: &Fat, g: &Guest) -> Vec<String> {
    let usual = format!("\\EFI\\BOOT\\BOOT{}.EFI", g.name.to_uppercase());
    f.installed(g.name).into_iter().chain(f.find(&[], &usual).map(|_| usual)).collect()
}

// Services by number: those of the boot table, of the runtime table, then the functions of the protocols.
const RUNTIME: u32 = 64;
const OUT: u32 = 80;
const IN: u32 = 90;
const BLOCK: u32 = 94;
const VOLUME: u32 = 99;
const FILE: u32 = 100;
const RNG: u32 = 112;
const START: u32 = 150;
const RETURNED: u32 = 151;

struct Region { at: u64, pages: u64, kind: u32 }
struct Opened { volume: usize, path: Vec<Entry>, at: u64 }
#[derive(Default)]
struct Event { due: Option<Instant>, every: Option<Duration>, signaled: bool, key: bool, open: bool }
struct Running { handle: u64, stack: u64, exit: [u64; 2] }
/// A place on a disk: the disk, its first sector, and how many.
struct Blocks { disk: usize, start: u64, sectors: u64 }

pub struct Firmware {
    platform: Platform,
    guest: &'static Guest,
    ram: Arc<Ram>,
    disks: Vec<Disk>,
    base: u64,
    /// Where the next object goes, and the system table.
    next: u64,
    system: u64,
    memory: Vec<Region>,
    /// Changes with the map of memory.
    key: u64,
    handles: Vec<Vec<(Guid, u64)>>,
    tables: Vec<(Guid, u64)>,
    blocks: HashMap<u64, Blocks>,
    volumes: Vec<(u64, Fat)>,
    by_address: HashMap<u64, usize>,
    files: HashMap<u64, Opened>,
    /// What the object of an open file begins with.
    file_functions: Vec<u8>,
    events: Vec<Event>,
    variables: BTreeMap<(Vec<u16>, Guid), (u32, Vec<u8>)>,
    running: Vec<Running>,
    /// Where programs begin, by handle, and all of their memory.
    entries: HashMap<u64, (u64, u64, u64)>,
    /// Allocations and their pages.
    pools: HashMap<u64, u64>,
    over: Option<End>,
    /// Boot loaders to try, the next one first: a volume and a path.
    choices: std::vec::IntoIter<(usize, String)>,
    /// What Linux gets told in addition to what its boot loader says.
    more: String,
    /// A text screen and its lines, for a Linux that is not meant for a serial port.
    screen: Option<(Arc<Front>, usize)>,
    on_screen: bool,
    /// The interface of the kernel's image, once that is done.
    told: Vec<u64>,
    mode: u64,
    keys: std::collections::VecDeque<u8>,
    trace: bool,
}

/// The address of the first instruction, and for x86-64 those of the page tables and of the descriptors.
pub struct Begin { pub rip: u64, pub cr3: u64, pub gdt: u64 }

impl Firmware {
    pub fn new(ram: Arc<Ram>, disks: Vec<Disk>, platform: Platform, more: &str, screen: Option<(Arc<Front>, usize)>) -> Io<(Firmware, Begin)> {
        let base = ram.low().checked_sub(SIZE).filter(|b| *b >= 64 << 20).ok_or_else(|| Error::other("a whole image needs more memory"))?;
        let pages = |from: u64, to: u64, kind| Region { at: from, pages: (to - from) >> 12, kind };
        let mut memory = match platform {
            Platform::Pc { acpi } => vec![pages(0, 0x1000, RESERVED), pages(0x1000, 0xa_0000, FREE), pages(acpi, acpi + 0x1_0000, TABLES), pages(0x10_0000, base, FREE)],
            Platform::Arm { first, .. } => vec![pages(0, first, RESERVED), pages(first, base, FREE)],
        };
        memory.push(pages(base, base + SIZE, RESERVED));
        memory.extend(ram.pieces().into_iter().skip(1).map(|(at, len)| pages(at, at + len, FREE)));
        let guest = platform.guest();
        let mut f = Firmware {
            platform, guest,
            ram, disks, base, next: base + OBJECTS, system: 0, memory, key: 1, handles: vec![], tables: vec![], blocks: HashMap::new(), volumes: vec![], by_address: HashMap::new(),
            files: HashMap::new(), file_functions: vec![], events: vec![], variables: BTreeMap::new(), running: vec![], entries: HashMap::new(), pools: HashMap::new(), over: None, choices: vec![].into_iter(), more: more.to_string(), screen, on_screen: false, told: vec![], mode: 0,
            keys: Default::default(), trace: std::env::var_os("SPHYRNA_TRACE").is_some(),
        };
        f.ram.write_bytes(base + CODE, guest.code);
        f.describe();
        let mut choices = vec![];
        for d in 0..f.disks.len() { choices.extend(f.attach(d)) }
        if choices.is_empty() { return Err(Error::other("no disk has a boot loader for this kind of machine in an EFI system partition")) }
        f.choices = choices.into_iter();
        let begin = match platform { Platform::Pc { .. } => f.begin_x86(), Platform::Arm { door, .. } => f.begin_arm(door) };
        Ok((f, begin))
    }
    fn begin_x86(&mut self) -> Begin {
        let (base, tables) = (self.base, self.base + TABLES_AT);
        self.ram.write_bytes(base + CODE + 2, &((base + ARGUMENTS) as u32).to_le_bytes());
        for (k, d) in [0u64, 0, 0x00af_9b00_0000_ffff, 0x00cf_9300_0000_ffff].into_iter().enumerate() { self.ram.write(base + GDT + 8 * k as u64, d) }
        self.ram.write(tables, tables + 0x1003);
        for g in 0..self.ram.size().div_ceil(1 << 30).max(4) {
            self.ram.write(tables + 0x1000 + 8 * g, tables + 0x2003 + 0x1000 * g);
            for k in 0..512 { self.ram.write(tables + 0x2000 + 0x1000 * g + 8 * k, g << 30 | k << 21 | 0x83) }
        }
        // The first step: a stack, and the question what to start.
        let first = self.object(&[&[0xbc][..], &((base + STACK_END - 8) as u32).to_le_bytes(), &[0xb8], &START.to_le_bytes(), &[0xe9, 0, 0, 0, 0]].concat());
        self.ram.write_bytes(first + 11, &((base + CODE) as u32).wrapping_sub(first as u32 + 15).to_le_bytes());
        Begin { rip: first, cr3: base + TABLES_AT, gdt: base + GDT }
    }

    fn begin_arm(&mut self, door: u64) -> Begin {
        let (code, tables) = (self.base + CODE, self.base + TABLES_AT);
        for (k, v) in [self.base + ARGUMENTS, door, tables, self.base + STACK_END].into_iter().enumerate() { self.ram.write(code + ARM_NUMBERS + 8 * k as u64, v) }
        // Pieces of 1 GiB. The fourth has the devices, which are neither kept in a cache nor run.
        for g in 0..64u64 { self.ram.write(tables + 8 * g, g << 30 | 0x401 | if g == 3 { 1 << 2 | 3 << 53 } else { 3 << 8 }) }
        Begin { rip: code + ARM_START, cr3: 0, gdt: 0 }
    }

    // Memory of the guest, at any address.
    /// Much at once only if all of it is there.
    fn bytes(&self, at: u64, n: u64) -> Vec<u8> { (0..if n > 4096 && self.ram.host(at, n).is_none() { 0 } else { n }).map(|k| self.ram.read(at.wrapping_add(k))).collect() }
    fn long(&self, at: u64) -> u64 { u64::from_le_bytes(self.bytes(at, 8).try_into().unwrap()) }
    fn word(&self, at: u64) -> u32 { u32::from_le_bytes(self.bytes(at, 4).try_into().unwrap()) }
    fn half(&self, at: u64) -> u16 { u16::from_le_bytes(self.bytes(at, 2).try_into().unwrap()) }
    fn guid(&self, at: u64) -> Guid { self.bytes(at, 16).try_into().unwrap() }
    fn put(&self, at: u64, b: &[u8]) { if at != 0 { self.ram.write_bytes(at, b) } }
    fn put64(&self, at: u64, v: u64) { self.put(at, &v.to_le_bytes()) }
    /// Text in UTF-16, up to its end or that of memory.
    fn text(&self, at: u64) -> Vec<u16> { (0..1 << 16).map(|k| self.half(at.wrapping_add(2 * k))).take_while(|c| *c != 0 && *c != 0xffff).collect() }
    /// On x86-64 the first four are in registers, and there is a place for them on the stack too. On arm64 it is eight, and none.
    fn argument(&self, n: u64) -> u64 {
        let a = self.base + ARGUMENTS;
        let stack = || self.ram.read::<u64>(a + 40);
        match (self.platform, n) {
            (_, 0..4) => self.ram.read(a + 8 + 8 * n),
            (Platform::Pc { .. }, _) => self.long(stack().wrapping_add(8 + 8 * n)),
            (_, 4..8) => self.ram.read(a + 72 + 8 * (n - 4)),
            _ => self.long(stack().wrapping_add(8 * (n - 8))),
        }
    }

    /// Puts something into the firmware's memory for good, and says where.
    fn object(&mut self, b: &[u8]) -> u64 {
        let at = self.next;
        self.next = (at + b.len() as u64).next_multiple_of(16);
        assert!(self.next <= self.base + STACK, "the firmware's memory is full");
        self.ram.write_bytes(at, b);
        at
    }
    /// The addresses of `n` functions with these numbers.
    fn functions(&mut self, first: u32, n: u32) -> Vec<u8> {
        let common = (self.base + CODE) as u32;
        (first..first + n).flat_map(|k| {
            let at = if let Platform::Arm { .. } = self.platform {
                // mov w16, k; b common
                let at = self.object(&(0x5280_0010 | k << 5).to_le_bytes().repeat(2));
                self.ram.write(at + 4, 0x1400_0000 | common.wrapping_sub(at as u32 + 4) >> 2 & 0x3ff_ffff);
                at
            } else {
                // mov eax, k; jmp common
                let at = self.object(&[&[0xb8][..], &k.to_le_bytes(), &[0xe9, 0, 0, 0, 0]].concat());
                self.ram.write_bytes(at + 6, &common.wrapping_sub(at as u32 + 10).to_le_bytes());
                at
            };
            at.to_le_bytes()
        }).collect()
    }
    fn handle(&mut self, protocols: Vec<(Guid, u64)>) -> u64 { self.handles.push(protocols); self.handles.len() as u64 * 16 }
    fn of(&mut self, handle: u64) -> std::result::Result<&mut Vec<(Guid, u64)>, u64> {
        if handle % 16 != 0 { return Err(INVALID) }
        (handle / 16).checked_sub(1).and_then(|k| self.handles.get_mut(k as usize)).filter(|h| !h.is_empty()).ok_or(INVALID)
    }
    fn interface(&mut self, handle: u64, g: &Guid) -> Option<u64> { self.of(handle).ok()?.iter().find(|p| p.0 == *g).map(|p| p.1) }

    /// The tables that every program gets.
    fn describe(&mut self) {
        let head = |sign: &[u8; 8], len: u32| [&sign[..], &0x2_0046u32.to_le_bytes(), &len.to_le_bytes(), &[0; 8]].concat();
        let sum = |mut t: Vec<u8>| { let c = crc32(&t); t[16..20].copy_from_slice(&c.to_le_bytes()); t };
        let f = self.functions(0, 44);
        let boot = self.object(&sum([head(b"BOOTSERV", 24 + 44 * 8), f].concat()));
        let f = self.functions(RUNTIME, 14);
        let runtime = self.object(&sum([head(b"RUNTSERV", 24 + 14 * 8), f].concat()));
        // One mode, 80 x 24: the mode, attributes, the cursor's column and row, and whether it is shown.
        self.mode = self.object(&[1, 0, 7, 0, 0, 1].into_iter().flat_map(i32::to_le_bytes).collect::<Vec<_>>());
        let f = self.functions(OUT, 9);
        let out = self.object(&[f, self.mode.to_le_bytes().to_vec()].concat());
        self.events.push(Event { key: true, open: true, ..Event::default() });
        let f = self.functions(IN, 2);
        let keys = self.object(&[f, 1u64.to_le_bytes().to_vec()].concat());
        let f = self.functions(RNG, 2);
        let random = self.object(&f);
        self.handle(vec![(RANDOM, random)]);
        let path = self.object(&[vendor(0xffff), END.to_vec()].concat());
        let console = self.handle(vec![(TEXT_IN, keys), (TEXT_OUT, out), (DEVICE_PATH, path)]);
        let name = self.object(&wide("sphyrna"));
        // That it has no runtime services.
        let properties = self.object(&[1, 0, 8, 0, 0, 0, 0, 0]);
        let fields = [name, 1, console, keys, console, out, console, out, runtime, boot, 0, self.base + CONFIGURATION];
        self.system = self.object(&sum([head(b"IBI SYST", 120), fields.into_iter().flat_map(u64::to_le_bytes).collect()].concat()));
        self.tables = vec![match self.platform { Platform::Pc { acpi } => (ACPI, acpi), Platform::Arm { tree, .. } => (TREE, tree) }, (PROPERTIES, properties)];
        self.configure();
    }
    fn configure(&self) {
        for (k, (g, t)) in self.tables.iter().enumerate() { let at = self.base + CONFIGURATION + 24 * k as u64; self.put(at, g); self.put64(at + 16, *t) }
        self.put64(self.system + 104, self.tables.len() as u64)
    }

    /// Makes a disk and its EFI system partitions known. Says what could be started from there.
    fn attach(&mut self, n: usize) -> Vec<(usize, String)> {
        let d = self.disks[n].clone();
        let add = |f: &mut Firmware, start: u64, sectors: u64, path: Vec<u8>, more: Vec<(Guid, u64)>, part: bool| {
            let media = f.object(&[&1u32.to_le_bytes()[..], &[0, 1, part as u8, d.read_only as u8, 0, 0, 0, 0], &(SECTOR as u32).to_le_bytes(), &[0; 8], &(sectors - 1).to_le_bytes()].concat());
            let functions = f.functions(BLOCK, 4);
            let io = f.object(&[&0x1_0000u64.to_le_bytes()[..], &media.to_le_bytes(), &functions].concat());
            f.blocks.insert(io, Blocks { disk: n, start, sectors });
            let path = f.object(&path);
            f.handle([vec![(DEVICE_PATH, path), (BLOCK_IO, io)], more].concat())
        };
        if d.sectors == 0 { return vec![] }
        add(self, 0, d.sectors, [vendor(n as u16), END.to_vec()].concat(), vec![], false);
        let mut choices = vec![];
        for p in volume::parts(&d.file, d.sectors) {
            let Ok(fat) = Fat::open(d.file.clone(), &p) else { continue };
            let drive = [&[4u8, 1, 42, 0][..], &p.number.to_le_bytes(), &p.start.to_le_bytes(), &p.sectors.to_le_bytes(), &p.id, &[1 + p.gpt as u8, 1 + p.gpt as u8]].concat();
            let open = self.functions(VOLUME, 1);
            let system = self.object(&[&0x1_0000u64.to_le_bytes()[..], &open].concat());
            let h = add(self, p.start, p.sectors, [vendor(n as u16), drive, END.to_vec()].concat(), vec![(FILE_SYSTEM, system)], true);
            let v = self.volumes.len();
            self.by_address.insert(system, v);
            choices.extend(loaders(&fat, self.guest).into_iter().map(|c| (v, c)));
            self.volumes.push((h, fat));
        }
        choices
    }

    // Memory.
    /// Changes the kind of some pages that are all of a kind that `from` accepts.
    fn claim(&mut self, at: u64, pages: u64, kind: u32, from: impl Fn(u32) -> bool) -> Answer {
        let k = self.memory.iter().position(|r| r.at <= at && at < r.at + (r.pages << 12)).ok_or(NOT_FOUND)?;
        let r = &self.memory[k];
        let (start, all, was) = (r.at, r.pages, r.kind);
        let before = (at - start) >> 12;
        if at & 0xfff != 0 || pages == 0 || !from(was) || all - before < pages { return Err(NOT_FOUND) }
        let parts = [(start, before, was), (at, pages, kind), (at + (pages << 12), all - before - pages, was)];
        self.memory.splice(k..=k, parts.into_iter().filter(|p| p.1 > 0).map(|(at, pages, kind)| Region { at, pages, kind }));
        self.memory.dedup_by(|b, a| { let one = a.kind == b.kind && a.at + (a.pages << 12) == b.at; if one { a.pages += b.pages } one });
        self.key += 1;
        Ok(())
    }
    /// The highest free pages that end at or before `limit`, and below 4 GiB, where every program can use them.
    fn pages(&mut self, pages: u64, kind: u32, limit: u64) -> std::result::Result<u64, u64> {
        let size = pages.checked_mul(4096).filter(|s| *s > 0 && *s <= self.ram.size()).ok_or(NO_MEMORY)?;
        let at = self.memory.iter().rev().filter(|r| r.kind == FREE).find_map(|r| {
            let end = (r.at + (r.pages << 12)).min(limit & !0xfff).min(1 << 32);
            end.checked_sub(size).filter(|a| *a >= r.at)
        }).ok_or(NO_MEMORY)?;
        self.claim(at, pages, kind, |k| k == FREE)?;
        Ok(at)
    }

    // Programs.
    /// Puts a program (PE32+ for x86-64) into memory and makes the handle of its image.
    fn load(&mut self, b: &[u8], parent: u64, device: u64, path: u64) -> std::result::Result<u64, u64> {
        let get = |at: usize, n: usize| b.get(at..at.checked_add(n)?).map(|b| b.iter().rev().fold(0u64, |v, x| v << 8 | *x as u64));
        let image = || -> Option<_> {
            let pe = get(0x3c, 4)? as usize;
            let (sections, optional) = (get(pe + 6, 2)? as usize, get(pe + 20, 2)? as usize);
            let good = b.get(..2)? == b"MZ" && b.get(pe..pe + 4)? == b"PE\0\0" && get(pe + 4, 2)? == self.guest.number && get(pe + 24, 2)? == 0x20b;
            let field = |at, n| get(pe + 24 + at, n);
            let relocations = if field(108, 4)? > 5 { (field(152, 4)?, field(156, 4)?) } else { (0, 0) };
            let table = (0..sections).map(|k| { let s = pe + 24 + optional + 40 * k; Some([get(s + 8, 4)?, get(s + 12, 4)?, get(s + 16, 4)?, get(s + 20, 4)?]) }).collect::<Option<Vec<_>>>()?;
            good.then_some((field(16, 4)?, field(24, 8)?, field(56, 4)?, field(60, 4)?, relocations, table))
        };
        let (entry, wanted, size, headers, relocations, sections) = image().ok_or(UNSUPPORTED)?;
        let size = size.next_multiple_of(4096);
        let at = self.pages(size >> 12, LOADER_CODE, u64::MAX)?;
        self.ram.fill(at, size, 0, 1);
        self.ram.write_bytes(at, &b[..b.len().min(headers.min(size) as usize)]);
        for [virt, to, raw, from] in sections {
            let n = raw.min(if virt == 0 { raw } else { virt });
            let Some(s) = b.get(from as usize..(from + n) as usize).filter(|_| to + n <= size) else { return Err(LOAD_ERROR) };
            self.ram.write_bytes(at + to, s);
        }
        let (mut r, end) = (relocations.0, relocations.0 + relocations.1);
        while r + 8 <= end.min(size) {
            let (page, len) = (self.word(at + r) as u64, self.word(at + r + 4) as u64);
            if len < 8 { break }
            for k in 0..(len - 8) / 2 {
                let e = self.half(at + r + 8 + 2 * k) as u64;
                let to = page + (e & 0xfff);
                if e >> 12 == 10 && to + 8 <= size { self.put64(at + to, self.long(at + to).wrapping_add(at.wrapping_sub(wanted))) }
            }
            r += len
        }
        let info = [0x1000, parent, self.system, device, path, 0, 0, 0, at, size, LOADER_CODE as u64 | 2 << 32, 0];
        let interface = self.pool(96)?;
        for (k, v) in info.into_iter().enumerate() { self.put64(interface + 8 * k as u64, v) }
        let h = self.handle(vec![(LOADED_IMAGE, interface)]);
        if path != 0 { self.of(h)?.push((LOADED_IMAGE_PATH, path)) }
        self.entries.insert(h, (at + entry, at, at + size));
        Ok(h)
    }
    fn pool(&mut self, n: u64) -> std::result::Result<u64, u64> {
        let pages = n.max(1).div_ceil(4096);
        let at = self.pages(pages, DATA, u64::MAX)?;
        self.pools.insert(at, pages);
        Ok(at)
    }

    /// A program asked for something: does it, and says whether the machine is to stop.
    pub fn ask(&mut self, serial: &mut Serial) -> Option<End> {
        let a = self.base + ARGUMENTS;
        let n = self.ram.read::<u64>(a) as u32;
        self.ram.write(a + 56, self.base + CODE + self.guest.back);
        let r = self.serve(n, serial);
        if self.trace { eprintln!("uefi {n} {:x?} = {r:x?}\r", [0, 1, 2, 3].map(|k| self.argument(k))) }
        // What a program comes back with is in place already.
        self.ram.write(a + 48, r.err().unwrap_or(0));
        self.over
    }

    fn serve(&mut self, n: u32, serial: &mut Serial) -> Answer {
        let a = [0, 1, 2, 3].map(|k| self.argument(k));
        match n {
            // RaiseTPL gives the old level, that of applications. Nothing ever interrupts a program.
            0 => Err(4),
            1 => Ok(()),
            2 => {
                let wanted = self.long(a[3]);
                let at = match a[0] as u32 {
                    0 => self.pages(a[2], a[1] as u32, u64::MAX)?,
                    1 => self.pages(a[2], a[1] as u32, wanted.saturating_add(1))?,
                    2 => { self.claim(wanted, a[2], a[1] as u32, |k| k == FREE)?; wanted }
                    _ => return Err(INVALID),
                };
                self.put64(a[3], at);
                Ok(())
            }
            3 => self.claim(a[0], a[1], FREE, |k| k != FREE && k != RESERVED && k != TABLES),
            4 => self.map(a),
            5 => {
                let pages = a[1].max(1).div_ceil(4096);
                let at = self.pages(pages, a[0] as u32, u64::MAX)?;
                self.pools.insert(at, pages);
                self.put64(a[2], at);
                Ok(())
            }
            6 => { let n = self.pools.remove(&a[0]).ok_or(INVALID)?; self.claim(a[0], n, FREE, |k| k != FREE) }
            7 | 43 => {
                self.events.push(Event { open: true, ..Event::default() });
                self.put64(self.argument(if n == 7 { 4 } else { 5 }), self.events.len() as u64);
                Ok(())
            }
            8 => {
                let t = Duration::from_nanos(a[2].saturating_mul(100));
                let e = self.event(a[0])?;
                (e.due, e.every, e.signaled) = match a[1] as u32 {
                    0 => (None, None, e.signaled),
                    k => (Instant::now().checked_add(t), (k == 1).then_some(t.max(Duration::from_millis(1))), false),
                };
                Ok(())
            }
            9 => {
                let all: Vec<u64> = (0..a[0].min(64)).map(|k| self.long(a[1].wrapping_add(8 * k))).collect();
                if all.is_empty() { return Err(INVALID) }
                serial.flush();
                loop {
                    for (k, e) in all.iter().enumerate() { if self.check(*e, serial)? { self.put64(a[2], k as u64); return Ok(()) } }
                    std::thread::sleep(Duration::from_millis(2))
                }
            }
            10 => { self.event(a[0])?.signaled = true; Ok(()) }
            11 => { *self.event(a[0])? = Event::default(); Ok(()) }
            12 => if self.check(a[0], serial)? { Ok(()) } else { Err(NOT_READY) },
            13 => { let g = self.guid(a[1]); self.install(a[0], vec![(g, a[3])]) }
            14 => { let g = self.guid(a[1]); self.of(a[0])?.iter_mut().find(|p| **p == (g, a[2])).ok_or(NOT_FOUND)?.1 = a[3]; Ok(()) }
            15 => { let g = self.guid(a[1]); self.uninstall(a[0], &[(g, a[2])]) }
            16 | 32 => {
                let g = self.guid(a[1]);
                self.of(a[0])?;
                // Only asked whether it is there, and there is no place for the answer.
                let test = n == 32 && self.argument(5) as u32 == 4;
                let i = self.interface(a[0], &g);
                if !test { self.put64(a[2], i.unwrap_or(0)) }
                let i = i.ok_or(UNSUPPORTED)?;
                if g == LOADED_IMAGE { let own = self.running.last().is_some_and(|r| r.handle == a[0]); self.tell(i, own) }
                Ok(())
            }
            19 => {
                let all = self.search(a[0] as u32, a[1])?;
                let (room, n) = (self.long(a[3]), 8 * all.len() as u64);
                self.put64(a[3], n);
                if room < n { return Err(TOO_SMALL) }
                let to = self.argument(4);
                for (k, h) in all.into_iter().enumerate() { self.put64(to + 8 * k as u64, h) }
                Ok(())
            }
            20 => {
                let g = self.guid(a[0]);
                let (h, rest) = self.locate(&g, self.long(a[1])).ok_or(NOT_FOUND)?;
                self.put64(a[1], rest);
                self.put64(a[2], h);
                Ok(())
            }
            21 => {
                let g = self.guid(a[0]);
                let known = self.tables.iter().position(|t| t.0 == g);
                match (known, a[1]) {
                    (None, 0) => return Err(NOT_FOUND),
                    (Some(k), 0) => { self.tables.remove(k); }
                    (Some(k), t) => self.tables[k].1 = t,
                    (None, _) if self.tables.len() >= 100 => return Err(NO_MEMORY),
                    (None, t) => self.tables.push((g, t)),
                }
                self.configure();
                Ok(())
            }
            22 => {
                let (path, from, size) = (a[2], a[3], self.argument(4));
                let found = (path != 0).then(|| self.locate(&FILE_SYSTEM, path)).flatten();
                let b = if from != 0 { self.bytes(from, size) } else {
                    let (h, rest) = found.ok_or(NOT_FOUND)?;
                    let v = self.volumes.iter().position(|v| v.0 == h).ok_or(NOT_FOUND)?;
                    self.whole(v, &self.names(rest))?
                };
                let (device, rest) = found.unwrap_or((0, path));
                // The program may outlive the path.
                let rest = if rest == 0 { 0 } else { let p = self.path(rest); let at = self.pool(p.len() as u64)?; self.put(at, &p); at };
                let h = self.load(&b, a[1], device, rest)?;
                self.put64(self.argument(5), h);
                Ok(())
            }
            23 => self.run(a[0], [a[1], a[2]]),
            24 => {
                let r = self.running.last().filter(|r| r.handle == a[0]).ok_or(INVALID)?;
                let (stack, exit) = (r.stack, r.exit);
                for (to, v) in exit.into_iter().zip([a[2], a[3]]) { self.put64(to, v) }
                let s = self.base + ARGUMENTS;
                self.ram.write(s + 40, stack - self.guest.saved);
                self.ram.write(s + 56, self.base + CODE + self.guest.after);
                if a[1] == 0 { Ok(()) } else { Err(a[1]) }
            }
            25 => { self.entries.remove(&a[0]).ok_or(INVALID)?; self.of(a[0])?.clear(); Ok(()) }
            26 => {
                if a[1] != self.key { return Err(INVALID) }
                serial.flush();
                self.text_screen();
                Ok(())
            }
            27 => { self.key += 1; self.put64(a[0], self.key); Ok(()) }
            28 => { serial.flush(); std::thread::sleep(Duration::from_micros(a[0].min(60_000_000))); Ok(()) }
            // No watchdog, no drivers to connect, and no account of who uses what.
            29..=31 | 33 => Ok(()),
            35 => {
                let all: Vec<Guid> = self.of(a[0])?.iter().map(|p| p.0).collect();
                let list = self.pool(24 * all.len() as u64)?;
                for (k, g) in all.iter().enumerate() {
                    let at = list + 8 * all.len() as u64 + 16 * k as u64;
                    self.put(at, g);
                    self.put64(list + 8 * k as u64, at)
                }
                self.put64(a[1], list);
                self.put64(a[2], all.len() as u64);
                Ok(())
            }
            36 => {
                let all = self.search(a[0] as u32, a[1])?;
                let list = self.pool(8 * all.len() as u64)?;
                for (k, h) in all.iter().enumerate() { self.put64(list + 8 * k as u64, *h) }
                self.put64(a[3], all.len() as u64);
                self.put64(self.argument(4), list);
                Ok(())
            }
            37 => {
                let g = self.guid(a[0]);
                let i = self.handles.iter().flatten().find(|p| p.0 == g).map(|p| p.1);
                self.put64(a[2], i.unwrap_or(0));
                i.map(|_| ()).ok_or(NOT_FOUND)
            }
            38 | 39 => {
                // Pairs up to a zero.
                let pairs = (0..64).map(|k| (self.argument(1 + 2 * k), 2 + 2 * k)).take_while(|p| p.0 != 0).map(|(g, i)| (self.guid(g), self.argument(i))).collect::<Vec<_>>();
                if n == 38 { self.install(a[0], pairs) } else { self.uninstall(a[0], &pairs) }
            }
            40 => { let c = crc32(&self.bytes(a[0], a[1])); self.put(a[2], &c.to_le_bytes()); Ok(()) }
            41 => { if !self.ram.copy(a[1], a[0], a[2], 1) { let b = self.bytes(a[1], a[2]); self.put(a[0], &b) } Ok(()) }
            42 => { self.ram.fill(a[0], a[1], a[2], 1); Ok(()) }
            RUNTIME => {
                let t = crate::seconds();
                let get = |n| { let b = crate::pc::calendar(n, t); (b >> 4) * 10 + (b & 15) };
                let year = get(0x32) as u16 * 100 + get(9) as u16;
                // No time zone is known.
                self.put(a[0], &[&year.to_le_bytes()[..], &[get(8), get(7), get(4), get(2), get(0), 0, 0, 0, 0, 0, 0xff, 7, 0, 0]].concat());
                Ok(())
            }
            // RUNTIME + 6 to + 8: variables, which last as long as the machine.
            70 => {
                let (attributes, b) = self.variables.get(&(self.text(a[0]), self.guid(a[1]))).ok_or(NOT_FOUND)?;
                let room = self.long(a[3]);
                self.put(a[2], &attributes.to_le_bytes());
                self.put64(a[3], b.len() as u64);
                if room < b.len() as u64 { return Err(TOO_SMALL) }
                self.put(self.argument(4), b);
                Ok(())
            }
            71 => {
                let last = (self.text(a[1]), self.guid(a[2]));
                use std::ops::Bound::{Excluded, Included, Unbounded};
                let from = if last.0.is_empty() { Included((vec![], [0; 16])) } else { Excluded(last) };
                let ((name, g), _) = self.variables.range((from, Unbounded)).next().ok_or(NOT_FOUND)?;
                let (room, n) = (self.long(a[0]), 2 * name.len() as u64 + 2);
                self.put64(a[0], n);
                if room < n { return Err(TOO_SMALL) }
                self.put(a[1], &name.iter().chain(&[0]).flat_map(|c| c.to_le_bytes()).collect::<Vec<_>>());
                self.put(a[2], g);
                Ok(())
            }
            72 => {
                let k = (self.text(a[0]), self.guid(a[1]));
                let b = self.bytes(self.argument(4), a[3].min(1 << 20));
                if k.0.is_empty() { return Err(INVALID) }
                // The bit for "add to what is there".
                let add = a[2] & 0x40 != 0;
                if b.is_empty() && !add { return self.variables.remove(&k).map(|_| ()).ok_or(NOT_FOUND) }
                let v = self.variables.entry(k).or_default();
                v.0 = a[2] as u32 & !0x40;
                if !add { v.1.clear() }
                v.1.extend(b);
                Ok(())
            }
            74 => { serial.flush(); self.over = Some(if a[0] as u32 == 2 { End::Off } else { End::Reset }); Ok(()) }
            // How much room for variables there is: always the same.
            77 => { for (k, v) in [1u64 << 20, 1 << 20, 1 << 16].into_iter().enumerate() { self.put64(a[k + 1], v) } Ok(()) }
            OUT..BLOCK => self.terminal(n, a, serial),
            // A block device's Reset, ReadBlocks, WriteBlocks and FlushBlocks.
            BLOCK..VOLUME => {
                let b = self.blocks.get(&a[0]).ok_or(INVALID)?;
                let (at, len, to) = (a[2], a[3], self.argument(4));
                let (disk, write) = (&self.disks[b.disk], n == BLOCK + 2);
                if n == BLOCK || n == BLOCK + 3 { return Ok(()) }
                if write && disk.read_only { return Err(PROTECTED) }
                if len % SECTOR != 0 { return Err(ERROR | 4) }
                if at.checked_add(len / SECTOR).is_none_or(|e| e > b.sectors) { return Err(INVALID) }
                transfer(&self.ram, &disk.file, &[((b.start + at) * SECTOR, len)], to, write).map(|_| ())
            }
            VOLUME => {
                let v = *self.by_address.get(&a[0]).ok_or(INVALID)?;
                let root = vec![self.volumes[v].1.root()];
                let at = self.opened(Opened { volume: v, path: root, at: 0 })?;
                self.put64(a[1], at);
                Ok(())
            }
            FILE..RNG => self.file(n - FILE, a),
            RNG => {
                let room = self.long(a[1]);
                self.put64(a[1], 16);
                if room < 16 { return Err(TOO_SMALL) }
                self.put(a[2], &guid(0xe431_76d7, 0xb6e8, 0x4827, [0xb7, 0x84, 0x7f, 0xfd, 0xc4, 0xb6, 0x85, 0x61]));
                Ok(())
            }
            113 => {
                let mut b = vec![0; a[2].min(1 << 20) as usize];
                File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).map_err(|_| DEVICE_ERROR)?;
                self.put(a[3], &b);
                Ok(())
            }
            START => self.start(serial),
            RETURNED => {
                self.running.pop().ok_or(INVALID)?;
                if self.running.is_empty() {
                    serial.print(format!("The boot loader ended with {:#x}.\r\n", a[0]).as_bytes());
                    return self.start(serial)
                }
                if a[0] == 0 { Ok(()) } else { Err(a[0]) }
            }
            _ => Err(UNSUPPORTED),
        }
    }

    /// Starts the next boot loader.
    fn start(&mut self, serial: &mut Serial) -> Answer {
        // The stack as the first step had it, wherever this was called from.
        self.ram.write(self.base + ARGUMENTS + 40, self.base + STACK_END - 8);
        while let Some((v, name)) = self.choices.next() {
            let h = self.whole(v, &name).and_then(|b| {
                let text = wide(&name);
                let node = [&[4, 4][..], &(text.len() as u16 + 4).to_le_bytes(), &text, &END].concat();
                let path = self.object(&node);
                self.load(&b, 0, self.volumes[v].0, path)
            });
            match h {
                Ok(h) => return self.run(h, [0; 2]),
                Err(e) => serial.print(format!("{name} cannot be started ({e:#x}).\r\n").as_bytes()),
            }
        }
        serial.print(b"No boot loader is left to start.\r\n");
        self.over = Some(End::Off);
        Ok(())
    }
    /// Makes the instructions call a program.
    fn run(&mut self, h: u64, exit: [u64; 2]) -> Answer {
        let (entry, from, to) = *self.entries.get(&h).ok_or(INVALID)?;
        let a = self.base + ARGUMENTS;
        self.running.push(Running { handle: h, stack: self.ram.read(a + 40), exit });
        for (k, v) in [(8, h), (16, self.system), (56, self.base + CODE + self.guest.call), (64, entry), (112, from), (120, to)] { self.ram.write(a + k, v) }
        Ok(())
    }
    /// Whether an image is a kernel, which may be one that unpacks itself.
    fn is_linux(&self, image: u64) -> bool {
        match self.platform {
            Platform::Pc { .. } => &self.bytes(image + 0x202, 4) == b"HdrS",
            Platform::Arm { .. } => &self.bytes(image + 56, 4) == b"ARM\x64" || &self.bytes(image + 4, 4) == b"zimg" || self.wraps_linux(image),
        }
    }
    /// Whether an image is a program with a kernel inside, as Ubuntu's are, which hands its command line on to it.
    fn wraps_linux(&self, image: u64) -> bool {
        let pe = image.wrapping_add(self.word(image.wrapping_add(0x3c)) as u64);
        if self.bytes(image, 2) != b"MZ" || self.bytes(pe, 4) != b"PE\0\0" { return false }
        let first = pe.wrapping_add(24 + self.half(pe.wrapping_add(20)) as u64);
        (0..self.half(pe.wrapping_add(6)) as u64).any(|k| self.bytes(first.wrapping_add(40 * k), 8) == b".linux\0\0")
    }
    /// Linux asks for its image when it starts: that is the time to add to its command line.
    /// `own`: the one who asks is this image for sure, and not a boot loader that has yet to set the command line.
    fn tell(&mut self, i: u64, own: bool) {
        let (len, from, image) = (self.word(i + 48) as u64, self.long(i + 56), self.long(i + 64));
        if self.more.is_empty() || from == 0 && !own || self.told.contains(&i) || !self.is_linux(image) { return }
        self.told.push(i);
        let old: Vec<u16> = (0..if from == 0 { 0 } else { len / 2 }).map(|k| self.half(from + 2 * k)).take_while(|c| *c != 0).collect();
        let old = String::from_utf16_lossy(&old);
        // An image that says nothing of a serial port is for a screen. What the kernel says goes to both, so that it is not lost without one.
        self.on_screen = self.screen.is_some() && !old.split_whitespace().any(|w| w.starts_with("console=ttyS"));
        let consoles = if self.on_screen && !old.contains("console=") { "console=ttyS0 console=tty0 " } else { "" };
        let new = wide(&add_words(&old, &format!("{consoles}{}", self.more)));
        let Ok(at) = self.pool(new.len() as u64) else { return };
        self.put(at, &new);
        self.put(i + 48, &(new.len() as u32).to_le_bytes());
        self.put64(i + 56, at)
    }

    /// Tells a Linux that is about to start of the text screen. UEFI knows graphics only, so there is no other way than to
    /// write it where a BIOS would have: into the parameters that the kernel has made for itself.
    fn text_screen(&self) {
        let Some((front, lines)) = self.screen.as_ref().filter(|_| self.on_screen) else { return };
        for at in self.memory.iter().filter(|r| r.kind == LOADER_CODE || r.kind == LOADER_DATA).flat_map(|r| (0..r.pages).map(|k| r.at + 4096 * k)) {
            // It has just noted there where it found the firmware's tables, and before that its command line.
            let parameters = self.ram.read::<u32>(at + 0x1c0) == u32::from_le_bytes(*b"EL64") && self.ram.read::<u32>(at + 0x228) != 0;
            // Mode 3 with 80 columns, VGA, and characters of 16 lines.
            if !parameters || self.ram.read::<u8>(at + 15) != 0 { continue }
            for (k, v) in [(6, 3), (7, 80), (14, *lines as u8), (15, 1), (16, 16)] { self.ram.write(at + k, v) }
            for k in 0..0x4000u64 { self.ram.write(0xb_8000 + 2 * k, 0x0720u16) }
            front.want_screen()
        }
    }

    fn map(&mut self, a: [u64; 4]) -> Answer {
        let (room, n) = (self.long(a[0]), 48 * self.memory.len() as u64);
        self.put64(a[0], n);
        self.put64(a[3], 48);
        self.put(self.argument(4), &1u32.to_le_bytes());
        if room < n { return Err(TOO_SMALL) }
        for (k, r) in self.memory.iter().enumerate() {
            let at = a[1].wrapping_add(48 * k as u64);
            for (o, v) in [r.kind as u64, r.at, 0, r.pages, 0xf, 0].into_iter().enumerate() { self.put64(at.wrapping_add(8 * o as u64), v) }
        }
        self.put64(a[2], self.key);
        Ok(())
    }

    fn event(&mut self, n: u64) -> std::result::Result<&mut Event, u64> { n.checked_sub(1).and_then(|k| self.events.get_mut(k as usize)).filter(|e| e.open).ok_or(INVALID) }
    fn check(&mut self, n: u64, serial: &mut Serial) -> std::result::Result<bool, u64> {
        self.keys.extend(serial.take());
        let typed = !self.keys.is_empty();
        let e = self.event(n)?;
        if e.key { return Ok(typed) }
        let now = Instant::now();
        if e.due.is_some_and(|d| d <= now) { e.signaled = true; e.due = e.every.map(|t| now + t) }
        Ok(std::mem::take(&mut e.signaled))
    }

    fn install(&mut self, at: u64, new: Vec<(Guid, u64)>) -> Answer {
        match self.long(at) {
            0 => { let h = self.handle(new); self.put64(at, h) }
            h => {
                let have = self.of(h)?;
                if new.iter().any(|n| have.iter().any(|p| p.0 == n.0)) { return Err(INVALID) }
                have.extend(new)
            }
        }
        Ok(())
    }
    fn uninstall(&mut self, h: u64, which: &[(Guid, u64)]) -> Answer {
        let have = self.of(h)?;
        if !which.iter().all(|w| have.contains(w)) { return Err(NOT_FOUND) }
        have.retain(|p| !which.contains(p));
        Ok(())
    }
    /// Handles: all, or those with a protocol.
    fn search(&mut self, kind: u32, g: u64) -> std::result::Result<Vec<u64>, u64> {
        let g = match kind { 0 => None, 2 => Some(self.guid(g)), _ => return Err(NOT_FOUND) };
        let all: Vec<u64> = (1..).zip(&self.handles).filter(|(_, h)| match &g { None => !h.is_empty(), Some(g) => h.iter().any(|p| p.0 == *g) }).map(|(k, _)| 16 * k).collect();
        if all.is_empty() { Err(NOT_FOUND) } else { Ok(all) }
    }

    /// A device path up to its end, which is part of it.
    fn path(&self, at: u64) -> Vec<u8> {
        let mut n = 0;
        while n < 0x1_0000 {
            let here = at.wrapping_add(n);
            let (kind, len) = (self.ram.read::<u8>(here), self.half(here.wrapping_add(2)) as u64);
            n += len.max(4);
            if kind == 0x7f || kind == 0xff { break }
        }
        self.bytes(at, n)
    }
    /// The device with this protocol whose path is the longest beginning of this one, and where the rest is.
    fn locate(&mut self, g: &Guid, path: u64) -> Option<(u64, u64)> {
        let whole = self.path(path);
        let mut best: Option<(u64, u64)> = None;
        for h in 1..=self.handles.len() as u64 {
            if self.interface(16 * h, g).is_none() { continue }
            let Some(p) = self.interface(16 * h, &DEVICE_PATH) else { continue };
            let p = self.path(p);
            let n = p.len() - 4;
            if whole.starts_with(&p[..n]) && best.is_none_or(|b| path + n as u64 > b.1) { best = Some((16 * h, path + n as u64)) }
        }
        best
    }
    /// The name of a file in a path, which may be in pieces.
    fn names(&self, at: u64) -> String {
        let (p, mut n, mut name) = (self.path(at), 0, String::new());
        while n + 4 <= p.len() && p[n] != 0x7f {
            let len = (u16::from_le_bytes([p[n + 2], p[n + 3]]) as usize).clamp(4, p.len() - n);
            if p[n..n + 2] == [4, 4] {
                let part = String::from_utf16_lossy(&p[n + 4..n + len].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|c| *c != 0).collect::<Vec<_>>());
                if !part.starts_with('\\') { name.push('\\') }
                name += &part
            }
            n += len
        }
        name
    }
    fn whole(&self, volume: usize, name: &str) -> std::result::Result<Vec<u8>, u64> {
        use std::os::unix::fs::FileExt;
        let fat = &self.volumes[volume].1;
        let e = fat.find(&[], name).and_then(|mut p| p.pop()).filter(|e| !e.directory).ok_or(NOT_FOUND)?;
        let mut b = vec![];
        for (at, n) in fat.places(&e, 0, e.size) { let k = b.len(); b.resize(k + n as usize, 0); fat.file().read_exact_at(&mut b[k..], at).map_err(|_| DEVICE_ERROR)? }
        Ok(b)
    }

    fn opened(&mut self, f: Opened) -> std::result::Result<u64, u64> {
        if self.file_functions.is_empty() { self.file_functions = [0x1_0000u64.to_le_bytes().to_vec(), self.functions(FILE, 10)].concat() }
        let at = self.pool(self.file_functions.len() as u64)?;
        self.put(at, &self.file_functions);
        self.files.insert(at, f);
        Ok(at)
    }
    /// Open, Close, Delete, Read, Write, GetPosition, SetPosition, GetInfo, SetInfo and Flush.
    fn file(&mut self, n: u32, a: [u64; 4]) -> Answer {
        let f = self.files.get(&a[0]).ok_or(INVALID)?;
        let (volume, at, e) = (f.volume, f.at, f.path.last().unwrap().clone());
        let fat = &self.volumes[volume].1;
        match n {
            0 => {
                // To write is not possible.
                if a[3] & 2 != 0 { return Err(PROTECTED) }
                let path = fat.find(&f.path, &String::from_utf16_lossy(&self.text(a[2]))).ok_or(NOT_FOUND)?;
                let new = self.opened(Opened { volume, path, at: 0 })?;
                self.put64(a[1], new);
                Ok(())
            }
            1 | 2 => {
                self.files.remove(&a[0]);
                let pages = self.pools.remove(&a[0]).unwrap_or(0);
                self.claim(a[0], pages, FREE, |k| k == DATA)?;
                // A warning: the file was closed and not deleted.
                if n == 2 { Err(2) } else { Ok(()) }
            }
            3 if e.directory => {
                let all = fat.list(&e).map_err(|_| DEVICE_ERROR)?;
                let Some(e) = all.get(at as usize) else { self.put64(a[1], 0); return Ok(()) };
                self.answer(a[1], a[2], &file_info(e))?;
                self.files.get_mut(&a[0]).unwrap().at += 1;
                Ok(())
            }
            3 => {
                let done = transfer(&self.ram, fat.file(), &fat.places(&e, at, self.long(a[1])), a[2], false)?;
                self.put64(a[1], done);
                self.files.get_mut(&a[0]).unwrap().at += done;
                Ok(())
            }
            5 => { self.put64(a[1], at); Ok(()) }
            6 => { self.files.get_mut(&a[0]).unwrap().at = if a[1] == u64::MAX { e.size } else { a[1] }; Ok(()) }
            7 => match self.guid(a[1]) {
                FILE_INFO => self.answer(a[2], a[3], &file_info(&e)),
                VOLUME_INFO => self.answer(a[2], a[3], &[&38u64.to_le_bytes()[..], &[1, 0, 0, 0, 0, 0, 0, 0], &[0; 16], &512u32.to_le_bytes(), &[0, 0]].concat()),
                _ => Err(UNSUPPORTED),
            },
            9 => Ok(()),
            _ => Err(PROTECTED),
        }
    }
    /// Gives something whose size the caller may not have known.
    fn answer(&self, size: u64, to: u64, b: &[u8]) -> Answer {
        let room = self.long(size);
        self.put64(size, b.len() as u64);
        if room < b.len() as u64 { return Err(TOO_SMALL) }
        self.put(to, b);
        Ok(())
    }

    /// The screen and the keys, which are a terminal.
    fn terminal(&mut self, n: u32, a: [u64; 4], serial: &mut Serial) -> Answer {
        let set = |f: &Firmware, k: u64, v: i32| f.put(f.mode + 4 * k, &v.to_le_bytes());
        match n - OUT {
            0 | 6 => { serial.print(b"\x1b[2J\x1b[H"); set(self, 3, 0); set(self, 4, 0) }
            1 => {
                let s = self.text(a[1]);
                let (mut column, mut row) = (self.word(self.mode + 12) as i32, self.word(self.mode + 16) as i32);
                for c in &s { match c { 8 => column = (column - 1).max(0), 10 => row = (row + 1).min(ROWS - 1), 13 => column = 0, _ => { column += 1; if column == COLUMNS { column = 0; row = (row + 1).min(ROWS - 1) } } } }
                set(self, 3, column);
                set(self, 4, row);
                serial.print(String::from_utf16_lossy(&s).as_bytes())
            }
            3 => {
                if a[1] != 0 { return Err(UNSUPPORTED) }
                self.put64(a[2], COLUMNS as u64);
                self.put64(a[3], ROWS as u64)
            }
            4 => { if a[1] != 0 { return Err(UNSUPPORTED) } serial.print(b"\x1b[0m\x1b[2J\x1b[H"); set(self, 3, 0); set(self, 4, 0) }
            5 => {
                set(self, 2, a[1] as i32);
                serial.print(crate::pc::colours(a[1] as u8).as_bytes())
            }
            7 => {
                if a[1] >= COLUMNS as u64 || a[2] >= ROWS as u64 { return Err(UNSUPPORTED) }
                serial.print(format!("\x1b[{};{}H", a[2].wrapping_add(1), a[1].wrapping_add(1)).as_bytes());
                set(self, 3, a[1] as i32);
                set(self, 4, a[2] as i32)
            }
            8 => { serial.print(if a[1] & 0xff != 0 { b"\x1b[?25h" } else { b"\x1b[?25l" }); set(self, 5, (a[1] & 0xff != 0) as i32) }
            10 => { serial.take().for_each(drop); self.keys.clear() }
            11 => {
                serial.flush();
                self.keys.extend(serial.take());
                let (scan, c) = key(&mut self.keys).ok_or(NOT_READY)?;
                self.put(a[1], &[scan.to_le_bytes(), c.to_le_bytes()].concat())
            }
            _ => {}
        }
        Ok(())
    }
}

const COLUMNS: i32 = 80;
const ROWS: i32 = 24;
/// The end of a device path.
const END: [u8; 4] = [0x7f, 0xff, 4, 0];
/// A device of our own kind, by number.
fn vendor(n: u16) -> Vec<u8> { [&[1, 4, 20, 0][..], &guid(0x7370_6879, 0x726e, 0x6100, [0, 0, 0, 0, 0, 0, (n >> 8) as u8, n as u8])].concat() }
/// Text in UTF-16 with its end.
fn wide(s: &str) -> Vec<u8> { s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect() }

/// A kernel's command line with some more words, those that it does not have yet.
pub fn add_words(line: &str, more: &str) -> String {
    let have: Vec<&str> = line.split_whitespace().collect();
    let new: Vec<&str> = more.split_whitespace().filter(|w| !have.contains(w) && !(w.starts_with("reboot=") && have.iter().any(|h| h.starts_with("reboot=")))).collect();
    let line = line.trim_end();
    if new.is_empty() { return line.to_string() }
    // What comes after "--" is for the first program.
    let at = line.find(" -- ").unwrap_or(line.len());
    format!("{} {}{}", &line[..at], new.join(" "), &line[at..]).trim_start().to_string()
}

fn file_info(e: &Entry) -> Vec<u8> {
    let name = wide(&e.name);
    let attribute = 1 | if e.directory { 16u64 } else { 32 };
    [&(80 + name.len() as u64).to_le_bytes()[..], &e.size.to_le_bytes(), &e.size.to_le_bytes(), &[0; 48], &attribute.to_le_bytes(), &name].concat()
}

/// Moves these pieces of a file to or from memory, and says how much that was.
fn transfer(ram: &Ram, f: &File, pieces: &[(u64, u64)], mut to: u64, into_file: bool) -> std::result::Result<u64, u64> {
    let mut done = 0;
    for &(mut at, mut left) in pieces {
        while left > 0 {
            match ram.transfer(f, Some(at), &[(to, left.min(1 << 30) as u32)], into_file) {
                Ok(0) | Err(_) => return Err(DEVICE_ERROR),
                Ok(n) => { let n = n as u64; at += n; to += n; left -= n; done += n }
            }
        }
    }
    Ok(done)
}

/// What was typed: a scan code for the keys that are no characters, and the character.
fn key(k: &mut std::collections::VecDeque<u8>) -> Option<(u16, u16)> {
    let c = k.pop_front()?;
    if c == 0x7f { return Some((0, 8)) }
    if c == b'\n' { return Some((0, 13)) }
    if c != 0x1b { return Some((0, c as u16)) }
    let (n, scan) = match (k.front(), k.get(1), k.get(2)) {
        (Some(b'[' | b'O'), Some(c @ (b'A'..=b'D' | b'H' | b'F')), _) => (2, match c { b'A' => 1, b'B' => 2, b'C' => 3, b'D' => 4, b'H' => 5, _ => 6 }),
        (Some(b'O'), Some(c @ b'P'..=b'S'), _) => (2, 11 + (c - b'P') as u16),
        (Some(b'['), Some(c @ b'1'..=b'6'), Some(b'~')) => (3, [5, 7, 8, 6, 9, 10][(c - b'1') as usize]),
        (Some(b'['), Some(b'1'), Some(c @ b'5'..=b'9')) if *c != b'6' => (4, if *c == b'5' { 15 } else { 9 + (c - b'0') as u16 }),
        (Some(b'['), Some(b'2'), Some(c @ (b'0' | b'1' | b'3' | b'4'))) => (4, match c { b'0' => 19, b'1' => 20, b'3' => 21, _ => 22 }),
        _ => (0, 23),
    };
    k.drain(..n.min(k.len()));
    Some((scan, 0))
}

/// As in zip files.
fn crc32(b: &[u8]) -> u32 { !b.iter().fold(!0, |c, x| (0..8).fold(c ^ *x as u32, |c, _| c >> 1 ^ (0xedb8_8320 & (c & 1).wrapping_neg()))) }

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::FileExt;

    /// A program in the format of UEFI: its code, and after that in the next page the address of its beginning.
    fn program(code: &[u8]) -> Vec<u8> { program_for(&X86, code) }
    fn program_for(g: &Guest, code: &[u8]) -> Vec<u8> {
        let mut b = vec![0u8; 0x600];
        let mut set = |at: usize, v: &[u8]| b[at..at + v.len()].copy_from_slice(v);
        set(0, b"MZ");
        set(0x3c, &0x40u32.to_le_bytes());
        set(0x40, b"PE\0\0");
        for (at, v) in [(0x44, g.number as u16), (0x46, 1), (0x54, 240), (0x58, 0x20b)] { set(at, &v.to_le_bytes()) }
        // Entry, size of the image and of the headers, number of tables, and the table of relocations.
        for (at, v) in [(0x68, 0x1000u32), (0x90, 0x2000), (0x94, 0x200), (0xc4, 16), (0xf0, 0x1200), (0xf4, 12)] { set(at, &v.to_le_bytes()) }
        set(0x70, &0x40_0000u64.to_le_bytes());
        for (k, v) in [0x400u32, 0x1000, 0x400, 0x200].into_iter().enumerate() { set(0x148 + 8 + 4 * k, &v.to_le_bytes()) }
        set(0x200, code);
        set(0x300, &0x40_1000u64.to_le_bytes());
        for (at, v) in [(0x400, 0x1000u32), (0x404, 12), (0x408, 10 << 12 | 0x100)] { set(at, &v.to_le_bytes()) }
        b
    }

    /// A disk of 8 MiB in an unnamed file, with an EFI system partition (FAT16) that has these files in its root and one in \EFI\BOOT.
    pub(super) fn disk(loader: &[u8], more: &[(&str, &[u8])]) -> Disk {
        use std::os::unix::fs::OpenOptionsExt;
        let f = File::options().read(true).write(true).custom_flags(libc::O_TMPFILE).open(std::env::temp_dir()).unwrap();
        let (start, sectors) = (64u64, 16384u64);
        f.set_len((start + sectors) * SECTOR).unwrap();
        let mut b = [0u8; 512];
        b[446..462].copy_from_slice(&[&[0, 0, 0, 0, 0xef, 0, 0, 0][..], &(start as u32).to_le_bytes(), &(sectors as u32).to_le_bytes()].concat());
        b[510..].copy_from_slice(&[0x55, 0xaa]);
        f.write_all_at(&b, 0).unwrap();
        // 1 reserved sector, 1 table of 64 sectors, 32 sectors of root, clusters of 1 sector.
        let mut b = [0u8; 512];
        b[11..24].copy_from_slice(&[0, 2, 1, 1, 0, 1, 0, 2, 0, 0x40, 0xf8, 64, 0]);
        b[510..].copy_from_slice(&[0x55, 0xaa]);
        let at = |s: u64| (start + s) * SECTOR;
        f.write_all_at(&b, at(0)).unwrap();
        let mut free = 2u16;
        // Clusters in the order from the last to the first, so that nothing is in one piece.
        let mut put = |b: &[u8]| -> u16 {
            let n = b.len().div_ceil(512).max(1) as u16;
            let first = free;
            free += n;
            let place = |k: u16| first + n - 1 - k;
            for (k, c) in b.chunks(512).enumerate() {
                f.write_all_at(c, at(97 + place(k as u16) as u64 - 2)).unwrap();
                let next = if k + 1 == n as usize { 0xffff } else { place(k as u16 + 1) };
                f.write_all_at(&next.to_le_bytes(), at(1) + 2 * place(k as u16) as u64).unwrap()
            }
            place(0)
        };
        let entry = |name: &str, kind: u8, cluster: u16, size: usize| {
            let (stem, end) = name.split_once('.').unwrap_or((name, ""));
            [format!("{stem:8}{end:3}").as_bytes(), &[kind], &[0; 14], &cluster.to_le_bytes(), &(size as u32).to_le_bytes()].concat()
        };
        let c = put(loader);
        let name = if loader.get(0x44..0x46) == Some(&[0x64, 0xaa]) { "BOOTAA64EFI" } else { "BOOTX64 EFI" };
        let c = put(&[entry(".", 16, 0, 0), entry("BOOT.EFI", 32, c, loader.len()).replace_name(name)].concat());
        let c = put(&entry("BOOT", 16, c, 0));
        let mut root = entry("EFI", 16, c, 0);
        for (name, b) in more {
            // A long name goes before, in pieces of 13 characters, the last one first.
            let mut w: Vec<u16> = name.encode_utf16().collect();
            if w.len() % 13 != 0 { w.push(0) }
            w.resize(w.len().next_multiple_of(13), 0xffff);
            for (k, p) in w.chunks(13).enumerate().rev() {
                let p: Vec<u8> = p.iter().flat_map(|c| c.to_le_bytes()).collect();
                root.extend([&[k as u8 + 1][..], &p[..10], &[15, 0, 0], &p[10..22], &[0, 0], &p[22..]].concat())
            }
            root.extend(entry("SHORT~1.X", 32, put(b), b.len()))
        }
        f.write_all_at(&root, at(65)).unwrap();
        Disk { file: Arc::new(f), sectors: start + sectors, read_only: true }
    }
    trait Name { fn replace_name(self, n: &str) -> Self; }
    impl Name for Vec<u8> { fn replace_name(mut self, n: &str) -> Self { self[..11].copy_from_slice(n.as_bytes()); self } }

    const MORE: &str = "console=ttyS0 reboot=a";
    fn firmware(loader: &[u8], more: &[(&str, &[u8])]) -> Firmware {
        let ram = Arc::new(Ram::new(128 << 20).unwrap());
        Firmware::new(ram, vec![disk(loader, more)], Platform::Pc { acpi: 0xe_0000 }, MORE, None).unwrap().0
    }
    /// Memory for the tests' own use, and the arguments beginning with the fifth.
    const OWN: u64 = 0x2_0000;
    const DEEP: u64 = 0x1_0000;
    fn call(f: &mut Firmware, n: u32, a: &[u64]) -> u64 {
        let at = f.base + ARGUMENTS;
        f.ram.write(at, n as u64);
        for (k, v) in a.iter().enumerate() { f.ram.write(if k < 4 { at + 8 + 8 * k as u64 } else { DEEP + 8 + 8 * k as u64 }, *v) }
        f.ram.write(at + 40, DEEP);
        f.ask(&mut Serial::quiet());
        f.ram.read(at + 48)
    }
    fn target(f: &Firmware) -> u64 { f.ram.read::<u64>(f.base + ARGUMENTS + 56) - f.base }

    #[test]
    fn starts_and_comes_back() {
        let mut f = firmware(&program(b"\xc3"), &[]);
        call(&mut f, START, &[]);
        assert_eq!(target(&f), CODE + X86.call);
        let entry = f.ram.read::<u64>(f.base + ARGUMENTS + 64);
        // The code is there, and the address in it has moved with it.
        assert_eq!((f.ram.read::<u8>(entry), f.ram.read::<u64>(entry + 0x100)), (0xc3, entry));
        let h = f.ram.read::<u64>(f.base + ARGUMENTS + 8);
        let i = f.interface(h, &LOADED_IMAGE).unwrap();
        assert_eq!(f.names(f.long(i + 32)), "\\EFI\\BOOT\\BOOTX64.EFI");
        // It starts another one, which ends early.
        let p = program(b"\x90");
        f.put(0x40_0000, &p);
        assert_eq!(call(&mut f, 22, &[0, h, 0, 0x40_0000, p.len() as u64, OWN]), 0);
        let other = f.long(OWN);
        call(&mut f, 23, &[other, OWN + 8, OWN + 16]);
        assert_eq!(target(&f), CODE + X86.call);
        assert_eq!(call(&mut f, 24, &[h, 0, 0, 0]), INVALID);
        assert_eq!((call(&mut f, 24, &[other, 7, 3, 4]), target(&f)), (7, CODE + X86.after));
        assert_eq!((f.ram.read::<u64>(f.base + ARGUMENTS + 40), f.long(OWN + 8), f.long(OWN + 16)), (DEEP - X86.saved, 3, 4));
        assert_eq!((call(&mut f, RETURNED, &[7]), target(&f)), (7, CODE + X86.back));
        // The first one ends too, and nothing is left to start.
        assert!(f.over.is_none());
        call(&mut f, RETURNED, &[0]);
        assert!(matches!(f.over, Some(End::Off)));
        assert_eq!(call(&mut f, 22, &[0, h, 0, 0x40_0000, 100, OWN]), UNSUPPORTED);
    }

    /// The same for arm64, which has its arguments in other places.
    #[test]
    fn arm64() {
        let loader = program_for(&ARM, b"\xc0\x03\x5f\xd6");
        assert!(std::ptr::eq(guest(&disk(&loader, &[]).file).unwrap().unwrap(), &ARM));
        assert!(std::ptr::eq(guest(&disk(&program(b""), &[]).file).unwrap().unwrap(), &X86));
        let start = |loader: &[u8]| Firmware::new(Arc::new(Ram::new(128 << 20).unwrap()), vec![disk(loader, &[])], Platform::Arm { tree: 0x1000, door: 0xe102_0000, first: 0x20_0000 }, MORE, None);
        assert!(start(&program(b"")).is_err());
        let (mut f, begin) = start(&loader).unwrap();
        assert_eq!(f.ram.read::<u32>(begin.rip), 0xd280_1fe0);
        let code = f.base + CODE;
        assert_eq!([0, 1, 2, 3].map(|k| f.ram.read::<u64>(code + ARM_NUMBERS + 8 * k)), [f.base + ARGUMENTS, 0xe102_0000, f.base + TABLES_AT, f.base + STACK_END]);
        assert_eq!(f.tables[0], (TREE, 0x1000));
        // A service: its number, and a branch to the common part.
        let at = f.long(f.long(f.system + 96) + 24);
        assert_eq!(f.ram.read::<u32>(at), 0x5280_0010);
        assert_eq!((at + 4).wrapping_add_signed(((f.ram.read::<u32>(at + 4) << 6) as i32 >> 4) as i64), code);
        call(&mut f, START, &[]);
        let a = f.base + ARGUMENTS;
        let [entry, from, to] = [64, 112, 120].map(|k| f.ram.read::<u64>(a + k));
        assert_eq!((target(&f), f.ram.read::<u32>(entry)), (CODE + ARM.call, 0xd65f_03c0));
        assert!(from <= entry && entry < to);
        // Two interfaces, with the end of the list among the arguments on the stack.
        const OWN: u64 = 0x40_0000;
        for (k, v) in [(40, OWN + 0x1000), (72, 6), (80, OWN + 48), (88, 7), (96, 0)] { f.ram.write(a + k, v) }
        for (k, v) in [(0, 0), (16, 1), (32, 2), (48, 3)] { f.put64(OWN + k, v); f.put64(OWN + k + 8, v) }
        f.ram.write(a, 38u64);
        for (k, v) in [OWN, OWN + 16, 5, OWN + 32].into_iter().enumerate() { f.ram.write(a + 8 + 8 * k as u64, v) }
        f.ask(&mut Serial::quiet());
        let h = f.long(OWN);
        assert_eq!((f.ram.read::<u64>(a + 48), f.of(h).unwrap().iter().map(|p| p.1).collect::<Vec<_>>()), (0, vec![5, 6, 7]));
    }

    #[test]
    fn memory() {
        let mut f = firmware(&program(b""), &[]);
        let free = |f: &Firmware| f.memory.iter().filter(|r| r.kind == FREE).map(|r| r.pages).sum::<u64>();
        let all = free(&f);
        assert_eq!(call(&mut f, 2, &[0, 2, 3, OWN]), 0);
        let a = f.long(OWN);
        f.put64(OWN, 0x50_0fff);
        assert_eq!(call(&mut f, 2, &[1, 2, 2, OWN]), 0);
        assert_eq!(f.long(OWN), 0x4f_f000);
        f.put64(OWN, a);
        assert_eq!(call(&mut f, 2, &[2, 2, 1, OWN]), NOT_FOUND);
        assert_eq!(call(&mut f, 5, &[2, 5000, OWN + 8]), 0);
        assert_eq!(free(&f), all - 7);
        // Every page is in the map once, in order.
        f.put64(OWN + 16, 0);
        assert_eq!(call(&mut f, 4, &[OWN + 16, 0, OWN + 24, OWN + 32, OWN + 40]), TOO_SMALL);
        let (n, to) = (f.long(OWN + 16), OWN + 0x1000);
        assert_eq!(call(&mut f, 4, &[OWN + 16, to, OWN + 24, OWN + 32, OWN + 40]), 0);
        let map: Vec<_> = (0..n / 48).map(|k| (f.long(to + 48 * k + 8), f.long(to + 48 * k + 24) << 12)).collect();
        assert!(map.windows(2).all(|w| w[0].0 + w[0].1 <= w[1].0));
        // What was given back is one piece again, and the key is another one.
        let key = f.long(OWN + 24);
        let pool = f.long(OWN + 8);
        for (n, a) in [(3, [a, 3]), (3, [0x4f_f000, 2]), (6, [pool, 0])] { assert_eq!(call(&mut f, n, &a), 0) }
        assert_eq!((free(&f), call(&mut f, 6, &[pool])), (all, INVALID));
        let (base, new) = (f.base, f.key);
        assert_eq!((call(&mut f, 26, &[0, key]), call(&mut f, 3, &[base, 1]), call(&mut f, 26, &[0, new])), (INVALID, NOT_FOUND, 0));
    }

    #[test]
    fn files() {
        let text: Vec<u8> = (0..5000u32).map(|k| (k * 7) as u8).collect();
        let mut f = firmware(&program(b""), &[("A longer name.conf", &text)]);
        f.put(OWN, &FILE_SYSTEM);
        assert_eq!(call(&mut f, 37, &[OWN, 0, OWN + 16]), 0);
        let volume = f.long(OWN + 16);
        assert_eq!(call(&mut f, VOLUME, &[volume, OWN]), 0);
        let root = f.long(OWN);
        f.put(OWN + 64, &wide("a LONGER name.conf"));
        assert_eq!(call(&mut f, FILE, &[root, OWN, OWN + 64, 3]), PROTECTED);
        assert_eq!(call(&mut f, FILE, &[root, OWN, OWN + 64, 1]), 0);
        let file = f.long(OWN);
        // Over the end, from the middle of a cluster.
        call(&mut f, FILE + 6, &[file, 700]);
        f.put64(OWN + 8, 10_000);
        assert_eq!(call(&mut f, FILE + 3, &[file, OWN + 8, 0x40_0001]), 0);
        assert_eq!((f.long(OWN + 8), f.bytes(0x40_0001, 4300) == text[700..]), (4300, true));
        // The names in the root, until there are no more.
        let mut names = vec![];
        loop {
            f.put64(OWN + 8, 200);
            assert_eq!(call(&mut f, FILE + 3, &[root, OWN + 8, OWN + 0x1000]), 0);
            if f.long(OWN + 8) == 0 { break }
            names.push((String::from_utf16_lossy(&f.text(OWN + 0x1050)), f.long(OWN + 0x1008)))
        }
        assert_eq!(names, [("EFI".to_string(), 0), ("A longer name.conf".to_string(), 5000)]);
        assert_eq!((call(&mut f, FILE + 1, &[file]), call(&mut f, FILE + 1, &[file])), (0, INVALID));
    }

    /// CDs have their boot loader in all sorts of places.
    #[test]
    fn places() {
        let d = disk(&program(b""), &[]);
        let known = |f: &File| guest(f).unwrap().is_some_and(|g| std::ptr::eq(g, &X86));
        assert!(known(&d.file));
        // A partition that does not say what it is for.
        d.file.write_all_at(&[0], 450).unwrap();
        assert!(known(&d.file));
        // No partitions, but the catalog of a CD: first an image for the old BIOS, then one for UEFI in block 20.
        let (from, sectors) = (64 * SECTOR, d.sectors - 64);
        let mut fat = vec![0; (sectors * SECTOR) as usize];
        d.file.read_exact_at(&mut fat, from).unwrap();
        d.file.write_all_at(&[0; 512], 0).unwrap();
        d.file.write_all_at(&fat, 20 * 2048).unwrap();
        d.file.write_all_at(&[0; 4 * 2048], from).unwrap();
        assert!(!known(&d.file));
        d.file.write_all_at(b"\0CD001\x01EL TORITO SPECIFICATION", 17 * 2048).unwrap();
        d.file.write_all_at(&19u32.to_le_bytes(), 17 * 2048 + 71).unwrap();
        let entry = |sectors: u16, block: u32| { let mut e = [0u8; 32]; e[0] = 0x88; e[6..8].copy_from_slice(&sectors.to_le_bytes()); e[8..12].copy_from_slice(&block.to_le_bytes()); e };
        let mut head = [0u8; 32];
        let mut first = head;
        (first[0], head[0], head[1], head[2]) = (1, 0x91, 0xef, 1);
        for sectors in [sectors as u16, 0] {
            d.file.write_all_at(&[first, entry(4, 18), head, entry(sectors, 20)].concat(), 19 * 2048).unwrap();
            let p = volume::parts(&d.file, d.file.metadata().unwrap().len() / SECTOR);
            assert_eq!((p.len(), p[0].start, p[0].sectors), (1, 80, d.sectors - 64));
            assert!(known(&d.file));
        }
    }

    #[test]
    fn protocols() {
        let mut f = firmware(&program(b""), &[]);
        f.put64(OWN, 0);
        let (a, b) = ([1u8; 16], [2u8; 16]);
        f.put(OWN + 16, &a);
        f.put(OWN + 32, &b);
        assert_eq!(call(&mut f, 38, &[OWN, OWN + 16, 5, OWN + 32, 6, 0]), 0);
        let h = f.long(OWN);
        assert_eq!((call(&mut f, 16, &[h, OWN + 32, OWN + 8]), f.long(OWN + 8)), (0, 6));
        assert_eq!(call(&mut f, 13, &[OWN, OWN + 32, 0, 7]), INVALID);
        assert_eq!(call(&mut f, 39, &[h, OWN + 16, 5, OWN + 32, 7, 0]), NOT_FOUND);
        assert_eq!(call(&mut f, 39, &[h, OWN + 16, 5, OWN + 32, 6, 0]), 0);
        assert_eq!((call(&mut f, 16, &[h, OWN + 32, OWN + 8]), f.long(OWN + 8)), (INVALID, 6));
        // The partition is the device of a file on it, and not the disk.
        let (v, _) = f.volumes[0];
        let p = f.interface(v, &DEVICE_PATH).unwrap();
        let p = f.path(p);
        let file = [&p[..p.len() - 4], &[4, 4, 8, 0, b'x', 0, 0, 0], &END].concat();
        f.put(OWN + 0x1000, &file);
        for g in [BLOCK_IO, FILE_SYSTEM] { let (h, rest) = f.locate(&g, OWN + 0x1000).unwrap(); assert_eq!((h, f.names(rest)), (v, "\\x".to_string())) }
    }

    #[test]
    fn variables_and_events() {
        let mut f = firmware(&program(b""), &[]);
        f.put(OWN, &wide("Some"));
        f.put(OWN + 32, &[3; 16]);
        f.put(OWN + 64, b"value");
        f.put64(OWN + 72, 3);
        assert_eq!(call(&mut f, 70, &[OWN, OWN + 32, OWN + 80, OWN + 72, OWN + 88]), NOT_FOUND);
        for attributes in [3, 0x43] { assert_eq!(call(&mut f, 72, &[OWN, OWN + 32, attributes, 5, OWN + 64]), 0) }
        assert_eq!((call(&mut f, 70, &[OWN, OWN + 32, OWN + 80, OWN + 72, OWN + 88]), f.long(OWN + 72)), (TOO_SMALL, 10));
        assert_eq!((call(&mut f, 70, &[OWN, OWN + 32, OWN + 80, OWN + 72, OWN + 88]), f.bytes(OWN + 88, 10)), (0, b"valuevalue".to_vec()));
        f.put64(OWN + 72, 100);
        f.put(OWN + 128, &[0; 2]);
        assert_eq!((call(&mut f, 71, &[OWN + 72, OWN + 128, OWN + 32]), f.long(OWN + 72)), (0, 10));
        assert_eq!(call(&mut f, 71, &[OWN + 72, OWN + 128, OWN + 32]), NOT_FOUND);
        assert_eq!((call(&mut f, 72, &[OWN, OWN + 32, 3, 0, 0]), call(&mut f, 72, &[OWN, OWN + 32, 3, 0, 0])), (0, NOT_FOUND));

        assert_eq!(call(&mut f, 7, &[0x8000_0000, 4, 0, 0, OWN]), 0);
        let e = f.long(OWN);
        assert_eq!((call(&mut f, 12, &[e]), call(&mut f, 12, &[1])), (NOT_READY, NOT_READY));
        call(&mut f, 8, &[e, 2, 10_000]);
        // It waits for the later of two, which is the only one that comes.
        f.put64(OWN + 8, 1);
        f.put64(OWN + 16, e);
        assert_eq!((call(&mut f, 9, &[2, OWN + 8, OWN + 24]), f.long(OWN + 24)), (0, 1));
        assert_eq!((call(&mut f, 12, &[e]), call(&mut f, 11, &[e]), call(&mut f, 12, &[e])), (NOT_READY, 0, INVALID));
    }

    #[test]
    fn command_line() {
        for (line, all) in [("", MORE), ("a console=ttyS0 reboot=k", "a console=ttyS0 reboot=k"), ("a --- b", "a --- b console=ttyS0 reboot=a"), ("a -- b ", "a console=ttyS0 reboot=a -- b")] { assert_eq!(add_words(line, MORE), all) }
        let mut f = firmware(&program(b""), &[]);
        let i = f.pool(96).unwrap();
        f.put(0x40_0202, b"HdrS");
        f.put(OWN, &wide("root=/dev/vda1"));
        for (at, v) in [(48, 30), (56, OWN), (64, 0x40_0000)] { f.put64(i + at, v) }
        for _ in 0..2 { f.tell(i, false) }
        assert_eq!(String::from_utf16_lossy(&f.text(f.long(i + 56))), format!("root=/dev/vda1 {MORE}"));
    }

    /// Ubuntu's kernels for arm64 are inside of a program that chooses a device tree. A boot loader is no such program.
    #[test]
    fn wrapped_kernel() {
        for (name, wrapped) in [(b".linux\0\0", true), (b".text\0\0\0", false)] {
            let mut p = program_for(&ARM, b"");
            p[0x148..0x150].copy_from_slice(name);
            let (f, _) = Firmware::new(Arc::new(Ram::new(128 << 20).unwrap()), vec![disk(&p, &[])], Platform::Arm { tree: 0x1000, door: 0xe102_0000, first: 0x20_0000 }, MORE, None).unwrap();
            f.put(0x40_0000, &p);
            assert_eq!(f.is_linux(0x40_0000), wrapped);
        }
    }

    #[test]
    fn keys() {
        let typed = |s: &[u8]| { let mut k = s.iter().copied().collect(); std::iter::from_fn(|| key(&mut k)).collect::<Vec<_>>() };
        assert_eq!(typed(b"a\r\x7f\x1b[A\x1b[3~\x1bOPb\x1b"), [(0, 97), (0, 13), (0, 8), (1, 0), (8, 0), (11, 0), (0, 98), (23, 0)]);
        assert_eq!(typed(b"\x1b[15~\x1b[21~\x1b[24~"), [(15, 0), (20, 0), (22, 0)]);
    }

    #[test]
    fn sums() { assert_eq!(crc32(b"123456789"), 0xcbf4_3926) }

    /// Whatever a program asks for, this goes on.
    #[test]
    fn nonsense() {
        let mut f = firmware(&program(b""), &[]);
        let bad = [0, 1, 16, u64::MAX, 1 << 63, f.base, f.system, f.ram.size() - 1];
        let mut x = 1u64;
        for n in (0..RETURNED + 3).filter(|n| ![9, 28, START].contains(n)) {
            for _ in 0..10 {
                let a: Vec<u64> = (0..7).map(|_| { x = x.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x14057b7e_f767814f); bad[(x >> 40) as usize % bad.len()] }).collect();
                call(&mut f, n, &a);
            }
        }
    }
}
