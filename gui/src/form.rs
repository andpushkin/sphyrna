//! Parts of forms: amounts, files, and the rows of lists.
use crate::machine::describe;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::slider::{ValueMapping, Slider, SliderEvent, SliderState};
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::PathBuf;

/// A number that can be typed, or set with a slider up to what the computer has.
pub struct Amount { id: &'static str, unit: &'static str, input: Entity<InputState>, slider: Entity<SliderState>, _both: [Subscription; 2] }
impl Amount {
    pub fn new(id: &'static str, unit: &'static str, value: u64, low: u64, high: u64, step: u64, window: &mut Window, cx: &mut Context<Self>) -> Amount {
        let high = high.max(low + step);
        let scale = if high / low > 20 { ValueMapping::Logarithmic } else { ValueMapping::Linear };
        let input = cx.new(|cx| InputState::new(window, cx).default_value(value.to_string()));
        let slider = cx.new(|_| SliderState::new().min(low as f32).max(high as f32).step(step as f32).mapping(scale).default_value(value.min(high) as f32));
        let both = [
            cx.subscribe_in(&slider, window, |this, _, e: &SliderEvent, window, cx| {
                let (SliderEvent::Change(v) | SliderEvent::Release(v)) = e;
                let v = (v.start().round() as u64).to_string();
                if this.input.read(cx).value() != v { this.input.update(cx, |i, cx| i.set_value(v, window, cx)) }
                cx.notify()
            }),
            cx.subscribe_in(&input, window, |this, _, e: &InputEvent, window, cx| {
                // What is typed can be more than the slider has, and stays as it is.
                if let (InputEvent::Change, Ok(v)) = (e, this.value(cx)) && this.input.read(cx).focus_handle(cx).is_focused(window) {
                    this.slider.update(cx, |s, cx| s.set_value(v as f32, window, cx))
                }
                cx.notify()
            }),
        ];
        Amount { id, unit, input, slider, _both: both }
    }
    pub fn value(&self, cx: &App) -> Result<u64, String> {
        let v = self.input.read(cx).value();
        v.trim().parse().map_err(|_| format!("\"{v}\" is no number"))
    }
}
impl Render for Amount {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex().w_full().gap_3()
            .child(div().flex_1().child(Slider::new(&self.slider).accessibility_label(self.id)))
            .child(div().w(px(96.)).child(Input::new(&self.input).id(self.id).aria_label(self.id)))
            .child(div().w(px(28.)).text_sm().text_color(cx.theme().muted_foreground).child(self.unit))
    }
}

/// The path of a file or a folder, to be typed or chosen, and what is known about it.
pub struct FileField { id: SharedString, folders: bool, pub input: Entity<InputState>, about: Option<Result<String, String>>, explain: bool, _typed: Subscription }
impl EventEmitter<()> for FileField {}
impl FileField {
    /// With `explain` it says what an image is good for.
    pub fn new(id: impl Into<SharedString>, value: &str, folders: bool, explain: bool, window: &mut Window, cx: &mut Context<Self>) -> FileField {
        let input = cx.new(|cx| InputState::new(window, cx).default_value(value.to_string()).placeholder(if folders { "A folder" } else { "A file" }));
        let typed = cx.subscribe(&input, |this, _, e: &InputEvent, cx| if let InputEvent::Change = e { this.changed(cx) });
        let mut f = FileField { id: id.into(), folders, input, about: None, explain, _typed: typed };
        f.look(cx);
        f
    }
    fn look(&mut self, cx: &mut Context<Self>) { self.about = self.path(cx).filter(|p| self.explain && p.is_absolute()).map(|p| describe(&p)) }
    fn changed(&mut self, cx: &mut Context<Self>) { self.look(cx); cx.emit(()); cx.notify() }
    pub fn path(&self, cx: &App) -> Option<PathBuf> {
        let v = self.input.read(cx).value();
        let v = v.trim();
        if v.is_empty() { return None }
        // As people write it.
        Some(match (v.strip_prefix("~/"), std::env::home_dir()) { (Some(r), Some(h)) => h.join(r), _ => v.into() })
    }
    fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions { files: !self.folders, directories: self.folders, multiple: false, prompt: None });
        cx.spawn_in(window, async move |this, cx| {
            let path = match chosen.await {
                Ok(Ok(Some(p))) => p.into_iter().next(),
                // Without a desktop that has such a window the path can still be typed.
                Ok(Err(_)) => { let _ = this.update(cx, |f, cx| { f.about = Some(Err("This desktop has no window to choose files. Type the path".into())); cx.notify() }); None }
                _ => None,
            };
            let Some(path) = path else { return };
            let _ = this.update_in(cx, |f, window, cx| {
                f.input.update(cx, |i, cx| i.set_value(path.to_string_lossy().into_owned(), window, cx));
                f.changed(cx)
            });
        }).detach()
    }
}
impl Render for FileField {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let about = self.about.clone();
        v_flex().w_full().gap_1()
            .child(h_flex().w_full().gap_2()
                .child(div().flex_1().child(Input::new(&self.input).id(self.id.clone()).aria_label(self.id.clone())))
                .child(Button::new(SharedString::from(format!("{}-choose", self.id))).label("Choose…").on_click(cx.listener(|f, _, window, cx| f.choose(window, cx)))))
            .when_some(about, |d, a| {
                let (text, colour) = match a { Ok(t) => (t, cx.theme().muted_foreground), Err(t) => (t, cx.theme().danger) };
                d.child(div().text_xs().text_color(colour).child(text))
            })
    }
}

/// One line of a form: what it is about, and what there is to set.
pub fn line(label: &'static str, cx: &App, content: impl IntoElement) -> Div {
    h_flex().w_full().gap_3().items_start()
        .child(div().w(px(110.)).pt_1p5().flex_none().text_sm().text_color(cx.theme().muted_foreground).child(label))
        .child(div().flex_1().min_w_0().child(content))
}
/// A remark below something.
pub fn remark(text: impl Into<SharedString>, cx: &App) -> Div { div().text_xs().text_color(cx.theme().muted_foreground).child(text.into()) }
/// What is wrong.
pub fn wrong(text: impl Into<SharedString>, cx: &App) -> Div { div().text_sm().text_color(cx.theme().danger).child(text.into()) }

/// What this computer has: processors, and memory in MiB.
pub fn computer() -> (u64, u64) {
    let memory = std::fs::read_to_string("/proc/meminfo").ok().and_then(|s| s.lines().find_map(|l| l.strip_prefix("MemTotal:")?.trim().strip_suffix("kB")?.trim().parse::<u64>().ok()));
    (std::thread::available_parallelism().map_or(1, |n| n.get() as u64), memory.unwrap_or(4 << 20) >> 10)
}
