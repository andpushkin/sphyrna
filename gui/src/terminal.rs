//! The console of a machine in a window: a terminal that shows what comes from the keeper, and sends what is typed.
use crate::keeper::{COLUMNS, LINES};
use crate::keys;
use crate::link::{End, Link, News, Order, Status};
use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Point as Cell, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, TermMode, viewport_to_point};
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Processor, Rgb};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::{Cell as Held, RefCell};
use std::path::Path;
use std::rc::Rc;

actions!(console, [Copy, Paste]);
/// Where keys are for the machine.
const CONTEXT: &str = "Console";

/// The kit moves the focus with Tab, which here is a key like all others.
pub fn init(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", NoAction, Some(CONTEXT)),
        KeyBinding::new("shift-tab", NoAction, Some(CONTEXT)),
        KeyBinding::new("ctrl-shift-i", NoAction, Some(CONTEXT)),
        KeyBinding::new("ctrl-shift-c", Copy, Some(CONTEXT)),
        KeyBinding::new("ctrl-shift-v", Paste, Some(CONTEXT)),
    ]);
}

struct Size;
impl Dimensions for Size {
    fn total_lines(&self) -> usize { LINES as usize }
    fn screen_lines(&self) -> usize { LINES as usize }
    fn columns(&self) -> usize { COLUMNS as usize }
}
/// Keeps what the terminal has to answer.
#[derive(Clone, Default)]
struct Answers(Rc<RefCell<Vec<u8>>>);
impl EventListener for Answers {
    fn send_event(&self, e: Event) {
        let mut a = self.0.borrow_mut();
        match e {
            Event::PtyWrite(s) => a.extend(s.as_bytes()),
            Event::ColorRequest(n, f) => a.extend(f(indexed(n)).as_bytes()),
            _ => {}
        }
    }
}

/// What happened, for the window around it.
#[derive(Clone, Debug)]
pub enum Changed { Status, End(End) }

pub struct Terminal {
    term: Term<Answers>,
    parser: Processor,
    answers: Answers,
    link: Option<Link>,
    pub status: Option<Status>,
    focus: FocusHandle,
    /// The size of the letters, or `None` to fill the room there is.
    letters: Option<f32>,
    /// Where the letters are, from the last time that they were painted.
    place: Rc<Held<Option<(Bounds<Pixels>, Size2)>>>,
    /// Parts of a line that the wheel has turned.
    turned: f32,
    /// Small and only to be looked at.
    preview: bool,
    _news: Option<Task<()>>,
}
type Size2 = gpui_kit::Size<Pixels>;
impl EventEmitter<Changed> for Terminal {}
impl Focusable for Terminal { fn focus_handle(&self, _: &App) -> FocusHandle { self.focus.clone() } }

