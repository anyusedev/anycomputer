//! The MCP server. Tool names and inputs mirror the actions of Claude's
//! computer-use tool (`screenshot`, `left_click`, `type`, `zoom`, ...), so an
//! agent loop using the built-in tool can forward its calls here 1:1, and any
//! other MCP client sees a familiar interface.

use std::sync::Arc;
use std::time::Duration;

use anycomputer_platform::{Action, Button, Computer, Output, ScrollDirection};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::{ErrorData, ServerHandler, schemars, tool, tool_handler, tool_router};
use serde::Deserialize;

const MAX_WAIT_SECS: f64 = 30.0;

/// Cheap to clone; every MCP session gets a clone sharing one computer.
#[derive(Clone)]
pub struct ComputerUseServer {
    computer: Arc<dyn Computer>,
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

fn ok() -> ToolResult {
    Ok(CallToolResult::success(vec![ContentBlock::text("OK")]))
}

/// A failure the model can read and adjust to (`isError`), rather than a
/// protocol error.
fn failed(message: impl Into<String>) -> ToolResult {
    Ok(CallToolResult::error(vec![ContentBlock::text(message)]))
}

impl ComputerUseServer {
    pub fn new(computer: Arc<dyn Computer>) -> Self {
        Self { computer }
    }

    async fn perform(&self, action: Action) -> ToolResult {
        let is_screenshot = action == Action::Screenshot;
        match self.computer.perform(action).await {
            Ok(Output::Done) => ok(),
            Ok(Output::Image(image)) => {
                let mut content = vec![ContentBlock::image(STANDARD.encode(&image.png), "image/png")];
                // Not for zoomed images: coordinates never refer to those.
                if is_screenshot {
                    content.push(ContentBlock::text(format!("Screenshot is {}x{} pixels.", image.width, image.height)));
                }
                Ok(CallToolResult::success(content))
            }
            Ok(Output::Position(position)) => {
                let text = match position {
                    Some([x, y]) => format!("[{x}, {y}]"),
                    None => "The pointer is on another display.".to_string(),
                };
                Ok(CallToolResult::success(vec![ContentBlock::text(text)]))
            }
            Err(e) => failed(e.to_string()),
        }
    }

