//! Linux with X11. `xcap` and `enigo` do all we need there, so the defaults
//! apply. On Wayland, input reaches XWayland windows only.

use super::Os;

pub(crate) struct Linux;

impl Os for Linux {}
