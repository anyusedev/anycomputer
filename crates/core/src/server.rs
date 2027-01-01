//! The MCP server. Tool names and inputs mirror the actions of Claude's
//! computer-use tool (`screenshot`, `left_click`, `type`, `zoom`, ...), so an
//! agent loop using the built-in tool can forward its calls here 1:1, and any
//! other MCP client sees a familiar interface.

use std::sync::Arc;
use std::time::Duration;

use enigo::{Button, Direction, Key};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::{ErrorData, ServerHandler, schemars, tool, tool_handler, tool_router};
use serde::Deserialize;

use crate::Error;
use crate::controller::{Controller, Outcome};
use crate::input::{Input, ScrollDirection};
use crate::keys;
use crate::screen::{DisplaySelector, Screen, ScreenshotBounds};

const MAX_WAIT_SECS: f64 = 30.0;
const MAX_HOLD_SECS: f64 = 10.0;
const MAX_SCROLL: u32 = 50;

#[derive(Debug, Clone)]
pub struct ServerOptions {
    pub display: DisplaySelector,
    pub bounds: ScreenshotBounds,
    /// Pause agent control when the pointer moves between agent actions.
    pub takeover_detection: bool,
}

impl Default for ServerOptions {
    fn default() -> Self {
        Self { display: DisplaySelector::Primary, bounds: ScreenshotBounds::default(), takeover_detection: true }
    }
}

/// Lets the embedding app veto actions, e.g. so an agent can't operate the
/// app's own window (and with it the pause button or the token).
pub trait ActionGuard: Send + Sync {
    /// Called with the global logical point a pointer action will hit.
    fn check_pointer(&self, _point: (i32, i32)) -> Result<(), String> {
        Ok(())
    }
    /// Called before keys are pressed or text is typed.
    fn check_keyboard(&self) -> Result<(), String> {
        Ok(())
    }
}

struct Inner {
    screen: Screen,
    input: Input,
    controller: Arc<Controller>,
    guard: Option<Arc<dyn ActionGuard>>,
}

/// Cheap to clone; every MCP session gets a clone sharing one screen, input
/// thread and controller.
#[derive(Clone)]
pub struct ComputerUseServer {
    inner: Arc<Inner>,
}