    async fn click(&self, button: Button, count: u32, args: ClickArgs) -> ToolResult {
        self.perform(Action::Click { button, count, at: args.coordinate, modifiers: args.text }).await
    }
}

#[tool_router]
impl ComputerUseServer {
    #[tool(
        name = "computer_screenshot",
        description = "Take a screenshot of the screen. All coordinates you send are pixels in this image."
    )]
    async fn screenshot(&self, Parameters(_): Parameters<NoArgs>) -> ToolResult {
        self.perform(Action::Screenshot).await
    }

    #[tool(
        name = "computer_zoom",
        description = "View a region of the screen at full resolution, for reading small text. \
        region is [x1, y1, x2, y2] in screenshot pixels; later actions still use full-screenshot coordinates."
    )]
    async fn zoom(&self, Parameters(args): Parameters<ZoomArgs>) -> ToolResult {
        self.perform(Action::Zoom { region: args.region }).await
    }

    #[tool(
        name = "computer_left_click",
        description = "Left-click at [x, y] (or at the pointer). Optional text holds modifier keys, e.g. \"shift\"."
    )]
    async fn left_click(&self, Parameters(args): Parameters<ClickArgs>) -> ToolResult {
        self.click(Button::Left, 1, args).await
    }

    #[tool(name = "computer_right_click", description = "Right-click at [x, y] (or at the pointer).")]
    async fn right_click(&self, Parameters(args): Parameters<ClickArgs>) -> ToolResult {
        self.click(Button::Right, 1, args).await
    }

    #[tool(name = "computer_middle_click", description = "Middle-click at [x, y] (or at the pointer).")]
    async fn middle_click(&self, Parameters(args): Parameters<ClickArgs>) -> ToolResult {
        self.click(Button::Middle, 1, args).await
    }

    #[tool(name = "computer_double_click", description = "Double-click at [x, y] (or at the pointer).")]
    async fn double_click(&self, Parameters(args): Parameters<ClickArgs>) -> ToolResult {
        self.click(Button::Left, 2, args).await
    }

    #[tool(
        name = "computer_triple_click",
        description = "Triple-click at [x, y] (or at the pointer), e.g. to select a line."
    )]
    async fn triple_click(&self, Parameters(args): Parameters<ClickArgs>) -> ToolResult {
        self.click(Button::Left, 3, args).await
    }

    #[tool(name = "computer_mouse_move", description = "Move the pointer to [x, y] without clicking.")]
    async fn mouse_move(&self, Parameters(args): Parameters<CoordinateArgs>) -> ToolResult {
        self.perform(Action::MouseMove { to: args.coordinate }).await
    }

    #[tool(
        name = "computer_left_click_drag",
        description = "Press the left button at start_coordinate (or the pointer), drag to coordinate, release."
    )]
    async fn left_click_drag(&self, Parameters(args): Parameters<DragArgs>) -> ToolResult {
        self.perform(Action::Drag { from: args.start_coordinate, to: args.coordinate }).await
    }

    #[tool(
        name = "computer_left_mouse_down",
        description = "Press and hold the left mouse button at [x, y] (or the pointer). Pair with left_mouse_up."
    )]
    async fn left_mouse_down(&self, Parameters(args): Parameters<OptionalCoordinateArgs>) -> ToolResult {
        self.perform(Action::MouseDown { at: args.coordinate }).await
    }

    #[tool(name = "computer_left_mouse_up", description = "Release the left mouse button at [x, y] (or the pointer).")]
    async fn left_mouse_up(&self, Parameters(args): Parameters<OptionalCoordinateArgs>) -> ToolResult {
        self.perform(Action::MouseUp { at: args.coordinate }).await
    }

    #[tool(
        name = "computer_scroll",
        description = "Scroll at [x, y] (or the pointer) by scroll_amount wheel clicks in scroll_direction."
    )]
    async fn scroll(&self, Parameters(args): Parameters<ScrollArgs>) -> ToolResult {
        let direction = match args.scroll_direction {
            ScrollDir::Up => ScrollDirection::Up,
            ScrollDir::Down => ScrollDirection::Down,
            ScrollDir::Left => ScrollDirection::Left,
            ScrollDir::Right => ScrollDirection::Right,
        };
        let (amount, at, modifiers) = (args.scroll_amount, args.coordinate, args.text);
        self.perform(Action::Scroll { direction, amount, at, modifiers }).await
    }

    #[tool(name = "computer_type", description = "Type text at the keyboard focus.")]
    async fn type_text(&self, Parameters(args): Parameters<TypeArgs>) -> ToolResult {
        self.perform(Action::Type { text: args.text }).await
    }

    #[tool(
        name = "computer_key",
        description = "Press a key or chord, xdotool style: \"Return\", \"ctrl+s\", \"cmd+shift+t\". \
        Space-separate several to press them in order. On macOS, cmd/super is Command; on Windows it is the Windows key; on Linux it is Super."
    )]
    async fn key(&self, Parameters(args): Parameters<KeyArgs>) -> ToolResult {
        self.perform(Action::Key { keys: args.text }).await
    }

    #[tool(
        name = "computer_hold_key",
        description = "Hold a key or chord down for duration seconds (max 10), then release it."
    )]
    async fn hold_key(&self, Parameters(args): Parameters<HoldKeyArgs>) -> ToolResult {
        self.perform(Action::HoldKey { keys: args.text, seconds: args.duration }).await
    }

    /// Waiting needs nothing from the computer, so it happens here.
    #[tool(name = "computer_wait", description = "Wait duration seconds (max 30), e.g. for a page to load.")]
    async fn wait(&self, Parameters(args): Parameters<WaitArgs>) -> ToolResult {
        if !(0.0..=MAX_WAIT_SECS).contains(&args.duration) {
            return failed(format!("duration must be 0-{MAX_WAIT_SECS} seconds"));
        }
        tokio::time::sleep(Duration::from_secs_f64(args.duration)).await;
        ok()
    }

    #[tool(name = "computer_cursor_position", description = "Get the pointer position as [x, y] in screenshot pixels.")]
    async fn cursor_position(&self, Parameters(_): Parameters<NoArgs>) -> ToolResult {
        self.perform(Action::CursorPosition).await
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

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use anycomputer_platform::{Error, Image};
    use rmcp::ServiceExt;
    use rmcp::model::CallToolRequestParams;
    use serde_json::{Value, json};

    use super::*;

    /// A computer that notes what it is asked to do, and gives a set answer.
    struct FakeComputer {
        asked: Mutex<Vec<Action>>,
        answer: Result<Output, Error>,
    }

    #[async_trait::async_trait]
    impl Computer for FakeComputer {
        async fn perform(&self, action: Action) -> Result<Output, Error> {
            self.asked.lock().unwrap().push(action);
            self.answer.clone()
        }
    }

    /// Call one tool as an MCP client would. Returns what the computer was
    /// asked to do, and the tool result.
    async fn call(answer: Result<Output, Error>, tool: &'static str, arguments: Value) -> (Vec<Action>, Value) {
        let computer = Arc::new(FakeComputer { asked: Mutex::default(), answer });
        let (client_io, server_io) = tokio::io::duplex(4096);
        let server = ComputerUseServer::new(computer.clone());
        tokio::spawn(async move { server.serve(server_io).await.unwrap().waiting().await });
        let client = ().serve(client_io).await.unwrap();
        let params = CallToolRequestParams::new(tool).with_arguments(arguments.as_object().unwrap().clone());
        let result = serde_json::to_value(client.call_tool(params).await.unwrap()).unwrap();
        let asked = computer.asked.lock().unwrap().clone();
        (asked, result)
    }

    #[tokio::test]
    async fn tools_become_actions() {
        let click = |button, count| Action::Click { button, count, at: Some([1, 2]), modifiers: Some("shift".into()) };
        let click_args = json!({"coordinate": [1, 2], "text": "shift"});
        let cases = [
            ("computer_screenshot", json!({}), Action::Screenshot),
            ("computer_zoom", json!({"region": [1, 2, 3, 4]}), Action::Zoom { region: [1, 2, 3, 4] }),
            ("computer_left_click", click_args.clone(), click(Button::Left, 1)),
            ("computer_right_click", click_args.clone(), click(Button::Right, 1)),
            ("computer_middle_click", click_args.clone(), click(Button::Middle, 1)),
            ("computer_double_click", click_args.clone(), click(Button::Left, 2)),
            ("computer_triple_click", click_args, click(Button::Left, 3)),
            ("computer_mouse_move", json!({"coordinate": [1, 2]}), Action::MouseMove { to: [1, 2] }),
            (
                "computer_left_click_drag",
                json!({"start_coordinate": [1, 2], "coordinate": [3, 4]}),
                Action::Drag { from: Some([1, 2]), to: [3, 4] },
            ),
            ("computer_left_mouse_down", json!({"coordinate": [1, 2]}), Action::MouseDown { at: Some([1, 2]) }),
            ("computer_left_mouse_up", json!({}), Action::MouseUp { at: None }),
            (
                "computer_scroll",
                json!({"scroll_direction": "left", "scroll_amount": 5, "text": "ctrl"}),
                Action::Scroll {
                    direction: ScrollDirection::Left,
                    amount: 5,
                    at: None,
                    modifiers: Some("ctrl".into()),
                },
            ),
            ("computer_type", json!({"text": "hi"}), Action::Type { text: "hi".into() }),
            ("computer_key", json!({"text": "ctrl+s"}), Action::Key { keys: "ctrl+s".into() }),
            (
                "computer_hold_key",
                json!({"text": "shift", "duration": 1.5}),
                Action::HoldKey { keys: "shift".into(), seconds: 1.5 },
            ),
            ("computer_cursor_position", json!({}), Action::CursorPosition),
        ];
        for (tool, arguments, expected) in cases {
            let (asked, result) = call(Ok(Output::Done), tool, arguments).await;
            assert_eq!(asked, [expected], "{tool}");
            assert_eq!(result["content"][0]["text"], "OK", "{tool}");
        }
    }

    #[tokio::test]
    async fn outputs_become_content() {
        let image = Output::Image(Image { png: b"png".to_vec(), width: 20, height: 10 });
        let (_, shot) = call(Ok(image.clone()), "computer_screenshot", json!({})).await;
        assert_eq!(
            (&shot["content"][0]["data"], &shot["content"][0]["mimeType"]),
            (&json!("cG5n"), &json!("image/png"))
        );
        assert_eq!(shot["content"][1]["text"], "Screenshot is 20x10 pixels.");

        let (_, zoomed) = call(Ok(image), "computer_zoom", json!({"region": [0, 0, 1, 1]})).await;
        assert_eq!(zoomed["content"].as_array().unwrap().len(), 1);

        let (_, at) = call(Ok(Output::Position(Some([7, 8]))), "computer_cursor_position", json!({})).await;
        assert_eq!(at["content"][0]["text"], "[7, 8]");
    }

    #[tokio::test]
    async fn failures_become_tool_errors() {
        let (_, result) = call(Err(Error::Paused), "computer_left_click", json!({})).await;
        assert_eq!(result["isError"], true);
        assert_eq!(result["content"][0]["text"], Error::Paused.to_string());
    }

    #[tokio::test]
    async fn waiting_does_not_involve_the_computer() {
        let (asked, result) = call(Err(Error::Paused), "computer_wait", json!({"duration": 0})).await;
        assert!(asked.is_empty());
        assert_eq!(result["content"][0]["text"], "OK");
        let (_, result) = call(Ok(Output::Done), "computer_wait", json!({"duration": 31})).await;
        assert_eq!(result["isError"], true);
    }
}