impl Terminal {
    pub fn new(preview: bool, cx: &mut Context<Self>) -> Terminal {
        let answers = Answers::default();
        Terminal {
            term: Term::new(Config::default(), &Size, answers.clone()), parser: Processor::new(), answers, link: None, status: None, focus: cx.focus_handle(),
            letters: None, place: Rc::default(), turned: 0., preview, _news: None,
        }
    }
    pub fn connected(&self) -> bool { self.link.is_some() }
    /// Shows a machine that is running.
    pub fn connect(&mut self, socket: &Path, cx: &mut Context<Self>) -> std::io::Result<()> {
        let (link, news) = Link::watch(socket)?;
        *self = Terminal { focus: self.focus.clone(), letters: self.letters, ..Terminal::new(self.preview, cx) };
        self.link = Some(link);
        self._news = Some(cx.spawn(async move |this, cx| {
            while let Ok(first) = news.recv().await {
                // All that is there by now, for one picture.
                let more: Vec<News> = std::iter::once(first).chain(std::iter::from_fn(|| news.try_recv().ok()).take(1000)).collect();
                if this.update(cx, |t, cx| { for n in more { t.hear(n, cx) } cx.notify() }).is_err() { return }
            }
            let _ = this.update(cx, |t, cx| { t.link = None; t.status = None; cx.emit(Changed::Status); cx.notify() });
        }));
        Ok(())
    }
    fn hear(&mut self, n: News, cx: &mut Context<Self>) {
        match n {
            News::Past(b) => {
                self.parser.advance(&mut self.term, &b);
                // Whoever asked has got an answer then, or does not wait any more.
                self.answers.0.borrow_mut().clear()
            }
            News::Output(b) => {
                self.parser.advance(&mut self.term, &b);
                let a = self.answers.0.take();
                // Only one of those who look at it is to answer.
                if !a.is_empty() && !self.preview { self.tell(Order::Type(a)) }
            }
            News::Status(s) => { self.status = Some(s); cx.emit(Changed::Status) }
            News::End(e) => cx.emit(Changed::End(e)),
        }
    }
    pub fn tell(&self, o: Order) { if let Some(l) = &self.link { let _ = l.tell(o); } }
    pub fn type_text(&mut self, text: &str) {
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        let text = if self.term.mode().contains(TermMode::BRACKETED_PASTE) { format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', "")) } else { text };
        self.tell(Order::Type(text.into_bytes()))
    }
    pub fn set_letters(&mut self, size: Option<f32>, cx: &mut Context<Self>) { self.letters = size; cx.notify() }
    /// What the lines say.
    #[cfg(test)]
    pub fn text(&self) -> String {
        let g = self.term.grid();
        let s = self.term.bounds_to_string(Cell::new(g.topmost_line(), Column(0)), Cell::new(g.bottommost_line(), g.last_column()));
        s.trim_end().to_string()
    }

    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = &e.keystroke;
        if k.modifiers.shift && matches!(k.key.as_str(), "pageup" | "pagedown") {
            self.term.scroll_display(if k.key == "pageup" { Scroll::PageUp } else { Scroll::PageDown });
            return cx.notify()
        }
        let Some(b) = keys::bytes(k, self.term.mode().contains(TermMode::APP_CURSOR)) else { return };
        self.term.scroll_display(Scroll::Bottom);
        self.term.selection = None;
        self.tell(Order::Type(b));
        window.prevent_default();
        cx.stop_propagation();
        cx.notify()
    }
    /// The character at a place in the window, and which half of it.
    fn at(&self, p: Point<Pixels>) -> Option<(Cell, Side)> {
        let (bounds, letter) = self.place.get()?;
        let x = ((p.x - bounds.origin.x) / letter.width).clamp(0., COLUMNS as f32 - 0.01);
        let y = ((p.y - bounds.origin.y) / letter.height).clamp(0., LINES as f32 - 0.01);
        let cell = viewport_to_point(self.term.grid().display_offset(), Cell::new(y as usize, Column(x as usize)));
        Some((cell, if x.fract() < 0.5 { Side::Left } else { Side::Right }))
    }
    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(s) = self.term.selection_to_string().filter(|s| !s.is_empty()) { cx.write_to_clipboard(ClipboardItem::new_string(s)) }
    }
    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(s) = cx.read_from_clipboard().and_then(|c| c.text()) { self.type_text(&s) }
    }

    /// The lines that are to be seen, as text in one colour each.
    fn picture(&self) -> Picture {
        let content = self.term.renderable_content();
        let (offset, selection, cursor) = (content.display_offset as i32, content.selection, content.cursor);
        let mut p = Picture { lines: vec![vec![]; LINES as usize], cursor: None };
        for c in content.display_iter {
            if c.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) { continue }
            let (mut fg, mut bg) = (colour(c.fg, c.flags.contains(Flags::BOLD)), colour(c.bg, false));
            if c.flags.contains(Flags::DIM) { fg = mix(fg, bg) }
            if c.flags.contains(Flags::INVERSE) { std::mem::swap(&mut fg, &mut bg) }
            if c.flags.contains(Flags::HIDDEN) { fg = bg }
            if selection.is_some_and(|s| s.contains(c.point)) { bg = SELECTED }
            let Some(line) = p.lines.get_mut((c.point.line.0 + offset) as usize) else { continue };
            let look = Look { fg, bg, bold: c.flags.contains(Flags::BOLD), italic: c.flags.contains(Flags::ITALIC), line: c.flags.intersects(Flags::ALL_UNDERLINES) };
            let wide = if c.flags.contains(Flags::WIDE_CHAR) { 2 } else { 1 };
            // Every letter has its place, whatever the font says; those of ASCII all have the same width.
            let own = !c.c.is_ascii();
            match line.last_mut() {
                Some(part) if part.look == look && !own && !part.own => { part.text.push(c.c); part.width += 1 }
                _ => line.push(Part { column: c.point.column.0, width: wide, text: c.c.into(), look, own }),
            }
        }
        if cursor.shape != CursorShape::Hidden && offset == 0 { p.cursor = Some((cursor.point.line.0 as usize, cursor.point.column.0)) }
        p
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Look { fg: Rgb, bg: Rgb, bold: bool, italic: bool, line: bool }
#[derive(Clone)]
struct Part { column: usize, width: usize, text: String, look: Look, own: bool }
struct Picture { lines: Vec<Vec<Part>>, cursor: Option<(usize, usize)> }

