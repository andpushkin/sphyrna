//! The title bar of a window, with the buttons that windows have: hide, maximize, close. The kit has them too, but leaves out
//! what the desktop's settings leave out, which in GNOME is all but the last.
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, TitleBar, h_flex};
use gpui_kit::*;

/// What both windows are opened with: they draw their title bars themselves wherever the desktop lets them.
pub fn options() -> WindowOptions {
    WindowOptions { app_id: Some(crate::APP.into()), window_decorations: Some(WindowDecorations::Client), ..TitleBar::window_options() }
}

/// `close` is told when somebody wants to close the window, and decides.
pub fn bar(window: &Window, content: impl IntoElement, close: impl Fn(&mut Window, &mut App) + 'static, cx: &App) -> TitleBar {
    let logo = svg().path(crate::LOGO).size(px(18.)).flex_none().text_color(cx.theme().blue);
    let bar = TitleBar::new().window_controls(false).child(h_flex().flex_1().min_w_0().gap_2().overflow_hidden().child(logo).child(content));
    // Where the desktop draws a title bar around the window, that has the buttons, and a second set would only confuse.
    if let Decorations::Server = window.window_decorations() { return bar }
    let button = |id: &'static str, icon: IconName, name: &'static str| {
        // A press on the title bar moves the window, and one on a button must not.
        Button::new(id).icon(Icon::new(icon)).ghost().small().w(px(34.)).tooltip(name).accessibility_label(name)
    };
    let large = window.is_maximized() || window.is_fullscreen();
    bar.child(h_flex().flex_none().pr_1().gap_0p5().on_mouse_down(MouseButton::Left, |_, window, cx| { window.prevent_default(); cx.stop_propagation() })
        .child(button("window-hide", IconName::WindowMinimize, "Hide").on_click(|_, window, _| window.minimize_window()))
        .child(if large { button("window-large", IconName::WindowRestore, "Smaller") } else { button("window-large", IconName::WindowMaximize, "Maximize") }
            .on_click(|_, window, _| if window.is_fullscreen() { window.toggle_fullscreen() } else { window.zoom_window() }))
        .child(button("window-close", IconName::WindowClose, "Close").on_click(move |_, window, cx| close(window, cx))))
}
