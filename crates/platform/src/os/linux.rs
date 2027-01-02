//! Linux with X11. `xcap` and `enigo` do most of what we need there. What is
//! here finds out which app a window belongs to. On Wayland, input reaches
//! XWayland windows only.

use enigo::Key;
use x11rb::connection::Connection;
use x11rb::errors::ReplyError;
use x11rb::protocol::res::{self, ConnectionExt as _};
use x11rb::protocol::shape::{ConnectionExt as _, SK};
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, MapState, WindowClass};
use x11rb::rust_connection::RustConnection;

use super::Os;
use crate::Error;
use crate::limits::App;
use crate::windows::{Rect, Window};

pub(crate) struct Linux;

impl Os for Linux {
    fn windows() -> Result<Vec<Window>, Error> {
        Desktop::connect()?.windows()
    }

    fn focused_window() -> Result<Option<Window>, Error> {
        Desktop::connect()?.focused()
    }

    /// Window managers act on these whichever app has the focus. People can add
    /// their own, which we don't know.
    fn is_system_shortcut(keys: &[Key]) -> bool {
        let has = |key| keys.contains(&key);
        let alt = has(Key::Alt) && [Key::Tab, Key::Escape, Key::Space, Key::F1, Key::F2].into_iter().any(has);
        has(Key::Meta) || alt || (has(Key::Alt) && has(Key::Control))
    }
}

fn cant_tell(e: impl std::fmt::Display) -> Error {
    Error::Refused(format!("can't tell which apps are on the screen, so the limits of this job refuse this: {e}"))
}

struct Desktop {
    conn: RustConnection,
    root: u32,
    wm_state: u32,
    net_wm_name: u32,
}

impl Desktop {
    fn connect() -> Result<Self, Error> {
        let (conn, screen) = x11rb::connect(None).map_err(cant_tell)?;
        let root = conn.setup().roots[screen].root;
        let atom = |name: &[u8]| -> Result<u32, ReplyError> { Ok(conn.intern_atom(false, name)?.reply()?.atom) };
        let atoms: Result<_, ReplyError> = (|| Ok((atom(b"WM_STATE")?, atom(b"_NET_WM_NAME")?)))();
        let (wm_state, net_wm_name) = atoms.map_err(cant_tell)?;
        Ok(Self { conn, root, wm_state, net_wm_name })
    }

    fn windows(&self) -> Result<Vec<Window>, Error> {
        let children = self.children(self.root).map_err(cant_tell)?;
        let mut windows = Vec::new();
        // X lists them back to front.
        for window in children.into_iter().rev() {
            windows.extend(gone(self.window(window))?.flatten());
        }
        Ok(windows)
    }

    /// Keys go to the window with the focus, or, while an app gives it to none,
    /// to the one under the pointer, which we don't count as having it.
    fn focused(&self) -> Result<Option<Window>, Error> {
        let focus = self.conn.get_input_focus().map_err(cant_tell)?.reply().map_err(cant_tell)?.focus;
        Ok(gone(self.top_level(focus))?.flatten())
    }

    fn top_level(&self, mut window: u32) -> Result<Option<Window>, ReplyError> {
        // None and PointerRoot.
        if window <= 1 || window == self.root {
            return Ok(None);
        }
        loop {
            match self.conn.query_tree(window)?.reply()?.parent {
                0 => return Ok(None),
                parent if parent == self.root => return self.window(window),
                parent => window = parent,
            }
        }
    }

    fn children(&self, window: u32) -> Result<Vec<u32>, ReplyError> {
        Ok(self.conn.query_tree(window)?.reply()?.children)
    }

