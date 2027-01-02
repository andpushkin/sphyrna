//! The window of one machine: its console, and the buttons that a computer has.
use crate::form::remark;
use crate::link::{self, End, Order};
use crate::machine::{Machine, Store};
use crate::terminal::{Changed, Terminal};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::PathBuf;
use std::time::Duration;

pub struct Console {
    machine: Machine,
    socket: PathBuf,
    terminal: Entity<Terminal>,
    letters: Option<f32>,
    end: Option<End>,
    _hear: Subscription,
    _connect: Task<()>,
}
impl Console {
    pub fn open(store: &Store, id: &str, m: Machine, cx: &mut App) -> Task<Result<(AnyWindowHandle, Entity<Console>)>> {
        let socket = link::socket(&store.folder(id), id);
        let bounds = Bounds::centered(None, size(px(860.), px(600.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)), window_min_size: Some(size(px(480.), px(320.))), ..crate::title::options()
        };
        gpui_kit::open_window(options, cx, move |window, cx| {
            window.set_window_title(&format!("{} – sphyrna", m.name));
            let c = cx.new(|cx| Console::new(m, socket, window, cx));
            let w = c.downgrade();
            window.on_window_should_close(cx, move |window, cx| w.update(cx, |c, cx| c.close(window, cx)).unwrap_or(true));
            c
        })
    }
    fn new(machine: Machine, socket: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Console {
        let terminal = cx.new(|cx| Terminal::new(false, cx));
        window.focus(&terminal.focus_handle(cx), cx);
        let hear = cx.subscribe_in(&terminal, window, |c, _, e: &Changed, window, cx| {
            match e {
                // What was turned off needs no window any more.
                Changed::End(e) => if e.failed { c.end = Some(e.clone()) } else { window.remove_window() },
                Changed::Status => if !c.terminal.read(cx).connected() && c.end.is_none() { c.end = Some(End { failed: true, words: "Nobody keeps the machine any more".into() }) }
            }
            cx.notify()
        });
        // The machine was started a moment ago, or is running.
        let (t, s) = (terminal.clone(), socket.clone());
        let connect = cx.spawn(async move |c, cx| {
            for _ in 0..100 {
                if t.update(cx, |t, cx| t.connect(&s, cx)).is_ok() { return }
                cx.background_executor().timer(Duration::from_millis(100)).await
            }
            let folder = c.read_with(cx, |c, _| c.socket.clone()).unwrap_or_default();
            let end = End { failed: true, words: format!("Nobody answers at {}", folder.display()) };
            let _ = c.update(cx, |c, cx| { c.end.get_or_insert(end); cx.notify() });
        });
        Console { machine, socket, terminal, letters: None, end: None, _hear: hear, _connect: connect }
    }
    /// It failed before the window could look.
    pub fn failed(&mut self, e: End, cx: &mut Context<Self>) { self.end = Some(e); cx.notify() }

    /// Whether the window can close at once. The machine does not need it.
    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.terminal.read(cx).connected() { return true }
        if window.has_active_dialog(cx) { return false }
        let (name, socket) = (self.machine.name.clone(), self.socket.clone());
        window.open_dialog(cx, move |d, _, _| {
            let socket = socket.clone();
            d.title("Close the window").w(px(460.)).child(v_flex().gap_4()
                .child(format!("{name} is running. It can go on without a window, and be shown again later."))
                .child(h_flex().gap_2().justify_end()
                    .child(Button::new("cancel").label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(Button::new("power-off").label("Power off").danger().on_click(move |_, window, cx| { let _ = link::tell(&socket, Order::Off); window.close_dialog(cx) }))
                    .child(Button::new("go-on").label("Let it run").primary().on_click(|_, window, _| window.remove_window()))))
        });
        false
    }
    fn tell(&self, o: Order, window: &mut Window, cx: &mut Context<Self>) {
        self.terminal.read(cx).tell(o);
        window.focus(&self.terminal.focus_handle(cx), cx)
    }
    fn letters(&mut self, by: f32, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.letters.unwrap_or(14.);
        self.letters = (by != 0.).then(|| (now + by).clamp(6., 40.));
        let l = self.letters;
        self.terminal.update(cx, |t, cx| t.set_letters(l, cx));
        window.focus(&self.terminal.focus_handle(cx), cx)
    }
}
/// Asks before something that the guest does not expect.
pub fn ask(what: &'static str, why: String, yes: &'static str, window: &mut Window, cx: &mut App, then: impl Fn(&mut Window, &mut App) + 'static) {
    let then = std::rc::Rc::new(then);
    window.open_dialog(cx, move |d, _, _| {
        let then = then.clone();
        d.title(what).w(px(440.)).child(v_flex().gap_4().child(why.clone()).child(h_flex().gap_2().justify_end()
            .child(Button::new("cancel").label("Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
            .child(Button::new("yes").label(yes).danger().on_click(move |_, window, cx| { window.close_dialog(cx); then(window, cx) }))))
    });
}
pub const UNSAVED: &str = "This is like the button of a computer: what the system has not written to its disk is lost. To shut it down properly, tell it so inside the machine (poweroff).";

impl Render for Console {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (this, full) = (cx.entity(), window.is_fullscreen());
        let status = self.terminal.read(cx).status.clone();
        let (on, paused) = (self.terminal.read(cx).connected(), status.is_some_and(|s| s.paused));
        let state = if self.end.is_some() { "failed" } else if paused { "paused" } else if on { "running" } else { "starting" };
        let button = |id: &'static str, icon: Icon, tip: &'static str| Button::new(id).icon(icon).ghost().small().tooltip(tip).disabled(!on);
        v_flex().size_full().bg(cx.theme().background).text_color(cx.theme().foreground)
            .child(crate::title::bar(window, h_flex().gap_2().text_sm().child(self.machine.name.clone()).child(div().text_color(cx.theme().muted_foreground).child(state)), move |window, cx| if this.update(cx, |c, cx| c.close(window, cx)) { window.remove_window() }, cx))
            .child(h_flex().w_full().px_2().py_1().gap_1().border_b_1().border_color(cx.theme().border)
                .child(if paused { button("resume", IconName::Play.into(), "Go on") } else { button("pause", IconName::Pause.into(), "Pause") }
                    .on_click(cx.listener(move |c, _, window, cx| c.tell(if paused { Order::Resume } else { Order::Pause }, window, cx))))
                .child(button("reset", IconName::RotateCw.into(), "Reset").on_click(cx.listener(|_, _, window, cx| {
                    let c = cx.entity();
                    ask("Reset the machine?", UNSAVED.into(), "Reset", window, cx, move |window, cx| c.update(cx, |c, cx| c.tell(Order::Reset, window, cx)))
                })))
                .child(button("power-off", Icon::new(crate::Extra::Power), "Power off").on_click(cx.listener(|_, _, window, cx| {
                    let c = cx.entity();
                    ask("Power off the machine?", UNSAVED.into(), "Power off", window, cx, move |window, cx| c.update(cx, |c, cx| c.tell(Order::Off, window, cx)))
                })))
                .child(div().w_2())
                .child(button("switch", Icon::new(crate::Extra::Monitor), "Screen or serial port").on_click(cx.listener(|c, _, window, cx| c.tell(Order::Switch, window, cx))))
                .child(button("paste", Icon::new(crate::Extra::ClipboardPaste), "Type what is on the clipboard (Ctrl+Shift+V)").on_click(cx.listener(|c, _, window, cx| {
                    if let Some(s) = cx.read_from_clipboard().and_then(|c| c.text()) { c.terminal.update(cx, |t, _| t.type_text(&s)) }
                    window.focus(&c.terminal.focus_handle(cx), cx)
                })))
                .child(div().flex_1())
                .child(button("smaller", IconName::Minus.into(), "Smaller letters").on_click(cx.listener(|c, _, window, cx| c.letters(-1., window, cx))))
                .child(button("fit", IconName::ALargeSmall.into(), "Letters that fill the window").on_click(cx.listener(|c, _, window, cx| c.letters(0., window, cx))))
                .child(button("larger", IconName::Plus.into(), "Larger letters").on_click(cx.listener(|c, _, window, cx| c.letters(1., window, cx))))
                .child(div().w_2())
                .child(if full { button("full", IconName::Minimize.into(), "Leave the full screen") } else { button("full", IconName::Maximize.into(), "Full screen") }.disabled(false)
                    .on_click(cx.listener(|c, _, window, cx| { window.toggle_fullscreen(); window.focus(&c.terminal.focus_handle(cx), cx) }))))
            .child(div().flex_1().min_h_0().w_full().child(self.terminal.clone()))
            .when_some(self.end.clone(), |d, e| d.child(v_flex().w_full().p_3().gap_1().bg(cx.theme().danger.opacity(0.12)).text_sm()
                .child(div().text_color(cx.theme().danger).child("The machine has stopped with an error")).children(e.words.lines().map(|l| div().child(l.to_string())).collect::<Vec<_>>())))
            .child(h_flex().w_full().px_3().py_1().border_t_1().border_color(cx.theme().border).child(remark("All keys go to the machine. Ctrl+Shift+C copies what is marked, Ctrl+Shift+V pastes.", cx)))
    }
}
