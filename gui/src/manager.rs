//! The main window: all machines at the left, and what the chosen one is at the right.
use crate::console::{Console, UNSAVED, ask};
use crate::form::remark;
use crate::keeper::{self, LOG, OLD_LOG, plain};
use crate::link::{self, End, Order, Status};
use crate::machine::{Access, Machine, SETTINGS, Store, bytes, size as file_size, spelled};
use crate::new::{Made, NewMachine};
use crate::process::{Used, used};
use crate::settings::{Page, Saved, Settings};
use crate::terminal::{Changed, Terminal};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::tab::{Tab, TabBar};
use gpui_kit::base::InteractiveElementExt as _;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// What is chosen at the left.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Chosen { Home, Machine(String) }

/// What is known about a machine from looking at its files and its keeper.
#[derive(Clone, Debug, PartialEq)]
struct Entry {
    id: String,
    machine: Result<Machine, String>,
    status: Option<Status>,
    failure: Option<End>,
    architecture: Option<&'static str>,
    /// The sizes of its disks, and how much of that is used.
    disks: Vec<Option<(u64, u64)>>,
}
impl Entry {
    fn name(&self) -> String { self.machine.as_ref().map_or(self.id.clone(), |m| m.name.clone()) }
    fn state(&self) -> State {
        match (&self.status, &self.failure) { (Some(s), _) if s.paused => State::Paused, (Some(_), _) => State::Running, (None, Some(_)) => State::Failed, _ => State::Off }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State { Off, Starting, Running, Paused, Failed }
impl State {
    fn name(self) -> &'static str { match self { State::Off => "Powered off", State::Starting => "Starting", State::Running => "Running", State::Paused => "Paused", State::Failed => "Stopped with an error" } }
    fn colour(self, cx: &App) -> Hsla {
        let t = cx.theme();
        match self { State::Off => t.muted_foreground.opacity(0.5), State::Starting | State::Running => t.success, State::Paused => t.warning, State::Failed => t.danger }
    }
}
/// Looks at everything. This takes a moment, and is not for the thread that draws.
fn look(store: &Store) -> Vec<Entry> {
    store.all().into_iter().map(|(id, machine)| {
        let folder = store.folder(&id);
        let m = machine.as_ref().ok();
        Entry {
            status: link::status(&link::socket(&folder, &id)).filter(|s| s.process != 0), failure: keeper::failure(&folder),
            architecture: m.and_then(|m| m.architecture(&folder)), disks: m.map_or(vec![], |m| m.disks.iter().map(|d| file_size(&folder.join(&d.file))).collect()),
            id, machine,
        }
    }).collect()
}

pub struct Manager {
    store: Store,
    machines: Vec<Entry>,
    chosen: Chosen,
    /// Shows the log, and not the details.
    log: bool,
    log_text: SharedString,
    /// Those that were told to start, and when.
    starting: HashMap<String, Instant>,
    windows: HashMap<String, (AnyWindowHandle, WeakEntity<Console>)>,
    preview: Option<(String, Entity<Terminal>, Subscription)>,
    /// The chosen machine's use of this computer: what it had used when, and the part of one processor since the last time.
    used: Option<(u32, Instant, Used, f32)>,
    _look: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl Manager {
    pub fn open(store: Store, cx: &mut App) -> Task<Result<(AnyWindowHandle, Entity<Manager>)>> {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(1000.), px(680.)), cx))), window_min_size: Some(size(px(720.), px(460.))),
            ..crate::title::options()
        };
        gpui_kit::open_window(options, cx, move |window, cx| {
            window.set_window_title("sphyrna");
            cx.new(|cx| Manager::new(store, window, cx))
        })
    }
    pub fn new(store: Store, window: &mut Window, cx: &mut Context<Self>) -> Manager {
        let s = store.clone();
        let looking = cx.spawn_in(window, async move |this, cx| loop {
            let s = s.clone();
            let found = cx.background_spawn(async move { look(&s) }).await;
            if this.update_in(cx, |m, window, cx| m.found(found, window, cx)).is_err() { return }
            cx.background_executor().timer(Duration::from_secs(1)).await
        });
        let machines = look(&store);
        let chosen = machines.first().map_or(Chosen::Home, |e| Chosen::Machine(e.id.clone()));
        Manager {
            store, machines, chosen, log: false, log_text: "".into(), starting: HashMap::new(), windows: HashMap::new(), preview: None, used: None,
            _look: looking, _subscriptions: vec![],
        }
    }
    fn found(&mut self, machines: Vec<Entry>, window: &mut Window, cx: &mut Context<Self>) {
        let changed = self.machines != machines;
        self.machines = machines;
        if let Chosen::Machine(id) = &self.chosen && !self.machines.iter().any(|e| e.id == *id) { self.chosen = Chosen::Home }
        let mut words = vec![];
        self.starting.retain(|id, since| {
            let Some(e) = self.machines.iter().find(|e| e.id == *id) else { return false };
            if e.status.is_some() { return false }
            let late = since.elapsed() > Duration::from_secs(10);
            // A failure from before is removed when the keeper begins.
            if let Some(f) = e.failure.clone().filter(|_| since.elapsed() > Duration::from_millis(700)) { words.push((id.clone(), e.name(), f)); return false }
            !late
        });
        for (id, name, f) in words {
            if let Some(c) = self.windows.get(&id).and_then(|w| w.1.upgrade()) { c.update(cx, |c, cx| c.failed(f, cx)) }
            else { window.push_notification(Notification::error(f.words).title(format!("{name} did not start")), cx) }
        }
        self.measure();
        self.follow(cx);
        if self.log { self.read_log() }
        if changed || self.used.is_some() || self.log { cx.notify() }
    }
    fn entry(&self) -> Option<&Entry> { if let Chosen::Machine(id) = &self.chosen { self.machines.iter().find(|e| e.id == *id) } else { None } }
    fn state(&self, e: &Entry) -> State { if e.status.is_none() && self.starting.contains_key(&e.id) { State::Starting } else { e.state() } }
    fn socket(&self, id: &str) -> PathBuf { link::socket(&self.store.folder(id), id) }

    fn measure(&mut self) {
        let process = self.entry().and_then(|e| e.status.as_ref()).map(|s| s.process);
        let now = process.and_then(|p| Some((p, used(p)?)));
        self.used = now.map(|(p, u)| {
            let part = self.used.filter(|b| b.0 == p).map_or(0., |b| u.time.saturating_sub(b.2.time) as f32 / (b.1.elapsed().as_secs_f32() * 100.).max(1.));
            (p, Instant::now(), u, part)
        })
    }
    /// The small picture of the console shows the chosen machine, as long as that runs.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let want = self.entry().filter(|e| e.status.is_some()).map(|e| e.id.clone());
        if self.preview.as_ref().is_some_and(|p| Some(&p.0) == want.as_ref() && p.1.read(cx).connected()) { return }
        self.preview = want.and_then(|id| {
            let t = cx.new(|cx| Terminal::new(true, cx));
            t.update(cx, |t, cx| t.connect(&self.socket(&id), cx)).ok()?;
            let s = cx.subscribe(&t, |_, _, _: &Changed, cx| cx.notify());
            Some((id, t, s))
        })
    }
    fn choose(&mut self, c: Chosen, cx: &mut Context<Self>) {
        self.chosen = c;
        self.used = None;
        self.measure();
        self.follow(cx);
        if self.log { self.read_log() }
        cx.notify()
    }
    fn read_log(&mut self) {
        let Chosen::Machine(id) = &self.chosen else { return };
        let folder = self.store.folder(id);
        // Of a machine that has not said anything yet, the time before is more interesting.
        let all = [LOG, OLD_LOG].iter().find_map(|f| tail(&folder.join(f)).filter(|t| !t.trim().is_empty()));
        self.log_text = all.unwrap_or_else(|| "Nothing was on the console yet.".into()).into()
    }

    /// Starts a machine and opens its window, or only shows it if it runs.
    pub fn start(&mut self, id: &str, show: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self.machines.iter().find(|e| e.id == id) else { return };
        let (Ok(m), runs) = (e.machine.clone(), e.status.is_some()) else { return };
        if !runs && !self.starting.contains_key(id) {
            if let Err(e) = m.check().and_then(|()| keeper::start(id).map_err(|e| e.to_string())) {
                return window.push_notification(Notification::error(e).title(format!("{} did not start", m.name)), cx)
            }
            self.starting.insert(id.into(), Instant::now());
        }
        cx.notify();
        if !show { return }
        if let Some((w, _)) = self.windows.get(id) && w.update(cx, |_, window, _| window.activate_window()).is_ok() { return }
        let open = Console::open(&self.store, id, m, cx);
        let id = id.to_string();
        cx.spawn(async move |this, cx| {
            let (w, c) = open.await?;
            this.update(cx, |m, _| m.windows.insert(id, (w, c.downgrade())))?;
            anyhow_ok()
        }).detach_and_log_err(cx)
    }
    fn tell(&self, id: &str, o: Order, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(e) = link::tell(&self.socket(id), o) { window.push_notification(Notification::error(e.to_string()).title("The machine does not answer"), cx) }
    }
    fn settings(&mut self, id: &str, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self.machines.iter().find(|e| e.id == id) else { return };
        let Ok(m) = e.machine.clone() else { return };
        let s = Settings::open(&self.store, id, m, e.status.is_some(), page, window, cx);
        self._subscriptions = vec![cx.subscribe_in(&s, window, |this, _, _: &Saved, window, cx| this.again(window, cx))];
    }
    pub fn make(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let n = NewMachine::open(&self.store, window, cx);
        self._subscriptions = vec![cx.subscribe_in(&n, window, |this, _, made: &Made, window, cx| {
            this.again(window, cx);
            this.choose(Chosen::Machine(made.id.clone()), cx);
            if made.start { this.start(&made.id, true, window, cx) }
        })];
    }
    /// Looks at once, as something was changed here.
    fn again(&mut self, window: &mut Window, cx: &mut Context<Self>) { let f = look(&self.store); self.found(f, window, cx); cx.notify() }
    fn remove(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(e) = self.machines.iter().find(|e| e.id == id).filter(|e| e.status.is_none()) else { return };
        let m = e.machine.clone().unwrap_or_default();
        let (id, name, own, folder) = (id.to_string(), e.name(), self.store.own_disks(id, &m), self.store.folder(id));
        let files = Rc::new(Cell::new(false));
        let this = cx.entity();
        window.open_dialog(cx, move |d, _, cx| {
            let (this, id, m, all) = (this.clone(), id.clone(), m.clone(), files.clone());
            let check = files.clone();
            d.title(format!("Remove {name}?")).w(px(500.)).child(v_flex().gap_4()
                .child(if own.is_empty() { "Its settings are deleted. Its disks are elsewhere, and stay there.".to_string() } else { format!("Its settings are deleted. Its disks stay in {}, if you do not want them deleted too.", folder.display()) })
                .when(!own.is_empty(), |d| d.child(Checkbox::new("files").label(format!("Delete {} too, with everything that is on {}", names(&own), if own.len() == 1 { "it" } else { "them" })).checked(files.get())
                    .on_click(move |on: &bool, window, _| { check.set(*on); window.refresh() })))
                .child(remark("This cannot be undone.", cx))
                .child(h_flex().gap_2().justify_end()
                    .child(Button::new("cancel").label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(Button::new("yes").label("Remove").danger().on_click(move |_, window, cx| {
                        window.close_dialog(cx);
                        this.update(cx, |t, cx| {
                            if let Err(e) = t.store.remove(&id, &m, all.get()) { window.push_notification(Notification::error(e.to_string()).title("The machine cannot be removed"), cx) }
                            t.again(window, cx)
                        })
                    }))))
        });
    }
}
fn anyhow_ok() -> Result<()> { Ok(()) }
fn names(files: &[PathBuf]) -> String { files.iter().filter_map(|f| f.file_name()).map(|f| f.to_string_lossy().into_owned()).collect::<Vec<_>>().join(", ") }
/// The end of a console's file, as text.
fn tail(file: &std::path::Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(file).ok()?;
    let long = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(long.saturating_sub(64 << 10))).ok()?;
    let mut b = vec![];
    f.take(64 << 10).read_to_end(&mut b).ok()?;
    let text = plain(&b);
    let lines: Vec<_> = text.lines().map(str::trim_end).collect();
    Some(lines[lines.len().saturating_sub(500)..].join("\n"))
}

