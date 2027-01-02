//! The dialog that makes a machine.
use crate::form::{Amount, FileField, computer, line, remark, wrong};
use crate::machine::{Access, Disk, Kind, LEAST_MEMORY, MOST_PROCESSORS, Machine, Store, kind, make_disk, system_on};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// A machine was made, and whether it is to start.
pub struct Made { pub id: String, pub start: bool }
pub struct NewMachine {
    store: Store,
    name: Entity<InputState>,
    /// The name was typed, and not made from that of the file.
    named: bool,
    from: Entity<FileField>,
    disk: bool,
    size: Entity<InputState>,
    memory: Entity<Amount>,
    processors: Entity<Amount>,
    start: bool,
    wrong: Option<String>,
    _changes: [Subscription; 2],
}
impl EventEmitter<Made> for NewMachine {}

impl NewMachine {
    pub fn open(store: &Store, window: &mut Window, cx: &mut App) -> Entity<NewMachine> {
        let n = cx.new(|cx| NewMachine::new(store.clone(), window, cx));
        let shown = n.clone();
        window.open_dialog(cx, move |d, _, _| d.title("New machine").w(px(620.)).overlay_closable(false).child(shown.clone()));
        n
    }
    pub fn new(store: Store, window: &mut Window, cx: &mut Context<Self>) -> NewMachine {
        let (processors, memory) = computer();
        let processors = processors.min(MOST_PROCESSORS as u64);
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Debian"));
        let from = cx.new(|cx| FileField::new("Start from", "", false, true, window, cx));
        let changes = [
            cx.subscribe_in(&name, window, |n, i, e: &InputEvent, window, cx| if let InputEvent::Change = e && i.read(cx).focus_handle(cx).is_focused(window) { n.named = !i.read(cx).value().is_empty() }),
            cx.subscribe_in(&from, window, |n, _, _: &(), window, cx| n.chosen(window, cx)),
        ];
        NewMachine {
            store, name, named: false, from, disk: true, size: cx.new(|cx| InputState::new(window, cx).default_value("20")),
            memory: cx.new(|cx| Amount::new("Memory", "MB", (memory / 4).next_multiple_of(256).clamp(512, 4096), LEAST_MEMORY, memory, 64, window, cx)),
            processors: cx.new(|cx| Amount::new("Processors", "", processors, 1, processors, 1, window, cx)),
            start: true, wrong: None, _changes: changes,
        }
    }
    /// What a file is says what else is needed.
    fn chosen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(file) = self.from.read(cx).path(cx) else { return };
        let k = kind(&file);
        if k == Kind::Missing { return }
        self.disk = k != Kind::Disk;
        if !self.named && let Some(s) = file.file_stem() { let s = s.to_string_lossy().into_owned(); self.name.update(cx, |n, cx| n.set_value(s, window, cx)) }
        cx.notify()
    }
    pub fn make(&mut self, cx: &mut Context<Self>) -> Result<String, String> {
        let mut m = Machine {
            name: self.name.read(cx).value().trim().into(), memory: self.memory.read(cx).value(cx)?, processors: self.processors.read(cx).value(cx)? as usize, ..Machine::default()
        };
        let size: u64 = self.size.read(cx).value().trim().parse().ok().filter(|n| (1..=16384).contains(n)).ok_or("The size of the disk is a number of GB, from 1 to 16384")?;
        // Before the CD, so that it is started as soon as something is installed there.
        if self.disk { m.disks.push(Disk { file: "disk.raw".into(), access: Access::Write }) }
        let from = self.from.read(cx).path(cx).ok_or("Choose what the machine starts from: a CD, a disk or a kernel")?;
        match kind(&from) {
            Kind::Missing => return Err(format!("{}: there is no such file", from.display())),
            Kind::Foreign(f) => return Err(format!("sphyrna cannot read the format {f}")),
            Kind::Kernel => m.kernel = Some(from),
            Kind::Cd | Kind::Disk if system_on(&from).is_none() => return Err("No machine can start from this: it has no boot loader for UEFI".into()),
            Kind::Cd => m.disks.push(Disk { file: from, access: Access::Read }),
            Kind::Disk => m.disks.insert(0, Disk { file: from, access: Access::Write }),
        }
        m.check()?;
        let id = self.store.make(&m.name).map_err(|e| format!("{}: {e}", self.store.root.display()))?;
        let done = if self.disk { make_disk(&self.store.folder(&id).join("disk.raw"), size << 10) } else { Ok(()) };
        done.and_then(|()| self.store.save(&id, &m)).map_err(|e| { let _ = self.store.remove(&id, &m, true); format!("The machine cannot be made: {e}") })?;
        cx.emit(Made { id: id.clone(), start: self.start });
        Ok(id)
    }
}
impl Render for NewMachine {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex().w_full().gap_3()
            .child(line("Start from", cx, v_flex().gap_1().child(self.from.clone())
                .when(self.from.read(cx).path(cx).is_none(), |d| d.child(remark("The image of a CD or a disk, for x86-64 or arm64, or a Linux kernel", cx)))))
            .child(line("Name", cx, Input::new(&self.name).id("Name").aria_label("Name")))
            .child(line("Hard disk", cx, h_flex().gap_2().min_h(px(32.))
                .child(Checkbox::new("disk").label("A new disk").checked(self.disk).on_click(cx.listener(|n, on: &bool, _, cx| { n.disk = *on; cx.notify() })))
                .when(self.disk, |d| d.child(div().w(px(80.)).child(Input::new(&self.size).id("Size").aria_label("Size in GB"))).child(div().text_sm().child("GB")).child(remark("It only takes the room that is used", cx)))))
            .child(line("Memory", cx, self.memory.clone()))
            .child(line("Processors", cx, self.processors.clone()))
            .when_some(self.wrong.clone(), |d, w| d.child(wrong(w, cx)))
            .child(h_flex().w_full().gap_2().pt_2()
                .child(Checkbox::new("start").label("Start it now").checked(self.start).on_click(cx.listener(|n, on: &bool, _, cx| { n.start = *on; cx.notify() })))
                .child(div().flex_1())
                .child(Button::new("cancel").label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                .child(Button::new("make").label("Make").primary().on_click(cx.listener(|n, _, window, cx| match n.make(cx) {
                    Ok(_) => window.close_dialog(cx),
                    Err(e) => { n.wrong = Some(e); cx.notify() }
                }))))
    }
}