    /// A child of the root window, if it is on the screen.
    fn window(&self, window: u32) -> Result<Option<Window>, ReplyError> {
        let attributes = self.conn.get_window_attributes(window)?.reply()?;
        if attributes.map_state != MapState::VIEWABLE {
            return Ok(None);
        }
        let geometry = self.conn.get_geometry(window)?.reply()?;
        let border = i32::from(geometry.border_width);
        let (x, y) = (i32::from(geometry.x) + border, i32::from(geometry.y) + border);
        let shape = |kind| -> Result<Vec<Rect>, ReplyError> {
            let shape = self.conn.shape_get_rectangles(window, kind)?.reply()?;
            let rects = shape.rectangles.iter().map(|r| {
                let (left, top) = (x + i32::from(r.x), y + i32::from(r.y));
                Rect { left, top, right: left + i32::from(r.width), bottom: top + i32::from(r.height) }
            });
            Ok(rects.collect())
        };
        let input = shape(SK::INPUT)?;
        let visible = if attributes.class == WindowClass::INPUT_ONLY { vec![] } else { shape(SK::BOUNDING)? };
        // The window manager puts the windows of apps into frames of its own.
        let client = self.client(window)?;
        // Others are menus, or not for people at all, so their titles say nothing.
        let title = client.map_or(Ok(String::new()), |client| self.title(client))?;
        let client = client.unwrap_or(window);
        let pid = self.pid(client)?;
        Ok(Some(Window {
            id: client.into(),
            app: pid.and_then(app),
            title,
            own: pid == Some(std::process::id()),
            see_through: pid == Some(std::process::id()) && input.is_empty(),
            input,
            visible,
        }))
    }

    /// The app's window in a frame: the one that the window manager marked.
    fn client(&self, frame: u32) -> Result<Option<u32>, ReplyError> {
        let mut level = vec![frame];
        while !level.is_empty() {
            let mut next = Vec::new();
            for window in level {
                let state = self.conn.get_property(false, window, self.wm_state, AtomEnum::ANY, 0, 1)?.reply()?;
                if state.type_ != 0 {
                    return Ok(Some(window));
                }
                next.extend(self.children(window)?);
            }
            level = next;
        }
        Ok(None)
    }

    /// The process that made a window, from the X server: what a window says about
    /// itself could be wrong.
    fn pid(&self, window: u32) -> Result<Option<u32>, ReplyError> {
        let spec = res::ClientIdSpec { client: window, mask: res::ClientIdMask::LOCAL_CLIENT_PID };
        let ids = self.conn.res_query_client_ids(&[spec])?.reply()?.ids;
        Ok(ids.iter().find_map(|id| id.value.first().copied()).filter(|pid| *pid != 0))
    }

    fn title(&self, window: u32) -> Result<String, ReplyError> {
        for name in [self.net_wm_name, AtomEnum::WM_NAME.into()] {
            let title = self.conn.get_property(false, window, name, AtomEnum::ANY, 0, 64)?.reply()?.value;
            if !title.is_empty() {
                return Ok(String::from_utf8_lossy(&title).into_owned());
            }
        }
        Ok(String::new())
    }
}

/// Windows can close while we ask about them, which is no failure.
fn gone<T>(result: Result<T, ReplyError>) -> Result<Option<T>, Error> {
    match result {
        Ok(found) => Ok(Some(found)),
        Err(ReplyError::X11Error(e)) if e.error_kind != x11rb::protocol::ErrorKind::Request => Ok(None),
        Err(e) => Err(cant_tell(e)),
    }
}

/// An app is its executable. Apps that an interpreter runs, such as Python, all
/// count as the interpreter.
fn app(pid: u32) -> Option<App> {
    let path = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    let id = path.to_str()?.trim_end_matches(" (deleted)").to_string();
    let name = id.rsplit('/').next()?.to_string();
    Some(App { id, name })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_system_shortcuts() {
        for system in [vec![Key::Meta], vec![Key::Alt, Key::Tab], vec![Key::Control, Key::Alt, Key::Unicode('t')]] {
            assert!(Linux::is_system_shortcut(&system), "{system:?}");
        }
        for ordinary in [vec![Key::Control, Key::Unicode('s')], vec![Key::Alt, Key::Unicode('f')], vec![Key::Tab]] {
            assert!(!Linux::is_system_shortcut(&ordinary), "{ordinary:?}");
        }
    }
}