/// A square with the kind of computer that a machine is.
fn badge(architecture: Option<&str>, high: f32, cx: &App) -> Div {
    let (text, colour) = match architecture { Some("aarch64") => ("arm", cx.theme().green), Some(_) => ("x86", cx.theme().blue), None => ("?", cx.theme().muted_foreground) };
    div().size(px(high)).flex_none().rounded(px(high / 5.)).bg(colour.opacity(0.16)).text_color(colour).flex().items_center().justify_center()
        .font_weight(FontWeight::BOLD).text_size(px(high * 0.34)).child(text)
}
/// A part of the details, which opens its page of the settings.
fn card(title: &'static str, icon: impl Into<Icon>, open: Option<Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>>, rows: Vec<(String, String)>, cx: &App) -> Div {
    v_flex().w_full().rounded_lg().border_1().border_color(cx.theme().border)
        .child(h_flex().px_3().py_2().gap_2().border_b_1().border_color(cx.theme().border).bg(cx.theme().muted.opacity(0.4)).rounded_t_lg().text_sm().font_weight(FontWeight::SEMIBOLD)
            .child(icon.into().small()).child(div().flex_1().child(title))
            .when_some(open, |d, f| d.child(Button::new(title).icon(IconName::Settings2).ghost().xsmall().tooltip("Change").on_click(f))))
        .child(v_flex().px_3().py_2().gap_1().text_sm().children(rows.into_iter().map(|(a, b)| h_flex().items_start().gap_3()
            .child(div().w(px(120.)).flex_none().text_color(cx.theme().muted_foreground).child(a)).child(div().flex_1().min_w_0().child(b)))))
}

