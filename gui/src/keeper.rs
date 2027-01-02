//! The process that a machine belongs to, so that it goes on when all windows are closed. It is this program again, with
//! `--keep ID`: it gives the machine a terminal, remembers what was on it, and lets windows look at it and type.
use crate::link::{self, End, News, Order, Status};
use crate::machine::{Machine, Store};
use rustix::process::{Pid, Signal, kill_process_group, setsid};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{Winsize, tcsetwinsize};
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

/// What was on the console, in the folder of the machine: of this time, and of the time before.
pub const LOG: &str = "console.log";
pub const OLD_LOG: &str = "console.old.log";
/// Held by the keeper, and by the machine.
const LOCK: &str = "keeper.lock";
const RUNNING: &str = "running.lock";
/// How it ended, if it was not as it should.
const FAILED: &str = "failed.json";
/// All that is made here.
pub const FILES: [&str; 5] = [LOG, OLD_LOG, LOCK, RUNNING, FAILED];

/// The text screen of a PC, and a good size for a serial port too.
pub const COLUMNS: u16 = 80;
pub const LINES: u16 = 25;
/// How much of the console is remembered for windows that are opened later.
const PAST: usize = 1 << 20;
/// A file with more than this is the old one.
const LONGEST_LOG: u64 = 8 << 20;

/// Starts a machine in the background. It is running when `link::status` has an answer.
pub fn start(id: &str) -> io::Result<()> {
    let mut c = Command::new(std::env::current_exe()?);
    c.args(["--keep", id]).stdin(Stdio::null()).stdout(Stdio::null());
    let mut child = c.spawn()?;
    // Nobody waits for it otherwise, and it would stay as a zombie.
    std::thread::spawn(move || child.wait());
    Ok(())
}
/// How the machine failed, if it did the last time.
pub fn failure(folder: &Path) -> Option<End> { serde_json::from_slice(&fs::read(folder.join(FAILED)).ok()?).ok() }

/// The `sphyrna` that this program belongs to.
pub fn sphyrna() -> PathBuf {
    #[cfg(test)]
    if let Some(p) = tests::PROGRAM.with(|p| p.borrow().clone()) { return p }
    if let Some(p) = std::env::var_os("SPHYRNA") { return p.into() }
    std::env::current_exe().ok().and_then(|p| Some(p.parent()?.join("sphyrna"))).filter(|p| p.is_file()).unwrap_or_else(|| "sphyrna".into())
}

/// What the threads of the keeper share.
struct Shared {
    /// What is typed. A terminal only takes some thousand bytes until somebody reads them, and a thread waits for that.
    typed: Sender<Vec<u8>>,
    past: VecDeque<u8>,
    log: Option<Log>,
    /// Those that want to hear everything.
    watchers: Vec<SyncSender<Arc<News>>>,
    process: u32,
    paused: bool,
    since: u64,
    /// Somebody said that it is to end: with a new start or without.
    wanted: Option<Order>,
}
type All = Arc<Mutex<Shared>>;
fn lock(s: &Mutex<Shared>) -> MutexGuard<'_, Shared> { s.lock().unwrap_or_else(|e| e.into_inner()) }

impl Shared {
    fn status(&self) -> Status { Status { process: self.process, paused: self.paused, since: self.since } }
    /// To everybody who listens. Those who are too slow have to come again.
    fn say(&mut self, n: News) { let n = Arc::new(n); self.watchers.retain(|w| w.try_send(n.clone()).is_ok()) }
    fn output(&mut self, b: &[u8]) {
        self.past.extend(b);
        if self.past.len() > PAST {
            // Not from the middle of a line, which could be one of a code for the terminal.
            let least = self.past.len() - PAST;
            let end = self.past.iter().skip(least).position(|c| *c == b'\n' || *c == 0x1b).unwrap_or(0);
            self.past.drain(..least + end);
        }
        if let Some(l) = &mut self.log { l.write(b) }
        self.say(News::Output(b.to_vec()))
    }
    fn signal(&self, s: Signal) { if let Some(p) = Pid::from_raw(self.process as i32).filter(|_| self.process != 0) { let _ = kill_process_group(p, s); } }
    fn pause(&mut self, paused: bool) {
        if self.paused == paused || self.process == 0 { return }
        self.signal(if paused { Signal::STOP } else { Signal::CONT });
        self.paused = paused;
        self.say(News::Status(self.status()))
    }
    fn end(&mut self, how: Order) {
        self.wanted = Some(how);
        self.pause(false);
        let _ = self.typed.send(b"\x01x".to_vec());
    }
}

