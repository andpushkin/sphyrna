//! The settings of a machine in a dialog, with a page for each part of it.
use crate::form::{Amount, FileField, computer, line, remark, wrong};
use crate::machine::{Access, Disk, Forward, LEAST_MEMORY, Machine, Share, Store, make_disk};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::radio::Radio;
use gpui_kit::component::select::{Select, SelectState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, IndexPath, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use sphyrna_bridge::Kind;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page { General, System, Storage, Network, Shares }
impl Page {
    const ALL: [Page; 5] = [Page::General, Page::System, Page::Storage, Page::Network, Page::Shares];
    fn name(self) -> &'static str { match self { Page::General => "General", Page::System => "System", Page::Storage => "Storage", Page::Network => "Network", Page::Shares => "Shared folders" } }
    fn icon(self) -> IconName { match self { Page::General => IconName::Info, Page::System => IconName::Cpu, Page::Storage => IconName::HardDrive, Page::Network => IconName::Network, Page::Shares => IconName::Folder } }
}

type Choice = Entity<SelectState<Vec<&'static str>>>;
enum Source { File(Entity<FileField>), New(Entity<InputState>) }
struct DiskRow { number: usize, source: Source, access: Choice, kept: Option<Disk> }
struct ForwardRow { number: usize, host: Entity<InputState>, guest: Entity<InputState>, everybody: bool, address: String }
struct ShareRow { number: usize, name: Entity<InputState>, folder: Entity<FileField> }

const LEVELS: [&str; 4] = ["Usual", "x86-64-v1", "x86-64-v2", "x86-64-v3"];

/// What machines can be connected to here, and whether this user may do that.
fn networks() -> Vec<(String, Kind, bool)> {
    let (rules, user) = (std::fs::read_to_string(sphyrna_bridge::RULES).unwrap_or_default(), rustix::process::getuid());
    sphyrna_bridge::all().into_iter().map(|(n, k)| { let may = user.is_root() || sphyrna_bridge::allows(&rules, &n, user.as_raw()); (n, k, may) }).collect()
}

/// The machine was changed.
pub struct Saved;
pub struct Settings {
    store: Store,
    id: String,
    before: Machine,
    page: Page,
    running: bool,
    name: Entity<InputState>,
    notes: Entity<TextareaState>,
    memory: Entity<Amount>,
    processors: Entity<Amount>,
    level: Choice,
    quick_x87: bool,
    append: Entity<InputState>,
    kernel: Entity<FileField>,
    initrd: Entity<FileField>,
    disks: Vec<DiskRow>,
    network: bool,
    bridged: bool,
    /// The one that was chosen for a bridge, and all that there are, and whether the user may have them.
    bridge: String,
    networks: Vec<(String, Kind, bool)>,
    forwards: Vec<ForwardRow>,
    shares: Vec<ShareRow>,
    /// For names of new rows.
    count: usize,
    wrong: Option<String>,
}
impl EventEmitter<Saved> for Settings {}

impl Settings {
    /// Opens the dialog, on one of its pages.
    pub fn open(store: &Store, id: &str, m: Machine, running: bool, page: Page, window: &mut Window, cx: &mut App) -> Entity<Settings> {
        let title = format!("{} – Settings", m.name);
        let s = cx.new(|cx| Settings::new(store.clone(), id.into(), m, running, page, window, cx));
        let shown = s.clone();
        window.open_dialog(cx, move |d, window, _| {
            let high = (window.viewport_size().height - px(220.)).clamp(px(260.), px(460.));
            d.title(title.clone()).w(px(860.)).overlay_closable(false).child(div().h(high).child(shown.clone()))
        });
        s
    }
    pub fn new(store: Store, id: String, m: Machine, running: bool, page: Page, window: &mut Window, cx: &mut Context<Self>) -> Settings {
        let (processors, memory) = computer();
        let path = |p: &Option<PathBuf>| p.as_ref().map_or(String::new(), |p| p.to_string_lossy().into_owned());
        let level = LEVELS.iter().position(|l| !m.level.is_empty() && l.ends_with(&m.level)).unwrap_or(0);
        let mut s = Settings {
            page, running, count: 0, wrong: None,
            name: cx.new(|cx| InputState::new(window, cx).default_value(m.name.clone())),
            notes: cx.new(|cx| TextareaState::new(window, cx).rows(5).default_value(m.notes.clone())),
            memory: cx.new(|cx| Amount::new("Memory", "MB", m.memory, LEAST_MEMORY, memory, 64, window, cx)),
            processors: cx.new(|cx| Amount::new("Processors", "", m.processors as u64, 1, processors, 1, window, cx)),
            level: cx.new(|cx| SelectState::new(LEVELS.to_vec(), Some(IndexPath::new(level)), window, cx)),
            quick_x87: m.quick_x87,
            append: cx.new(|cx| InputState::new(window, cx).default_value(m.append.clone()).placeholder("None")),
            kernel: cx.new(|cx| FileField::new("Kernel", &path(&m.kernel), false, true, window, cx)),
            initrd: cx.new(|cx| FileField::new("Initrd", &path(&m.initrd), false, false, window, cx)),
            disks: vec![], network: m.network, bridged: !m.bridge.is_empty(), bridge: m.bridge.clone(), networks: networks(), forwards: vec![], shares: vec![], store, id, before: m.clone(),
        };
        for d in m.disks { s.add_disk(Some(d), window, cx) }
        for f in m.forwards { s.add_forward(Some(f), window, cx) }
        for x in m.shares { s.add_share(Some(x), window, cx) }
        s
    }
    fn number(&mut self) -> usize { self.count += 1; self.count }
    fn add_disk(&mut self, d: Option<Disk>, window: &mut Window, cx: &mut Context<Self>) {
        let number = self.number();
        let names = Access::ALL.map(Access::name).to_vec();
        let access = d.as_ref().map_or(0, |d| Access::ALL.iter().position(|a| *a == d.access).unwrap_or(0));
        // The path as it is: what was not changed is kept as it was written.
        let path = d.as_ref().map_or(String::new(), |d| self.store.folder(&self.id).join(&d.file).to_string_lossy().into_owned());
        let field = cx.new(|cx| FileField::new(format!("disk-{number}"), &path, false, true, window, cx));
        // Nobody writes on a CD.
        let access = cx.new(|cx| SelectState::new(names, Some(IndexPath::new(access)), window, cx));
        cx.subscribe_in(&field, window, |s, f, _: &(), window, cx| {
            let cd = f.read(cx).path(cx).is_some_and(|p| crate::machine::kind(&p) == crate::machine::Kind::Cd);
            if cd && let Some(r) = s.disks.iter().find(|r| matches!(&r.source, Source::File(x) if x == f)) { r.access.update(cx, |a, cx| a.set_selected_index(Some(IndexPath::new(1)), window, cx)) }
        }).detach();
        self.disks.push(DiskRow { number, source: Source::File(field), access, kept: d })
    }
    fn add_new_disk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let number = self.number();
        let size = cx.new(|cx| InputState::new(window, cx).default_value("20"));
        let access = cx.new(|cx| SelectState::new(Access::ALL.map(Access::name).to_vec(), Some(IndexPath::new(0)), window, cx));
        self.disks.push(DiskRow { number, source: Source::New(size), access, kept: None })
    }
    fn add_forward(&mut self, f: Option<Forward>, window: &mut Window, cx: &mut Context<Self>) {
        let number = self.number();
        let port = |n: Option<u16>| n.map_or(String::new(), |n| n.to_string());
        let host = cx.new(|cx| InputState::new(window, cx).default_value(port(f.as_ref().map(|f| f.host))).placeholder("2222"));
        let guest = cx.new(|cx| InputState::new(window, cx).default_value(port(f.as_ref().map(|f| f.guest))).placeholder("22"));
        let address = f.map_or(String::new(), |f| f.address);
        self.forwards.push(ForwardRow { number, host, guest, everybody: address == "0.0.0.0", address })
    }
    fn add_share(&mut self, x: Option<Share>, window: &mut Window, cx: &mut Context<Self>) {
        let number = self.number();
        let name = cx.new(|cx| InputState::new(window, cx).default_value(x.as_ref().map_or(String::new(), |x| x.name.clone())).placeholder("name"));
        let folder = cx.new(|cx| FileField::new(format!("share-{number}"), &x.map_or(String::new(), |x| x.folder.to_string_lossy().into_owned()), true, false, window, cx));
        self.shares.push(ShareRow { number, name, folder })
    }

    /// The machine as the dialog has it now, and the sizes of disks that are still to be made, in GB.
    pub fn machine(&self, cx: &App) -> Result<(Machine, Vec<(usize, u64)>), String> {
        let text = |i: &Entity<InputState>| i.read(cx).value().trim().to_string();
        let file = |f: &Entity<FileField>| f.read(cx).path(cx);
        let port = |i: &Entity<InputState>| text(i).parse::<u16>().map_err(|_| format!("\"{}\" is no port: a number from 1 to 65535", text(i)));
        let (mut disks, mut new) = (vec![], vec![]);
        for r in &self.disks {
            let access = r.access.read(cx).selected_index(cx).and_then(|i| Access::ALL.get(i.row).copied()).unwrap_or_default();
            let path = match &r.source {
                Source::File(f) => {
                    let p = file(f).ok_or("A disk needs a file")?;
                    match &r.kept { Some(k) if self.store.folder(&self.id).join(&k.file) == p => k.file.clone(), _ => p }
                }
                Source::New(size) => {
                    let size: u64 = text(size).parse().ok().filter(|n| (1..=16384).contains(n)).ok_or("The size of a new disk is a number of GB, from 1 to 16384")?;
                    new.push((disks.len(), size));
                    "new".into()
                }
            };
            disks.push(Disk { file: path, access })
        }
        if self.network && self.bridged && self.bridge.is_empty() { return Err("Choose the network that the machine is bridged to".into()) }
        let m = Machine {
            name: text(&self.name), notes: self.notes.read(cx).value().to_string(),
            memory: self.memory.read(cx).value(cx)?, processors: self.processors.read(cx).value(cx)? as usize,
            disks, kernel: file(&self.kernel), initrd: file(&self.initrd), append: text(&self.append), network: self.network,
            bridge: if self.bridged { self.bridge.clone() } else { String::new() },
            forwards: self.forwards.iter().map(|f| Ok(Forward {
                address: match (f.everybody, f.address.as_str()) { (true, _) => "0.0.0.0".into(), (false, "0.0.0.0") => String::new(), (false, a) => a.into() },
                host: port(&f.host)?, guest: port(&f.guest)?,
            })).collect::<Result<_, String>>()?,
            shares: self.shares.iter().map(|s| Share { name: text(&s.name), folder: file(&s.folder).unwrap_or_default() }).collect(),
            level: self.level.read(cx).selected_index(cx).filter(|i| i.row > 0).map_or(String::new(), |i| LEVELS[i.row][7..].into()),
            quick_x87: self.quick_x87,
        };
        m.check()?;
        Ok((m, new))
    }
    /// Makes the new disks and writes the settings.
    pub fn save(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let (mut m, new) = self.machine(cx)?;
        let folder = self.store.folder(&self.id);
        for (k, size) in new {
            let name = (1..).map(|n| if n == 1 { "disk.raw".to_string() } else { format!("disk-{n}.raw") }).find(|n| !folder.join(n).exists()).unwrap();
            make_disk(&folder.join(&name), size << 10).map_err(|e| format!("{name}: {e}"))?;
            m.disks[k].file = name.into()
        }
        if m != self.before { self.store.save(&self.id, &m).map_err(|e| format!("The settings cannot be saved: {e}"))? }
        cx.emit(Saved);
        Ok(())
    }

    fn general(&self, cx: &App) -> Div {
        v_flex().gap_3()
            .child(line("Name", cx, Input::new(&self.name).id("Name").aria_label("Name")))
            .child(line("Notes", cx, Textarea::new(&self.notes)))
            .child(line("Folder", cx, div().pt_1p5().text_sm().child(self.store.folder(&self.id).display().to_string())))
    }
    fn system(&self, cx: &mut Context<Self>) -> Div {
        v_flex().gap_3()
            .child(line("Memory", cx, self.memory.clone()))
            .child(line("Processors", cx, self.processors.clone()))
            .when(cfg!(target_arch = "aarch64"), |d| d
                .child(line("x86-64 level", cx, v_flex().gap_1().child(Select::new(&self.level)).child(remark("What a machine for x86-64 finds. v3 has AVX2. Others do not have this.", cx))))
                .child(line("x87", cx, Checkbox::new("quick-x87").label("Calculate with 64 bits: faster, and a little less exact").checked(self.quick_x87).on_click(cx.listener(|s, on: &bool, _, cx| { s.quick_x87 = *on; cx.notify() })))))
            .child(line("Kernel", cx, self.kernel.clone()))
            .child(line("Initrd", cx, self.initrd.clone()))
            .child(line("Linux options", cx, v_flex().gap_1().child(Input::new(&self.append).id("Linux options").aria_label("Linux options")).child(remark("With a kernel the machine starts that, and no boot loader of a disk.", cx))))
    }
    fn storage(&self, cx: &mut Context<Self>) -> Div {
        let count = self.disks.len();
        v_flex().gap_3()
            .child(remark("The machine starts from the first disk or CD that has a system.", cx))
            .children(self.disks.iter().enumerate().map(|(k, r)| {
                let number = r.number;
                h_flex().w_full().gap_2().items_start()
                    .child(div().pt_2().child(Icon::new(IconName::HardDrive).text_color(cx.theme().muted_foreground)))
                    .child(div().flex_1().min_w_0().child(match &r.source {
                        Source::File(f) => f.clone().into_any_element(),
                        Source::New(size) => h_flex().gap_2().text_sm().child("New disk with").child(div().w(px(80.)).child(Input::new(size).id(("new-disk", number)).aria_label("Size in GB"))).child("GB. It only takes the room that is used.").into_any_element(),
                    }))
                    .child(div().w(px(140.)).flex_none().child(Select::new(&r.access)))
                    .child(Button::new(("up", number)).icon(IconName::ArrowUp).ghost().tooltip("Before the one above").disabled(k == 0).on_click(cx.listener(move |s, _, _, cx| { s.disks.swap(k - 1, k); cx.notify() })))
                    .child(Button::new(("remove-disk", number)).icon(IconName::Close).ghost().tooltip("Take it out. The file stays").on_click(cx.listener(move |s, _, _, cx| { s.disks.retain(|r| r.number != number); cx.notify() })))
            }))
            .when(count == 0, |d| d.child(div().text_sm().child("There is no disk.")))
            .child(h_flex().gap_2()
                .child(Button::new("add-disk").icon(IconName::Plus).label("Disk or CD").on_click(cx.listener(|s, _, window, cx| { s.add_disk(None, window, cx); cx.notify() })))
                .child(Button::new("new-disk").icon(IconName::Plus).label("New disk").on_click(cx.listener(|s, _, window, cx| { s.add_new_disk(window, cx); cx.notify() }))))
    }
    fn network(&self, cx: &mut Context<Self>) -> Div {
        v_flex().gap_3()
            .child(Checkbox::new("network").label("The machine has a network card").checked(self.network).on_click(cx.listener(|s, on: &bool, _, cx| { s.network = *on; cx.notify() })))
            .when(self.network, |d| d
                .child(line("Attached to", cx, v_flex().gap_2().pt_1p5()
                    .child(Radio::new("nat").label("NAT").checked(!self.bridged).on_click(cx.listener(|s, _: &bool, _, cx| { s.bridged = false; cx.notify() })))
                    .child(Radio::new("bridge").label("Bridge").checked(self.bridged).on_click(cx.listener(|s, _: &bool, _, cx| {
                        s.bridged = true;
                        s.networks = networks();
                        if s.bridge.is_empty() && let Some(n) = s.networks.first() { s.bridge = n.0.clone() }
                        cx.notify()
                    }))))))
            .map(|d| if !self.network { d } else if self.bridged { self.bridges(d, cx) } else { self.ports(d, cx) })
    }
    /// What the machine can be connected to itself.
    fn bridges(&self, d: Div, cx: &mut Context<Self>) -> Div {
        // One that was chosen stays, also while it is not there.
        let gone = (!self.bridge.is_empty() && !self.networks.iter().any(|n| n.0 == self.bridge)).then(|| (self.bridge.clone(), None, true));
        let all: Vec<_> = self.networks.iter().map(|(n, k, may)| (n.clone(), Some(*k), *may)).chain(gone).collect();
        let none = all.is_empty();
        d.child(remark("The machine is a computer of its own on the network of this one, and gets its address there.", cx))
            .when(none, |d| d.child(div().text_sm().child("This computer has no network for that. It takes a network card with a cable, or a bridge. A wireless card cannot do it.")))
            .children(all.into_iter().map(|(name, kind, may)| {
                let what = match kind { Some(Kind::Bridge) => "a bridge", Some(Kind::Card) => "a network card", None => "not there now" };
                let (chosen, asked) = (name.clone(), name.clone());
                h_flex().gap_2().min_h(px(32.)).text_sm()
                    .child(Radio::new(SharedString::from(format!("on-{name}"))).label(format!("{name}, {what}")).checked(self.bridge == name)
                        .on_click(cx.listener(move |s, _: &bool, _, cx| { s.bridge = chosen.clone(); cx.notify() })))
                    .when(!may, |d| d.child(Button::new(SharedString::from(format!("allow-{name}"))).label("Allow…").tooltip("An administrator has to allow it once").on_click(cx.listener(move |s, _, _, cx| s.allow(asked.clone(), cx)))))
            }))
            .when(self.networks.iter().any(|n| n.0 == self.bridge && n.1 == Kind::Card), |d| d.child(remark("On a card, the machine and this computer do not reach each other, only all others. On a bridge they do.", cx)))
    }
    /// Asks for the password of an administrator, and writes the rule.
    fn allow(&mut self, name: String, cx: &mut Context<Self>) {
        self.wrong = None;
        cx.spawn(async move |this, cx| {
            let by_hand = format!("In a terminal: sudo sphyrna bridge {name}");
            let done = cx.background_spawn(async move { std::process::Command::new("pkexec").arg(crate::keeper::sphyrna()).args(["bridge", &name]).stdin(std::process::Stdio::null()).output() }).await;
            let _ = this.update(cx, |s, cx| {
                s.networks = networks();
                s.wrong = match done {
                    Ok(o) if o.status.success() => None,
                    Ok(o) => Some(format!("{} {by_hand}", String::from_utf8_lossy(&o.stderr).trim())),
                    Err(_) => Some(format!("There is no pkexec here to ask for a password. {by_hand}")),
                };
                cx.notify()
            });
        }).detach()
    }
    /// The ways into a machine behind this computer.
    fn ports(&self, d: Div, cx: &mut Context<Self>) -> Div {
        d.child(remark("The machine reaches what this computer reaches. To reach the machine, lead ports of this computer to it:", cx))
            .children(self.forwards.iter().map(|r| {
                let number = r.number;
                h_flex().gap_2().text_sm()
                    .child("Port").child(div().w(px(84.)).flex_none().child(Input::new(&r.host).id(("host-port", number)).aria_label("Port of this computer")))
                    .child("to the machine's port").child(div().w(px(84.)).flex_none().child(Input::new(&r.guest).id(("guest-port", number)).aria_label("Port of the machine")))
                    .child(Checkbox::new(("everybody", number)).label("For others too").checked(r.everybody).on_click(cx.listener(move |s, on: &bool, _, cx| {
                        if let Some(r) = s.forwards.iter_mut().find(|r| r.number == number) { r.everybody = *on }
                        cx.notify()
                    })))
                    .child(div().flex_1())
                    .child(Button::new(("remove-port", number)).icon(IconName::Close).ghost().tooltip("Remove").on_click(cx.listener(move |s, _, _, cx| { s.forwards.retain(|r| r.number != number); cx.notify() })))
            }))
            .child(h_flex().child(Button::new("add-port").icon(IconName::Plus).label("Port").on_click(cx.listener(|s, _, window, cx| { s.add_forward(None, window, cx); cx.notify() }))))
    }
    fn folders(&self, cx: &mut Context<Self>) -> Div {
        v_flex().gap_3()
            .child(remark("Folders of this computer that the machine can use. In the machine, as root: mount -t virtiofs NAME /mnt", cx))
            .children(self.shares.iter().map(|r| {
                let number = r.number;
                h_flex().w_full().gap_2().items_start()
                    .child(div().w(px(130.)).child(Input::new(&r.name).id(("share-name", number)).aria_label("Name of the shared folder")))
                    .child(div().flex_1().min_w_0().child(r.folder.clone()))
                    .child(Button::new(("remove-share", number)).icon(IconName::Close).ghost().tooltip("Remove").on_click(cx.listener(move |s, _, _, cx| { s.shares.retain(|r| r.number != number); cx.notify() })))
            }))
            .child(h_flex().child(Button::new("add-share").icon(IconName::Plus).label("Shared folder").on_click(cx.listener(|s, _, window, cx| { s.add_share(None, window, cx); cx.notify() }))))
    }
}
impl Render for Settings {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = match self.page { Page::General => self.general(cx), Page::System => self.system(cx), Page::Storage => self.storage(cx), Page::Network => self.network(cx), Page::Shares => self.folders(cx) };
        v_flex().size_full().gap_3()
            .child(h_flex().flex_1().min_h_0().w_full().gap_4().items_start()
                .child(v_flex().w(px(150.)).flex_none().gap_1().children(Page::ALL.map(|p| {
                    let b = Button::new(SharedString::from(format!("page-{}", p.name()))).accessibility_label(p.name()).w_full().px_2()
                        .child(h_flex().w(px(130.)).gap_2().child(Icon::new(p.icon())).child(p.name())).on_click(cx.listener(move |s, _, _, cx| { s.page = p; cx.notify() }));
                    if p == self.page { b.secondary() } else { b.ghost() }
                })))
                .child(div().id("page").flex_1().min_w_0().h_full().overflow_y_scroll().px_1().child(page)))
            .when_some(self.wrong.clone(), |d, w| d.child(wrong(w, cx)))
            .child(h_flex().w_full().gap_2()
                .child(div().flex_1().when(self.running, |d| d.child(remark("The machine is running. Changes are for its next start.", cx))))
                .child(Button::new("cancel").label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                .child(Button::new("save").label("OK").primary().on_click(cx.listener(|s, _, window, cx| match s.save(cx) {
                    Ok(()) => window.close_dialog(cx),
                    Err(e) => { s.wrong = Some(e); cx.notify() }
                }))))
    }
}