impl Manager {
    /// A button with its name below the icon.
    fn tool(id: &'static str, icon: impl Into<Icon>, colour: Hsla, label: &'static str, off: bool) -> Button {
        Button::new(id).ghost().h(px(54.)).px_3().disabled(off).accessibility_label(label)
            .child(v_flex().items_center().gap_1().child(icon.into().size(px(22.)).text_color(if off { colour.opacity(0.4) } else { colour })).child(div().text_xs().child(label)))
    }
    fn tools(&self, cx: &mut Context<Self>) -> Div {
        let t = cx.theme();
        let (plain, green, red, blue) = (t.foreground, t.success, t.danger, t.blue);
        let e = self.entry().cloned();
        let good = e.as_ref().is_some_and(|e| e.machine.is_ok());
        let state = e.as_ref().map(|e| self.state(e));
        let on = matches!(state, Some(State::Running | State::Paused));
        let id = e.as_ref().map(|e| e.id.clone()).unwrap_or_default();
        let row = h_flex().w_full().px_2().py_1().gap_1().border_b_1().border_color(cx.theme().border)
            .child(Self::tool("new", IconName::Plus, blue, "New", false).on_click(cx.listener(|m, _, window, cx| m.make(window, cx))))
            .child(div().w_px().h(px(36.)).bg(cx.theme().border));
        let (a, b, c, d) = (id.clone(), id.clone(), id.clone(), id);
        let more = Self::menu(cx.entity(), c, state);
        row.child(Self::tool("settings", IconName::Settings, plain, "Settings", !good).on_click(cx.listener(move |m, _, window, cx| m.settings(&a, Page::General, window, cx))))
            .child(Self::tool("remove", Icon::new(crate::Extra::Trash), plain, "Remove", e.is_none() || !matches!(state, Some(State::Off | State::Failed))).on_click(cx.listener(move |m, _, window, cx| m.remove(&d, window, cx))))
            .child(if on { Self::tool("show", Icon::new(crate::Extra::Monitor), green, "Show", false) } else { Self::tool("start", IconName::Play, green, "Start", !good || state == Some(State::Starting)) }
                .on_click(cx.listener(move |m, _, window, cx| m.start(&b, true, window, cx))))
            .child(Self::tool("machine", Icon::new(crate::Extra::Power), red, "Machine", !good).dropdown_menu(more))
    }
    /// What can be done with a machine, for the button and for the other key of the mouse.
    fn menu(this: Entity<Manager>, id: String, state: Option<State>) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        move |menu, _, _| {
            let on = matches!(state, Some(State::Running | State::Paused));
            let item = |label: &'static str, icon: Icon, off: bool, f: fn(&mut Manager, &str, &mut Window, &mut Context<Manager>)| {
                let (this, id) = (this.clone(), id.clone());
                PopupMenuItem::new(label).icon(icon).disabled(off).on_click(move |_, window, cx| this.update(cx, |m, cx| f(m, &id, window, cx)))
            };
            let start_off = on || state == Some(State::Starting);
            menu.item(item("Start", IconName::Play.into(), start_off, |m, id, window, cx| m.start(id, true, window, cx)))
                .item(item("Start without a window", IconName::SquareTerminal.into(), start_off, |m, id, window, cx| m.start(id, false, window, cx)))
                .item(item("Show", Icon::new(crate::Extra::Monitor), !on, |m, id, window, cx| m.start(id, true, window, cx)))
                .separator()
                .item(if state == Some(State::Paused) { item("Go on", IconName::Play.into(), false, |m, id, window, cx| m.tell(id, Order::Resume, window, cx)) }
                    else { item("Pause", IconName::Pause.into(), !on, |m, id, window, cx| m.tell(id, Order::Pause, window, cx)) })
                .item(item("Reset…", IconName::RotateCw.into(), !on, |_, id, window, cx| Self::sure("Reset the machine?", "Reset", Order::Reset, id, window, cx)))
                .item(item("Power off…", Icon::new(crate::Extra::Power), !on, |_, id, window, cx| Self::sure("Power off the machine?", "Power off", Order::Off, id, window, cx)))
                .separator()
                .item(item("Settings…", IconName::Settings.into(), false, |m, id, window, cx| m.settings(id, Page::General, window, cx)))
                .item(item("Open its folder", IconName::FolderOpen.into(), false, |m, id, _, cx| cx.open_with_system(&m.store.folder(id))))
                .item(item("Remove…", Icon::new(crate::Extra::Trash), start_off, |m, id, window, cx| m.remove(id, window, cx)))
        }
    }
    fn sure(what: &'static str, yes: &'static str, o: Order, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (m, id) = (cx.entity(), id.to_string());
        ask(what, UNSAVED.into(), yes, window, cx, move |window, cx| m.update(cx, |m, cx| m.tell(&id, o.clone(), window, cx)))
    }

    fn row(&self, id: impl Into<ElementId>, c: Chosen, icon: AnyElement, name: String, state: Option<(String, Hsla)>, cx: &mut Context<Self>) -> Stateful<Div> {
        let on = self.chosen == c;
        h_flex().id(id).w_full().px_2().py_1p5().gap_2p5().rounded_md().cursor_pointer()
            .when(on, |d| d.bg(cx.theme().list_active)).when(!on, |d| d.hover(|s| s.bg(cx.theme().list_hover)))
            .child(icon)
            .child(v_flex().flex_1().min_w_0().child(div().text_sm().font_weight(FontWeight::MEDIUM).truncate().child(name))
                .when_some(state, |d, (text, colour)| d.child(h_flex().gap_1p5().text_xs().text_color(cx.theme().muted_foreground).child(div().size(px(7.)).rounded_full().bg(colour)).child(text))))
            .on_click(cx.listener(move |m, _, _, cx| m.choose(c.clone(), cx)))
    }
    fn list(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let small = |i: IconName, cx: &App| div().size(px(32.)).flex_none().flex().items_center().justify_center().child(Icon::new(i).text_color(cx.theme().muted_foreground)).into_any_element();
        let house = small(IconName::LayoutDashboard, cx);
        v_flex().id("machines").w(px(250.)).h_full().flex_none().p_2().gap_1().border_r_1().border_color(cx.theme().border).bg(cx.theme().sidebar).overflow_y_scroll()
            .child(self.row("home", Chosen::Home, house, "Home".into(), None, cx))
            .child(div().w_full().h_px().my_1().bg(cx.theme().border))
            .children(self.machines.iter().enumerate().map(|(k, e)| {
                let s = self.state(e);
                let state = match &e.machine { Ok(_) => (s.name().to_string(), s.colour(cx)), Err(_) => ("Its settings cannot be read".into(), cx.theme().danger) };
                let menu = Self::menu(cx.entity(), e.id.clone(), Some(s));
                let (id, row) = (e.id.clone(), self.row(("machine", k), Chosen::Machine(e.id.clone()), badge(e.architecture, 32., cx).into_any_element(), e.name(), Some(state), cx));
                let row = row.on_mouse_down(MouseButton::Right, { let c = Chosen::Machine(e.id.clone()); cx.listener(move |m, _, _, cx| m.choose(c.clone(), cx)) })
                    .on_double_click(cx.listener(move |m, _, window, cx| m.start(&id, true, window, cx)));
                if e.machine.is_ok() { row.context_menu(menu).into_any_element() } else { row.into_any_element() }
            }))
    }

    fn home(&self, cx: &mut Context<Self>) -> Div {
        v_flex().size_full().items_center().justify_center().gap_4().p_8()
            .child(svg().path(crate::LOGO).size(px(96.)).text_color(cx.theme().blue))
            .child(div().text_2xl().font_weight(FontWeight::BOLD).child("sphyrna"))
            .child(div().max_w(px(460.)).text_center().text_color(cx.theme().muted_foreground).child("Machines for x86-64 and arm64 on this computer. They start from the image of a CD or a disk that has a boot loader for UEFI."))
            .child(Button::new("first").label(if self.machines.is_empty() { "Make the first machine" } else { "New machine" }).icon(IconName::Plus).primary().on_click(cx.listener(|m, _, window, cx| m.make(window, cx))))
            .child(h_flex().gap_2()
                .child(Button::new("site").label("How to use sphyrna").link().on_click(|_, _, cx| cx.open_url("https://andpushkin.github.io/sphyrna/")))
                .child(remark(format!("sphyrna-gui {}", env!("CARGO_PKG_VERSION")), cx)))
    }
    fn usage(&self) -> Option<(String, String)> { self.used.map(|(_, _, u, part)| ("Uses now".into(), format!("{:.0} % of a processor, {} of memory", part * 100., bytes(u.memory)))) }

    fn details(&self, e: &Entry, cx: &mut Context<Self>) -> Div {
        let m = match &e.machine { Ok(m) => m, Err(w) => return v_flex().gap_2().child(crate::form::wrong(w.clone(), cx)).child(remark(format!("The file {SETTINGS} can be corrected with an editor."), cx)) };
        let opens = |page: Page, cx: &mut Context<Self>| -> Option<Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>> { let id = e.id.clone(); Some(Box::new(cx.listener(move |m, _, window, cx| m.settings(&id, page, window, cx)))) };
        let t = |a: &str, b: String| (a.to_string(), b);
        let s = self.state(e);
        let mut general = vec![t("Name", m.name.clone()), t("State", s.name().into()), t("Computer", e.architecture.map_or("Nothing to start from was found".into(), |a| spelled(a).into()))];
        general.extend(self.usage());
        if let Some(f) = e.failure.as_ref().filter(|_| s == State::Failed) { general.push(t("Error", f.words.clone())) }
        if !m.notes.trim().is_empty() { general.push(t("Notes", m.notes.clone())) }
        let mut system = vec![t("Memory", format!("{} MB", m.memory)), t("Processors", m.processors.to_string())];
        if let Some(k) = &m.kernel { system.push(t("Kernel", k.display().to_string())) }
        if !m.append.is_empty() { system.push(t("Linux options", m.append.clone())) }
        if !m.level.is_empty() { system.push(t("x86-64 level", m.level.clone())) }
        let storage = m.disks.iter().enumerate().map(|(k, d)| {
            let how = if d.access == Access::Write { String::new() } else { format!(", {}", d.access.name().to_lowercase()) };
            let size = match e.disks.get(k) { Some(Some((all, now))) if now + (1 << 20) < *all => format!("{}, {} used", bytes(*all), bytes(*now)), Some(Some((all, _))) => bytes(*all), _ => "the file is missing".into() };
            (format!("Disk {}", k + 1), format!("{} ({size}{how})", d.file.file_name().unwrap_or_default().to_string_lossy()))
        }).collect();
        let mut network = vec![t("Card", if !m.network { "None".into() } else if m.bridge.is_empty() { "Behind this computer (NAT)".into() } else { format!("On the network of {} (bridge)", m.bridge) })];
        if m.network && m.bridge.is_empty() { network.extend(m.forwards.iter().map(|f| (format!("Port {}", f.host), format!("to port {} of the machine{}", f.guest, if f.address == "0.0.0.0" { ", for other computers too" } else { "" })))) }
        let shares: Vec<_> = m.shares.iter().map(|s| (s.name.clone(), s.folder.display().to_string())).collect();
        let (o1, o2, o3, o4, o5) = (opens(Page::General, cx), opens(Page::System, cx), opens(Page::Storage, cx), opens(Page::Network, cx), opens(Page::Shares, cx));
        let id = e.id.clone();
        let preview = self.preview.as_ref().filter(|p| p.0 == e.id).map(|p| p.1.clone());
        v_flex().gap_3()
            .child(h_flex().gap_3().items_start()
                .child(div().flex_1().min_w_0().child(card("General", IconName::Info, o1, general, cx)))
                .child(div().id("preview").w(px(256.)).h(px(164.)).flex_none().rounded_lg().overflow_hidden().border_1().border_color(cx.theme().border).bg(rgb(0x121418))
                    .map(|d| match preview {
                        Some(p) => d.cursor_pointer().child(p).on_click(cx.listener(move |m, _, window, cx| m.start(&id, true, window, cx))),
                        None => d.flex().items_center().justify_center().text_sm().text_color(rgb(0x8a919c)).child(s.name()),
                    })))
            .child(card("System", IconName::Cpu, o2, system, cx))
            .child(card("Storage", IconName::HardDrive, o3, storage, cx))
            .child(card("Network", IconName::Network, o4, network, cx))
            .child(card("Shared folders", IconName::Folder, o5, if shares.is_empty() { vec![t("None", String::new())] } else { shares }, cx))
    }
}
impl Render for Manager {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match &self.chosen { Chosen::Home => None, Chosen::Machine(_) => self.entry().cloned().map(|e| self.details(&e, cx)) };
        let log = self.log;
        let right = match content {
            None => self.home(cx),
            Some(content) => v_flex().size_full()
                .child(h_flex().px_3().pt_2().child(TabBar::new("view").segmented().selected_index(log as usize).child(Tab::new().label("Details")).child(Tab::new().label("Log"))
                    .on_click(cx.listener(|m, k: &usize, _, cx| { m.log = *k == 1; if m.log { m.read_log() } cx.notify() }))))
                .child(div().id(if log { "log" } else { "details" }).flex_1().min_h_0().w_full().p_3().overflow_y_scroll()
                    .child(if log { div().font_family(crate::terminal::font_name(cx)).text_xs().children(self.log_text.lines().map(|l| div().min_h(px(16.)).child(l.to_string())).collect::<Vec<_>>()) } else { content })),
        };
        v_flex().size_full().bg(cx.theme().background).text_color(cx.theme().foreground)
            .child(crate::title::bar(window, div().text_sm().child("sphyrna"), |window, _| window.remove_window(), cx))
            .child(self.tools(cx))
            .child(h_flex().flex_1().min_h_0().w_full().items_start().child(self.list(cx)).child(div().flex_1().min_w_0().h_full().child(right)))
    }
}