const BACK: Rgb = Rgb { r: 0x12, g: 0x14, b: 0x18 };
const FRONT: Rgb = Rgb { r: 0xd0, g: 0xd4, b: 0xda };
const SELECTED: Rgb = Rgb { r: 0x2c, g: 0x4f, b: 0x7c };
/// Black is that of the background, so that a PC's text has no boxes around it.
const SIXTEEN: [u32; 16] = [
    0x121418, 0xd9534f, 0x4fb562, 0xc99a2e, 0x4f8fe6, 0xb36ae2, 0x35a9b5, 0xc3c8cf, 0x666d78, 0xf27a72, 0x77d98a, 0xf0c75e, 0x7fb3ff, 0xd29bff, 0x63d3de, 0xffffff,
];
fn number(n: u32) -> Rgb { Rgb { r: (n >> 16) as u8, g: (n >> 8) as u8, b: n as u8 } }
fn mix(a: Rgb, b: Rgb) -> Rgb { let m = |a: u8, b: u8| ((a as u16 * 2 + b as u16) / 3) as u8; Rgb { r: m(a.r, b.r), g: m(a.g, b.g), b: m(a.b, b.b) } }
/// The usual 256 colours, then those of the text and what is behind it.
fn indexed(n: usize) -> Rgb {
    match n {
        0..16 => number(SIXTEEN[n]),
        16..232 => { let n = n - 16; let c = |x: usize| if x == 0 { 0 } else { 55 + 40 * x as u8 }; Rgb { r: c(n / 36), g: c(n / 6 % 6), b: c(n % 6) } }
        232..256 => { let g = 8 + 10 * (n - 232) as u8; Rgb { r: g, g, b: g } }
        _ if n == NamedColor::Background as usize => BACK,
        _ => FRONT,
    }
}
fn colour(c: Color, bold: bool) -> Rgb {
    match c {
        Color::Spec(c) => c,
        // Bold text in one of the first colours is bright, as on a PC.
        Color::Indexed(n) => indexed(if bold && n < 8 { n + 8 } else { n } as usize),
        Color::Named(n) => match n as usize {
            n @ 0..8 if bold => indexed(n + 8),
            n @ 0..16 => indexed(n),
            _ if n == NamedColor::Background => BACK,
            n @ 259..267 => mix(indexed(n - 259), BACK),
            _ => if n == NamedColor::DimForeground { mix(FRONT, BACK) } else { FRONT },
        },
    }
}
fn paint(c: Rgb) -> Hsla { rgb(u32::from_be_bytes([0, c.r, c.g, c.b])).into() }