/// The file with the console, which does not grow for ever.
struct Log { file: File, size: u64, folder: PathBuf }
impl Log {
    fn new(folder: &Path) -> io::Result<Log> {
        let _ = fs::rename(folder.join(LOG), folder.join(OLD_LOG));
        Ok(Log { file: File::create(folder.join(LOG))?, size: 0, folder: folder.into() })
    }
    fn write(&mut self, b: &[u8]) {
        if self.size > LONGEST_LOG && let Ok(l) = Log::new(&self.folder) { *self = l }
        if self.file.write_all(b).is_ok() { self.size += b.len() as u64 }
    }
}

/// Keeps a machine until it is off.
pub fn keep(store: &Store, id: &str) -> Result<(), String> {
    let folder = store.folder(id);
    let m = store.load(id)?;
    // Not a part of whatever started this.
    let _ = setsid();
    let held = File::create(folder.join(LOCK)).map_err(|e| format!("{}: {e}", folder.display()))?;
    held.try_lock().map_err(|_| "this machine runs already".to_string())?;
    let _ = fs::remove_file(folder.join(FAILED));
    let end = run(&m, &folder, &link::socket(&folder, id));
    let end = end.unwrap_or_else(|e| End { failed: true, words: e });
    if end.failed { let _ = serde_json::to_vec(&end).map(|b| fs::write(folder.join(FAILED), b)); }
    Ok(())
}

fn run(m: &Machine, folder: &Path, socket: &Path) -> Result<End, String> {
    let say = |what: &str| { let what = what.to_string(); move |e: io::Error| format!("{what}: {e}") };
    m.check()?;
    if let Some(p) = socket.parent().filter(|p| *p != folder) {
        fs::DirBuilder::new().recursive(true).mode(0o700).create(p).map_err(say(&p.display().to_string()))?;
    }
    // Only the keeper with the lock gets here, so that nobody listens there any more.
    let _ = fs::remove_file(socket);
    let listener = UnixListener::bind(socket).map_err(say(&socket.display().to_string()))?;
    let _ = fs::set_permissions(socket, fs::Permissions::from_mode(0o600));

    let (terminal, other) = terminal().map_err(say("no terminal"))?;
    let (typed, keys) = channel::<Vec<u8>>();
    let mut to = terminal.try_clone().map_err(say("no terminal"))?;
    std::thread::spawn(move || for k in keys { let _ = to.write_all(&k); });
    let all: All = Arc::new(Mutex::new(Shared {
        typed, past: VecDeque::new(), log: Log::new(folder).ok(), watchers: vec![],
        process: 0, paused: false, since: now(), wanted: None,
    }));
    let reader = { let all = all.clone(); std::thread::spawn(move || read(terminal, &all)) };
    { let all = all.clone(); std::thread::spawn(move || for s in listener.incoming().flatten() { let all = all.clone(); std::thread::spawn(move || serve(s, &all)); }); }

    let end = loop {
        let mut child = spawn(m, folder, &other).map_err(say(&sphyrna().display().to_string()))?;
        { let mut s = lock(&all); s.process = child.id(); s.wanted = None; let n = News::Status(s.status()); s.say(n) }
        let status = wait(&mut child, &all).map_err(say("sphyrna"))?;
        let wanted = { let mut s = lock(&all); s.process = 0; s.paused = false; s.wanted.take() };
        // 3 says that the guest wants to start again.
        if wanted == Some(Order::Reset) || wanted.is_none() && status.code() == Some(3) { continue }
        break (wanted.is_none() && !status.success()).then_some(status)
    };
    // All that it said is read when nobody has the other side any more.
    drop(other);
    let _ = reader.join();
    let mut s = lock(&all);
    let end = End { failed: end.is_some(), words: end.map(|e| last_words(s.past.make_contiguous(), e)).unwrap_or_default() };
    s.say(News::End(end.clone()));
    // The threads that write end with this, and have a moment for the last of it.
    s.watchers.clear();
    drop(s);
    let _ = fs::remove_file(socket);
    std::thread::sleep(Duration::from_millis(300));
    Ok(end)
}
fn now() -> u64 { SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs()) }

