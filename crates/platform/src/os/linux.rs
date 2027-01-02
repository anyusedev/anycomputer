//! Linux with X11. `xcap` and `enigo` do most of what we need there, so the
//! other defaults apply. On Wayland, input reaches XWayland windows only.

use anycomputer_protocol::v1::Window;
use x11rb::connection::Connection;
use x11rb::properties::WmClass;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};

use super::Os;
use crate::Error;
use crate::apps::App;

mod apps;

pub(crate) struct Linux;

impl Os for Linux {
    type Element = ();

    fn apps() -> Vec<App> {
        apps::apps()
    }

    fn open_app(app: &App) -> Result<(), Error> {
        apps::open(app)
    }

    /// `xcap` can tell too, but connects to the X server again for every
    /// property of every window, which can take longer than the typing.
    fn front_window() -> Option<Window> {
        let (x, screen) = x11rb::connect(None).ok()?;
        let atom = |name: &str| Some(x.intern_atom(true, name.as_bytes()).ok()?.reply().ok()?.atom);
        let root = x.setup().roots.get(screen)?.root;
        let active = x.get_property(false, root, atom("_NET_ACTIVE_WINDOW")?, AtomEnum::WINDOW, 0, 1);
        let window = active.ok()?.reply().ok()?.value32()?.next().filter(|id| *id != 0)?;

        let class = WmClass::get(&x, window).ok()?.reply().ok().flatten();
        let app = class.map(|class| String::from_utf8_lossy(class.class()).into_owned());
        let text = |property: u32| {
            let reply = x.get_property(false, window, property, AtomEnum::ANY, 0, 1024).ok()?.reply().ok()?;
            Some(String::from_utf8_lossy(&reply.value).into_owned()).filter(|text| !text.is_empty())
        };
        let title = atom("_NET_WM_NAME").and_then(text).or_else(|| text(AtomEnum::WM_NAME.into()));
        Some(Window { id: 0, app: app.unwrap_or_default(), title: title.unwrap_or_default() })
    }
}
