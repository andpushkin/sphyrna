//! `sphyrna-gui`: windows for the machines of sphyrna. It runs the `sphyrna` command for everything that a machine does.
#![forbid(unsafe_code)]
mod console;
mod form;
mod keeper;
mod keys;
mod link;
mod machine;
mod manager;
mod new;
mod process;
mod settings;
mod terminal;
mod title;

use gpui_kit::component::Theme;
use gpui_kit::*;
use machine::Store;
use std::borrow::Cow;

/// As in the name of the .desktop file, by which a desktop finds the icon.
pub const APP: &str = "sphyrna-gui";
pub const LOGO: &str = "logo.svg";

gpui_kit::assets::icon_assets!(Extras, [Power, Monitor, ClipboardPaste, Trash]);
/// Icons that the kit's own set does not have.
pub use gpui_kit::assets::IconName as Extra;
struct Assets;
impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == LOGO { return Ok(Some(Cow::Borrowed(include_bytes!("../assets/logo.svg")))) }
        if let Ok(Some(b)) = Extras.load(path) { return Ok(Some(b)) }
        gpui_kit::assets::Assets.load(path)
    }
    fn list(&self, path: &str) -> Result<Vec<SharedString>> { gpui_kit::assets::Assets.list(path) }
}

const USAGE: &str = "usage: sphyrna-gui             the window with all machines
       sphyrna-gui --start ID  starts a machine without a window
       sphyrna-gui --version";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let fail = |e: String| -> ! { eprintln!("sphyrna-gui: {e}"); std::process::exit(1) };
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] => {}
        // The process that a machine belongs to.
        ["--keep", id] => return keeper::keep(&Store::usual(), id).unwrap_or_else(|e| fail(e)),
        ["--start", id] => return Store::usual().load(id).and_then(|m| m.check()).and_then(|()| keeper::start(id).map_err(|e| e.to_string())).unwrap_or_else(|e| fail(e)),
        ["--version"] => return println!("sphyrna-gui {}", env!("CARGO_PKG_VERSION")),
        ["--help" | "-h"] => return println!("{USAGE}"),
        _ => { eprintln!("{USAGE}"); std::process::exit(2) }
    }
    gpui_kit::application().with_assets(Assets).run(|cx| {
        gpui_kit::init(cx);
        terminal::init(cx);
        Theme::sync_system_appearance(None, cx);
        // Machines go on without this program.
        cx.on_window_closed(|cx, _| if cx.windows().is_empty() { cx.quit() }).detach();
        manager::Manager::open(Store::usual(), cx).detach_and_log_err(cx);
        cx.activate(true)
    })
}