/// Both sides of a new terminal.
fn terminal() -> io::Result<(File, File)> {
    let a = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)?;
    grantpt(&a)?;
    unlockpt(&a)?;
    let name = ptsname(&a, vec![])?;
    let b = rustix::fs::open(name, rustix::fs::OFlags::RDWR | rustix::fs::OFlags::NOCTTY | rustix::fs::OFlags::CLOEXEC, rustix::fs::Mode::empty())?;
    tcsetwinsize(&a, Winsize { ws_row: LINES, ws_col: COLUMNS, ws_xpixel: 0, ws_ypixel: 0 })?;
    Ok((a.into(), b.into()))
}
fn spawn(m: &Machine, folder: &Path, terminal: &File) -> io::Result<Child> {
    let side = || terminal.try_clone().map(Stdio::from);
    Command::new(sphyrna()).args(m.arguments(folder)).arg("--lock").arg(folder.join(RUNNING))
        .current_dir(folder).env("TERM", "xterm-256color").stdin(side()?).stdout(side()?).stderr(side()?)
        // A group of its own, which can be stopped as a whole.
        .process_group(0).spawn()
}
/// Waits for the end. What does not stop when it is told to is ended.
fn wait(child: &mut Child, all: &All) -> io::Result<ExitStatus> {
    let mut told: Option<Instant> = None;
    loop {
        if let Some(s) = child.try_wait()? { return Ok(s) }
        std::thread::sleep(Duration::from_millis(50));
        let s = lock(all);
        if s.wanted.is_none() { continue }
        let t = told.get_or_insert_with(Instant::now).elapsed();
        if t > Duration::from_secs(8) { s.signal(Signal::KILL) } else if t > Duration::from_secs(5) { s.signal(Signal::TERM) }
    }
}
fn read(mut terminal: File, all: &All) {
    let mut b = vec![0; 1 << 16];
    loop {
        match terminal.read(&mut b) {
            Ok(n) if n > 0 => lock(all).output(&b[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            _ => return,
        }
    }
}

/// One connection. What a window sends is done; what it gets is written by a thread, so that nobody waits for a slow one.
fn serve(stream: UnixStream, all: &All) {
    let Ok(mut from) = stream.try_clone() else { return };
    let (to, news) = sync_channel::<Arc<News>>(4096);
    std::thread::spawn(move || {
        let mut stream = stream;
        for n in news { if n.write(&mut stream).is_err() { break } }
        let _ = stream.shutdown(std::net::Shutdown::Both);
    });
    while let Ok(o) = Order::read(&mut from) {
        let mut s = lock(all);
        match o {
            Order::Ask => { let _ = to.try_send(Arc::new(News::Status(s.status()))); }
            Order::Watch => {
                let past = News::Past(s.past.iter().copied().collect());
                for n in [past, News::Status(s.status())] { let _ = to.try_send(Arc::new(n)); }
                s.watchers.push(to.clone())
            }
            // Ctrl-A is for sphyrna, and twice for the guest.
            Order::Type(b) => {
                let b: Vec<u8> = b.iter().flat_map(|c| std::iter::repeat_n(*c, if *c == 1 { 2 } else { 1 })).collect();
                let _ = s.typed.send(b);
            }
            Order::Switch => { let _ = s.typed.send(b"\x01s".to_vec()); }
            Order::Pause => s.pause(true),
            Order::Resume => s.pause(false),
            Order::Reset | Order::Off => s.end(o),
        }
    }
}
/// The last lines of a console, without the codes for the terminal.
fn last_words(past: &[u8], status: ExitStatus) -> String {
    let text = plain(&past[past.len().saturating_sub(4096)..]);
    let lines: Vec<_> = text.lines().map(str::trim_end).filter(|l| !l.is_empty()).collect();
    let how = match (status.code(), status.signal()) { (Some(c), _) => format!("sphyrna ended with {c}"), (_, Some(s)) => format!("sphyrna was ended by signal {s}"), _ => "sphyrna ended".into() };
    if lines.is_empty() { how } else { format!("{}\n({how})", lines[lines.len().saturating_sub(6)..].join("\n")) }
}
/// A console as text: a place on the screen is a new line, and all other codes are left out.
pub fn plain(b: &[u8]) -> String {
    let text = String::from_utf8_lossy(b);
    let (mut out, mut c) = (String::with_capacity(text.len()), text.chars().peekable());
    while let Some(x) = c.next() {
        match x {
            '\x1b' => match c.next() {
                Some('[') => if let Some('H') = c.find(|x| ('@'..='~').contains(x)) && !out.ends_with('\n') && !out.is_empty() { out.push('\n') },
                // A title, up to a bell or the end of a text.
                Some(']' | 'P' | '_' | '^') => while let Some(x) = c.next() { if x == '\x07' { break } if x == '\x1b' { c.next(); break } },
                Some('(' | ')' | '#' | '%') => { c.next(); }
                _ => {}
            },
            '\r' => if c.peek().is_some_and(|n| *n != '\n' && *n != '\r') && !out.ends_with('\n') && !out.is_empty() { out.push('\n') },
            '\x08' => { if !out.ends_with('\n') { out.pop(); } }
            '\n' | '\t' => out.push(x),
            x if x.is_control() => {}
            x => out.push(x),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::Link;

    /// A store with one machine, whose `sphyrna` is a script.
    fn with(name: &str, script: &str, test: impl FnOnce(&Path, &Path)) {
        // The path of the script is for the whole process.
        static ONE: Mutex<()> = Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let root = std::env::temp_dir().join(format!("sphyrna-gui-keeper-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let store = Store { root: root.clone() };
        let id = store.make("m").unwrap();
        store.save(&id, &Machine { name: "m".into(), kernel: Some("/k".into()), ..Machine::default() }).unwrap();
        let program = root.join("sphyrna");
        // A script that is still open for writing cannot be run, and another test can have inherited that; a shell only reads it.
        fs::write(root.join("script"), script).unwrap();
        fs::write(&program, format!("#!/bin/sh\n. {}/script\n", root.display())).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        let folder = store.folder(&id);
        let socket = folder.join("s");
        PROGRAM.with(|p| *p.borrow_mut() = Some(program));
        test(&folder, &socket);
        fs::remove_dir_all(root).unwrap();
    }
    thread_local! { pub static PROGRAM: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) }; }

    fn machine(folder: &Path) -> Machine { Store { root: folder.parent().unwrap().into() }.load("m").unwrap() }
    fn go(folder: &Path, socket: &Path) -> std::thread::JoinHandle<Result<End, String>> {
        let (m, f, s, p) = (machine(folder), folder.to_path_buf(), socket.to_path_buf(), PROGRAM.take());
        std::thread::spawn(move || { PROGRAM.set(p); run(&m, &f, &s) })
    }
    fn until<T>(mut f: impl FnMut() -> Option<T>) -> T {
        let t = Instant::now();
        loop { if let Some(x) = f() { return x } assert!(t.elapsed() < Duration::from_secs(20), "this takes too long"); std::thread::sleep(Duration::from_millis(20)) }
    }
    /// Everything on the console until it has `what`.
    fn hear(news: &async_channel::Receiver<News>, so_far: &mut String, what: &str) {
        until(|| {
            while let Ok(n) = news.try_recv() { if let News::Past(b) | News::Output(b) = n { *so_far += &String::from_utf8_lossy(&b) } }
            so_far.contains(what).then_some(())
        })
    }

    #[test]
    fn looked_at_and_typed_to() {
        // `dd` shows what arrives, one byte at a time, as the guest gets it.
        with("typed", "stty raw -echo; echo hello $*; while c=$(dd bs=1 count=1 2>/dev/null | od -An -tx1); do echo \"<$c>\"; [ \"$c\" = ' 78' ] && exit 0; done", |folder, socket| {
            let t = go(folder, socket);
            let s = until(|| link::status(socket).filter(|s| s.process != 0));
            assert!(!s.paused);
            let (link, news) = Link::watch(socket).unwrap();
            let mut heard = String::new();
            hear(&news, &mut heard, "hello boot --kernel /k --memory 2048 --cpus 1 --net --lock");
            link.tell(Order::Type(b"a\x01".to_vec())).unwrap();
            hear(&news, &mut heard, "<\u{20}61>\r\n<\u{20}01>\r\n<\u{20}01>".replace("\r\n", "\n").as_str());
            // A second window sees what was there.
            let (_other, news) = Link::watch(socket).unwrap();
            hear(&news, &mut String::new(), "hello boot");
            link.tell(Order::Off).unwrap();
            assert_eq!(t.join().unwrap(), Ok(End { failed: false, words: String::new() }));
            until(|| news.try_recv().ok().filter(|n| matches!(n, News::End(_))));
            assert!(link::status(socket).is_none() && fs::read_to_string(folder.join(LOG)).unwrap().contains("hello"));
        })
    }
    #[test]
    fn paused_and_on() {
        with("paused", "stty raw -echo; while :; do echo tick; sleep 0.05; done", |folder, socket| {
            let t = go(folder, socket);
            let process = until(|| link::status(socket).filter(|s| s.process != 0)).process;
            let state = || fs::read_to_string(format!("/proc/{process}/stat")).unwrap().split(") ").nth(1).unwrap()[..1].to_string();
            link::tell(socket, Order::Pause).unwrap();
            until(|| (state() == "T").then_some(()));
            assert!(link::status(socket).unwrap().paused);
            link::tell(socket, Order::Resume).unwrap();
            until(|| (state() != "T").then_some(()));
            // This one does not listen to what is typed, and is ended.
            link::tell(socket, Order::Off).unwrap();
            assert!(!t.join().unwrap().unwrap().failed);
        })
    }
    #[test]
    fn started_again() {
        with("again", "echo x >> count; [ $(wc -l < count) = 3 ] && { echo enough >&2; exit 5; }; exit 3", |folder, socket| {
            let end = go(folder, socket).join().unwrap().unwrap();
            assert_eq!(end, End { failed: true, words: "enough\n(sphyrna ended with 5)".into() });
        })
    }
    #[test]
    fn text_without_codes() {
        assert_eq!(plain(b"\x1b[0m\x1b[2J\x1b[1;1HGRUB\x1b[2;1H\x1b[1;37mLinux\x1b[0m"), "GRUB\nLinux");
        assert_eq!(plain(b"a\r\nb\rc\x1b]0;title\x07d ab\x08\n"), "a\nb\ncd a\n");
        assert_eq!(plain("é─\x1b".as_bytes()), "é─");
    }
}