/// The first of these that the computer has.
pub fn font_name(cx: &App) -> SharedString {
    struct Name(SharedString);
    impl Global for Name {}
    if let Some(n) = cx.try_global::<Name>() { return n.0.clone() }
    let all = cx.text_system().all_font_names();
    let good = ["JetBrains Mono", "DejaVu Sans Mono", "Noto Sans Mono", "Ubuntu Mono", "Ubuntu Sans Mono", "Adwaita Mono", "Liberation Mono", "Cascadia Mono", "Hack", "Source Code Pro", "FreeMono"];
    good.iter().find(|n| all.iter().any(|a| a == *n)).map_or("monospace".into(), |n| SharedString::from(*n))
}

/// Draws the picture as large as it fits, or with the given letters, and says where it is.
fn draw(p: Picture, letters: Option<f32>, focused: bool, b: Bounds<Pixels>, window: &mut Window, cx: &mut App) -> (Bounds<Pixels>, Size2) {
    let font = font(font_name(cx));
    let id = window.text_system().resolve_font(&font);
    // How wide a letter is that is 100 high.
    let wide = window.text_system().advance(id, px(100.), 'm').map_or(0.6, |s| s.width / px(100.));
    const HIGH: f32 = 1.25;
    let fits = (b.size.width / px(1.) / (COLUMNS as f32 * wide)).min(b.size.height / px(1.) / (LINES as f32 * HIGH));
    let size = letters.unwrap_or(if fits < 8. { fits } else { (fits * 2.).floor() / 2. }).max(1.);
    let letter = gpui_kit::size(px(size * wide), px(size * HIGH));
    let whole = gpui_kit::size(letter.width * COLUMNS as f32, letter.height * LINES as f32);
    let corner = point(b.origin.x + ((b.size.width - whole.width) / 2.).max(px(0.)), b.origin.y + ((b.size.height - whole.height) / 2.).max(px(0.)));
    let at = |line: usize, column: usize| point(corner.x + letter.width * column as f32, corner.y + letter.height * line as f32);
    for (y, line) in p.lines.iter().enumerate() {
        for part in line.iter().filter(|p| p.look.bg != BACK) {
            window.paint_quad(fill(Bounds::new(at(y, part.column), gpui_kit::size(letter.width * part.width as f32, letter.height)), paint(part.look.bg)))
        }
    }
    if let Some((y, x)) = p.cursor {
        let b = Bounds::new(at(y, x), letter);
        window.paint_quad(if focused { fill(b, paint(FRONT).opacity(0.6)) } else { outline(b, paint(FRONT).opacity(0.6), BorderStyle::Solid) })
    }
    for (y, line) in p.lines.into_iter().enumerate() {
        for part in line {
            if part.text.trim().is_empty() && !part.look.line { continue }
            let run = TextRun {
                len: part.text.len(), color: paint(part.look.fg), background_color: None, strikethrough: None,
                font: Font { weight: if part.look.bold { FontWeight::BOLD } else { FontWeight::NORMAL }, style: if part.look.italic { FontStyle::Italic } else { FontStyle::Normal }, ..font.clone() },
                underline: part.look.line.then(|| UnderlineStyle { thickness: px(1.), color: None, wavy: false }),
            };
            let shaped = window.text_system().shape_line(part.text.into(), px(size), &[run], (!part.own).then_some(letter.width));
            let _ = shaped.paint(at(y, part.column), letter.height, TextAlign::Left, None, window, cx);
        }
    }
    (Bounds::new(corner, whole), letter)
}