// ---- tool inputs -----------------------------------------------------------

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ClickArgs {
    /// [x, y] in screenshot pixels. Omit to click where the pointer is.
    pub coordinate: Option<[i32; 2]>,
    /// Modifier keys to hold during the click, e.g. "shift" or "ctrl+shift".
    pub text: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct CoordinateArgs {
    /// [x, y] in screenshot pixels.
    pub coordinate: [i32; 2],
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct OptionalCoordinateArgs {
    /// [x, y] in screenshot pixels. Omit to use the current pointer position.
    pub coordinate: Option<[i32; 2]>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct DragArgs {
    /// Where the drag starts, [x, y] in screenshot pixels. Omit to start at the pointer.
    pub start_coordinate: Option<[i32; 2]>,
    /// Where the drag ends, [x, y] in screenshot pixels.
    pub coordinate: [i32; 2],
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ScrollDir {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ScrollArgs {
    /// Where to scroll, [x, y] in screenshot pixels. Omit to scroll at the pointer.
    pub coordinate: Option<[i32; 2]>,
    pub scroll_direction: ScrollDir,
    /// Number of scroll wheel clicks (1-50).
    pub scroll_amount: u32,
    /// Modifier keys to hold while scrolling, e.g. "ctrl" to zoom.
    pub text: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TypeArgs {
    /// Text to type.
    pub text: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct KeyArgs {
    /// xdotool-style keys: "Return", "ctrl+s", "cmd+shift+t"; space-separate a sequence ("ctrl+a Delete").
    pub text: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct HoldKeyArgs {
    /// Key or chord to hold, e.g. "shift".
    pub text: String,
    /// Seconds to hold it (max 10).
    pub duration: f64,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct WaitArgs {
    /// Seconds to wait (max 30).
    pub duration: f64,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ZoomArgs {
    /// Region to view at full resolution: [x1, y1, x2, y2] in screenshot pixels.
    /// Coordinates for later actions stay in full-screenshot space.
    pub region: [i32; 4],
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct NoArgs {}

// ---- server -----------------------------------------------------------------

type ToolResult = Result<CallToolResult, ErrorData>;

fn ok_text(s: impl Into<String>) -> ToolResult {
    Ok(CallToolResult::success(vec![ContentBlock::text(s)]))
}

/// Human-readable action detail for the audit log.
fn at(coordinate: Option<[i32; 2]>) -> String {
    match coordinate {
        Some([x, y]) => format!("({x}, {y})"),
        None => "at pointer".to_string(),
    }
}

fn with_mods(detail: String, text: &Option<String>) -> String {
    match text.as_deref().map(str::trim) {
        None | Some("") => detail,
        Some(m) => format!("{detail} holding {m}"),
    }
}

fn modifiers(text: &Option<String>) -> Result<Vec<Key>, Error> {
    match text.as_deref().map(str::trim) {
        None | Some("") => Ok(vec![]),
        Some(s) => Ok(keys::parse_chord(s)?.keys),
    }
}

impl ComputerUseServer {
    /// On macOS the process's main dispatch queue must be serviced (an app
    /// event loop, or `dispatch_main` on the main thread): key presses look up
    /// the keyboard layout there, and fail after a timeout otherwise.
    pub fn new(options: ServerOptions, controller: Arc<Controller>) -> Result<Self, Error> {
        Self::with_guard(options, controller, None)
    }

    pub fn with_guard(
        options: ServerOptions,
        controller: Arc<Controller>,
        guard: Option<Arc<dyn ActionGuard>>,
    ) -> Result<Self, Error> {
        #[cfg(windows)]
        crate::windows::become_dpi_aware();
        Ok(Self {
            inner: Arc::new(Inner {
                screen: Screen::new(options.display, options.bounds),
                input: Input::default(),
                controller,
                guard,
            }),
        })
    }

    fn guard_pointer(&self, point: (i32, i32)) -> Result<(), Error> {
        #[cfg(windows)]
        crate::windows::check_point(point)?;
        match &self.inner.guard {
            Some(g) => g.check_pointer(point).map_err(Error::Refused),
            None => Ok(()),
        }
    }

    fn guard_keyboard(&self) -> Result<(), Error> {
        #[cfg(windows)]
        crate::windows::check_focus()?;
        match &self.inner.guard {
            Some(g) => g.check_keyboard().map_err(Error::Refused),
            None => Ok(()),
        }
    }

    /// Resolve where a pointer action will land (a screenshot coordinate, or
    /// the current pointer), check it with the guard, and move there.
    async fn aim(&self, coordinate: Option<[i32; 2]>) -> Result<(i32, i32), Error> {
        let target = match coordinate {
            Some([x, y]) => self.inner.screen.map()?.to_logical(x, y)?,
            None => self.inner.input.location().await?,
        };
        self.guard_pointer(target)?;
        if coordinate.is_some() {
            self.inner.input.move_to(target.0, target.1).await?;
            self.inner.controller.pointer_moved(target);
        }
        Ok(target)
    }

    pub fn controller(&self) -> &Arc<Controller> {
        &self.inner.controller
    }

    /// Call this before the process exits, so that the keyboard is left as it
    /// was. Cuts the current action short and refuses any others.
    pub fn close(&self) {
        self.inner.input.close();
    }

    /// Run one action: check the controller, do it, record it in the audit
    /// stream. Failures go back to the model as tool errors (`isError`), not
    /// protocol errors, so it can read them and adjust.
    async fn act<F, Fut>(&self, tool: &str, detail: String, f: F) -> ToolResult
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<CallToolResult, Error>>,
    {
        let ctl = &self.inner.controller;
        let pointer = self.inner.input.location().await.ok();
        if let Err(e) = ctl.admit(pointer) {
            ctl.record(tool, detail, Outcome::Blocked(e.to_string()));
            return Ok(CallToolResult::error(vec![ContentBlock::text(e.to_string())]));
        }
        #[cfg(windows)]
        let result = match crate::windows::check_desktop() {
            Ok(()) => f().await,
            Err(e) => Err(e),
        };
        #[cfg(not(windows))]
        let result = f().await;
        match result {
            Ok(result) => {
                ctl.record(tool, detail, Outcome::Ok);
                Ok(result)
            }
            Err(e) => {
                ctl.record(tool, detail, Outcome::Failed(e.to_string()));
                Ok(CallToolResult::error(vec![ContentBlock::text(e.to_string())]))
            }
        }
    }

    /// Note where the pointer is after an action that may have moved it.
    async fn sync_pointer(&self) {
        if let Ok(pos) = self.inner.input.location().await {
            self.inner.controller.pointer_moved(pos);
        }
    }

    async fn click(&self, tool: &str, button: Button, count: u32, args: ClickArgs) -> ToolResult {
        self.act(tool, with_mods(at(args.coordinate), &args.text), || async {
            let mods = modifiers(&args.text)?;
            self.aim(args.coordinate).await?;
            self.inner.input.click(button, count, mods).await?;
            self.sync_pointer().await;
            Ok(CallToolResult::success(vec![ContentBlock::text("OK")]))
        })
        .await
    }

    async fn mouse_button(&self, tool: &str, direction: Direction, coordinate: Option<[i32; 2]>) -> ToolResult {
        self.act(tool, at(coordinate), || async {
            self.aim(coordinate).await?;
            self.inner.input.button(Button::Left, direction).await?;
            self.sync_pointer().await;
            Ok(CallToolResult::success(vec![ContentBlock::text("OK")]))
        })
        .await
    }
}

#[tool_router]
impl ComputerUseServer {
    #[tool(
        name = "computer_screenshot",
        description = "Take a screenshot of the screen. All coordinates you send are pixels in this image."
    )]
    async fn screenshot(&self, Parameters(_): Parameters<NoArgs>) -> ToolResult {
        self.act("computer_screenshot", String::new(), || async {
            let (shot, _) = self.inner.screen.screenshot()?;
            Ok(CallToolResult::success(vec![
                ContentBlock::image(shot.png_base64, "image/png"),
                ContentBlock::text(format!("Screenshot is {}x{} pixels.", shot.width, shot.height)),
            ]))
        })
        .await
    }

    #[tool(
        name = "computer_zoom",
        description = "View a region of the screen at full resolution, for reading small text. \
        region is [x1, y1, x2, y2] in screenshot pixels; later actions still use full-screenshot coordinates."
    )]
    async fn zoom(&self, Parameters(args): Parameters<ZoomArgs>) -> ToolResult {
        self.act("computer_zoom", format!("{:?}", args.region), || async {
            let shot = self.inner.screen.zoom(args.region)?;
            Ok(CallToolResult::success(vec![ContentBlock::image(shot.png_base64, "image/png")]))
        })
        .await
    }

    #[tool(
        name = "computer_left_click",
        description = "Left-click at [x, y] (or at the pointer). Optional text holds modifier keys, e.g. \"shift\"."
    )]
    async fn left_click(&self, Parameters(args): Parameters<ClickArgs>) -> ToolResult {
        self.click("computer_left_click", Button::Left, 1, args).await
    }

    #[tool(name = "computer_right_click", description = "Right-click at [x, y] (or at the pointer).")]
    async fn right_click(&self, Parameters(args): Parameters<ClickArgs>) -> ToolResult {
        self.click("computer_right_click", Button::Right, 1, args).await
    }

    #[tool(name = "computer_middle_click", description = "Middle-click at [x, y] (or at the pointer).")]
    async fn middle_click(&self, Parameters(args): Parameters<ClickArgs>) -> ToolResult {
        self.click("computer_middle_click", Button::Middle, 1, args).await
    }

    #[tool(name = "computer_double_click", description = "Double-click at [x, y] (or at the pointer).")]
    async fn double_click(&self, Parameters(args): Parameters<ClickArgs>) -> ToolResult {
        self.click("computer_double_click", Button::Left, 2, args).await
    }

    #[tool(
        name = "computer_triple_click",
        description = "Triple-click at [x, y] (or at the pointer), e.g. to select a line."
    )]
    async fn triple_click(&self, Parameters(args): Parameters<ClickArgs>) -> ToolResult {
        self.click("computer_triple_click", Button::Left, 3, args).await
    }

    #[tool(name = "computer_mouse_move", description = "Move the pointer to [x, y] without clicking.")]
    async fn mouse_move(&self, Parameters(args): Parameters<CoordinateArgs>) -> ToolResult {
        self.act("computer_mouse_move", at(Some(args.coordinate)), || async {
            let [x, y] = args.coordinate;
            let target = self.inner.screen.map()?.to_logical(x, y)?;
            self.inner.input.move_to(target.0, target.1).await?;
            self.inner.controller.pointer_moved(target);
            Ok(CallToolResult::success(vec![ContentBlock::text("OK")]))
        })
        .await
    }

    #[tool(
        name = "computer_left_click_drag",
        description = "Press the left button at start_coordinate (or the pointer), drag to coordinate, release."
    )]
    async fn left_click_drag(&self, Parameters(args): Parameters<DragArgs>) -> ToolResult {
        self.act(
            "computer_left_click_drag",
            format!("{} to {}", at(args.start_coordinate), at(Some(args.coordinate))),
            || async {
                let map = self.inner.screen.map()?;
                let from = match args.start_coordinate {
                    Some([x, y]) => map.to_logical(x, y)?,
                    None => self.inner.input.location().await?,
                };
                let to = map.to_logical(args.coordinate[0], args.coordinate[1])?;
                self.guard_pointer(from)?;
                self.guard_pointer(to)?;
                self.inner.input.drag(from, to).await?;
                self.inner.controller.pointer_moved(to);
                Ok(CallToolResult::success(vec![ContentBlock::text("OK")]))
            },
        )
        .await
    }

    #[tool(
        name = "computer_left_mouse_down",
        description = "Press and hold the left mouse button at [x, y] (or the pointer). Pair with left_mouse_up."
    )]
    async fn left_mouse_down(&self, Parameters(args): Parameters<OptionalCoordinateArgs>) -> ToolResult {
        self.mouse_button("computer_left_mouse_down", Direction::Press, args.coordinate).await
    }

    #[tool(name = "computer_left_mouse_up", description = "Release the left mouse button at [x, y] (or the pointer).")]
    async fn left_mouse_up(&self, Parameters(args): Parameters<OptionalCoordinateArgs>) -> ToolResult {
        self.mouse_button("computer_left_mouse_up", Direction::Release, args.coordinate).await
    }

    #[tool(
        name = "computer_scroll",
        description = "Scroll at [x, y] (or the pointer) by scroll_amount wheel clicks in scroll_direction."
    )]
    async fn scroll(&self, Parameters(args): Parameters<ScrollArgs>) -> ToolResult {
        let detail =
            format!("{:?} x{} {}", args.scroll_direction, args.scroll_amount, at(args.coordinate)).to_lowercase();
        self.act("computer_scroll", with_mods(detail, &args.text), || async {
            if args.scroll_amount == 0 || args.scroll_amount > MAX_SCROLL {
                return Err(Error::InvalidArgument(format!("scroll_amount must be 1-{MAX_SCROLL}")));
            }
            let mods = modifiers(&args.text)?;
            self.aim(args.coordinate).await?;
            let dir = match args.scroll_direction {
                ScrollDir::Up => ScrollDirection::Up,
                ScrollDir::Down => ScrollDirection::Down,
                ScrollDir::Left => ScrollDirection::Left,
                ScrollDir::Right => ScrollDirection::Right,
            };
            self.inner.input.scroll(dir, args.scroll_amount, mods).await?;
            Ok(CallToolResult::success(vec![ContentBlock::text("OK")]))
        })
        .await
    }

    #[tool(name = "computer_type", description = "Type text at the keyboard focus.")]
    async fn type_text(&self, Parameters(args): Parameters<TypeArgs>) -> ToolResult {
        let detail = format!("{} chars", args.text.chars().count());
        self.act("computer_type", detail, || async {
            self.guard_keyboard()?;
            self.inner.input.type_text(args.text).await?;
            Ok(CallToolResult::success(vec![ContentBlock::text("OK")]))
        })
        .await
    }

    #[tool(
        name = "computer_key",
        description = "Press a key or chord, xdotool style: \"Return\", \"ctrl+s\", \"cmd+shift+t\". \
        Space-separate several to press them in order. On macOS, cmd/super is Command; on Windows it is the Windows key; on Linux it is Super."
    )]
    async fn key(&self, Parameters(args): Parameters<KeyArgs>) -> ToolResult {
        self.act("computer_key", args.text.clone(), || async {
            let chords = keys::parse_sequence(&args.text)?;
            self.guard_keyboard()?;
            self.inner.input.press_chords(chords).await?;
            Ok(CallToolResult::success(vec![ContentBlock::text("OK")]))
        })
        .await
    }

    #[tool(
        name = "computer_hold_key",
        description = "Hold a key or chord down for duration seconds (max 10), then release it."
    )]
    async fn hold_key(&self, Parameters(args): Parameters<HoldKeyArgs>) -> ToolResult {
        self.act("computer_hold_key", format!("{} for {}s", args.text, args.duration), || async {
            if !(0.0..=MAX_HOLD_SECS).contains(&args.duration) {
                return Err(Error::InvalidArgument(format!("duration must be 0-{MAX_HOLD_SECS} seconds")));
            }
            let chord = keys::parse_chord(args.text.trim())?;
            self.guard_keyboard()?;
            self.inner.input.hold_chord(chord, Duration::from_secs_f64(args.duration)).await?;
            Ok(CallToolResult::success(vec![ContentBlock::text("OK")]))
        })
        .await
    }

    #[tool(name = "computer_wait", description = "Wait duration seconds (max 30), e.g. for a page to load.")]
    async fn wait(&self, Parameters(args): Parameters<WaitArgs>) -> ToolResult {
        if !(0.0..=MAX_WAIT_SECS).contains(&args.duration) {
            return ok_text(format!("duration must be 0-{MAX_WAIT_SECS} seconds")).map(|mut r| {
                r.is_error = Some(true);
                r
            });
        }
        tokio::time::sleep(Duration::from_secs_f64(args.duration)).await;
        ok_text("OK")
    }

    #[tool(name = "computer_cursor_position", description = "Get the pointer position as [x, y] in screenshot pixels.")]
    async fn cursor_position(&self, Parameters(_): Parameters<NoArgs>) -> ToolResult {
        self.act("computer_cursor_position", String::new(), || async {
            let (lx, ly) = self.inner.input.location().await?;
            let text = match self.inner.screen.map()?.from_logical(lx, ly) {
                Some((x, y)) => format!("[{x}, {y}]"),
                None => "The pointer is on another display.".to_string(),
            };
            Ok(CallToolResult::success(vec![ContentBlock::text(text)]))
        })
        .await
    }
}

#[tool_handler(
    name = "anycomputer",
    instructions = "Controls this computer's screen, mouse and keyboard. Take a screenshot first; \
        every coordinate is in pixels of the latest screenshot. A pink frame or \"Agent in control\" label on screen is this \
        server's own indicator: ignore it; clicks pass through it. Take a new screenshot after actions \
        to check their effect. If a tool says control is paused, stop and ask the user to resume it."
)]
impl ServerHandler for ComputerUseServer {}