impl Render for Terminal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (picture, letters, place, focused) = (self.picture(), self.letters, self.place.clone(), self.focus.is_focused(window));
        let screen = canvas(|_, _, _| (), move |b, _, window, cx| {
            let p = window.with_content_mask(Some(ContentMask { bounds: b }), |window| draw(picture, letters, focused, b, window, cx));
            place.set(Some(p))
        }).size_full();
        div().id("console").size_full().bg(paint(BACK)).child(screen).when(!self.preview, |d| {
            d.p_1().key_context(CONTEXT).track_focus(&self.focus).cursor_text()
                .on_action(cx.listener(Self::copy)).on_action(cx.listener(Self::paste)).on_key_down(cx.listener(Self::key))
                .on_mouse_down(MouseButton::Left, cx.listener(|t, e: &MouseDownEvent, window, cx| {
                    window.focus(&t.focus, cx);
                    let kind = match e.click_count { 2 => SelectionType::Semantic, 3 => SelectionType::Lines, _ => SelectionType::Simple };
                    t.term.selection = t.at(e.position).map(|(p, s)| Selection::new(kind, p, s));
                    cx.notify()
                }))
                .on_mouse_move(cx.listener(|t, e: &MouseMoveEvent, _, cx| {
                    if e.pressed_button != Some(MouseButton::Left) { return }
                    if let Some((p, s)) = t.at(e.position) && let Some(x) = &mut t.term.selection { x.update(p, s); cx.notify() }
                }))
                .on_mouse_down(MouseButton::Middle, cx.listener(|t, _, _, cx| if let Some(s) = cx.read_from_primary().and_then(|c| c.text()) { t.type_text(&s) }))
                .on_scroll(cx.listener(|t, e: &ScrollEvent, _, cx| {
                    let high = t.place.get().map_or(px(16.), |p| p.1.height);
                    t.turned += e.delta.pixel_delta(high).y / high;
                    let lines = t.turned.trunc();
                    t.turned -= lines;
                    t.term.scroll_display(Scroll::Delta(lines as i32));
                    cx.notify()
                }))
        })
    }
}

#[cfg(test)]
mod tests {
    // Not all of it: the kit has a `test` too.
    use super::{BACK, Color, FRONT, NamedColor, News, Terminal, colour, indexed, number};
    use gpui_kit::{AppContext as _, Entity, TestAppContext};

    /// A terminal that was told something, and what it says.
    fn told(cx: &mut TestAppContext, past: &str, output: &str) -> (Entity<Terminal>, Vec<u8>) {
        let t = cx.new(|cx| Terminal::new(false, cx));
        let answers = t.update(cx, |t, cx| {
            t.hear(News::Past(past.into()), cx);
            let before = t.answers.0.borrow().clone();
            t.parser.advance(&mut t.term, output.as_bytes());
            [before, t.answers.0.take()].concat()
        });
        (t, answers)
    }
    #[gpui_kit::test]
    fn what_is_on_it(cx: &mut TestAppContext) {
        let (t, answers) = told(cx, "one\r\n\x1b[6n", "\x1b[31mtwo\x1b[0m\x1b[5;1Hfive\x1b[6n");
        t.read_with(cx, |t, _| {
            assert_eq!(t.text(), "one\ntwo\n\n\nfive");
            let p = t.picture();
            assert_eq!((p.lines[1][0].text.as_str(), p.lines[1][0].look.fg, p.cursor), ("two", indexed(1), Some((4, 4))));
        });
        // The question from before has its answer already.
        assert_eq!(answers, b"\x1b[5;5R");
    }
    #[gpui_kit::test]
    fn letters_that_are_wide(cx: &mut TestAppContext) {
        let (t, _) = told(cx, "", "a\u{754c}b");
        let line = t.read_with(cx, |t, _| t.picture().lines.remove(0));
        let places: Vec<_> = line.iter().take(3).map(|p| (p.column, p.width, p.text.trim_end().to_string())).collect();
        assert_eq!(places, [(0, 1, "a".into()), (1, 2, "\u{754c}".into()), (3, 77, "b".into())]);
    }
    #[test]
    fn colours() {
        assert_eq!((indexed(16), indexed(231), indexed(232), indexed(255)), (number(0), number(0xffffff), number(0x080808), number(0xeeeeee)));
        assert_eq!(colour(Color::Named(NamedColor::Red), true), indexed(9));
        assert_eq!((colour(Color::Named(NamedColor::Background), false), colour(Color::Named(NamedColor::Foreground), true)), (BACK, FRONT));
    }
}
