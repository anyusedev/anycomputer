//! The MCP server. Tool names and inputs mirror the actions of Claude's
//! computer-use tool (`screenshot`, `left_click`, `type`, `zoom`, ...), so an
//! agent loop using the built-in tool can forward its calls here 1:1, and any
//! other MCP client sees a familiar interface.

use std::sync::Arc;
use std::time::Duration;

use anycomputer_protocol::Computer;
use anycomputer_protocol::v1::perform_request::Action;
use anycomputer_protocol::v1::perform_response::Result as Outcome;
use anycomputer_protocol::v1::{
    Button, Click, CursorPosition, GetCursorPosition, HoldKeys, LeftDrag, LeftMouseDown, LeftMouseUp, MouseMove, Point,
    PressKeys, Region, Screenshot, Scroll, ScrollDirection, TypeText, Zoom,
};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use rmcp::handler::server::tool::ToolCallContext;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation, ServerCapabilities,
    ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, schemars, tool, tool_handler, tool_router};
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
        let is_screenshot = matches!(action, Action::Screenshot(_));
        match self.computer.perform(action.into()).await.result {
            Some(Outcome::Done(_)) => ok(),
            Some(Outcome::Image(image)) => {
                let mut content = vec![ContentBlock::image(STANDARD.encode(&image.data), image.mime_type)];
                // Not for zoomed images: coordinates never refer to those.
                if is_screenshot {
                    content.push(ContentBlock::text(format!("Screenshot is {}x{} pixels.", image.width, image.height)));
                }
                Ok(CallToolResult::success(content))
            }
            Some(Outcome::CursorPosition(CursorPosition { point })) => {
                let text = match point {
                    Some(Point { x, y }) => format!("[{x}, {y}]"),
                    None => "The pointer is on another display.".to_string(),
                };
                Ok(CallToolResult::success(vec![ContentBlock::text(text)]))
            }
            Some(Outcome::Error(e)) => failed(e.message),
            // No tool asks for it.
            Some(Outcome::Info(_)) => failed("the computer gave an answer that doesn't fit the action"),
            None => failed("the computer gave an answer that this server doesn't know; the server may need an update"),
        }
    }

    async fn click(&self, button: Button, count: u32, args: ClickArgs) -> ToolResult {
        let (at, modifiers) = (args.coordinate.map(point), args.text.unwrap_or_default());
        self.perform(Action::Click(Click { button: button.into(), count, at, modifiers })).await
    }
}

fn point([x, y]: [i32; 2]) -> Point {
    Point { x, y }
}

// Agents that stay connected while the app updates itself keep the list of tools of
// the older version. So a tool has to go on accepting what it accepted before.
#[tool_router(vis = "pub(crate)")]
impl ComputerUseServer {
    #[tool(
        name = "computer_screenshot",
        description = "Take a screenshot of the screen. All coordinates you send are pixels in this image."
    )]
    async fn screenshot(&self, Parameters(_): Parameters<NoArgs>) -> ToolResult {
        self.perform(Action::Screenshot(Screenshot {})).await
    }

    #[tool(
        name = "computer_zoom",
        description = "View a region of the screen at full resolution, for reading small text. \
        region is [x1, y1, x2, y2] in screenshot pixels; later actions still use full-screenshot coordinates."
    )]
    async fn zoom(&self, Parameters(args): Parameters<ZoomArgs>) -> ToolResult {
        let [left, top, right, bottom] = args.region;
        self.perform(Action::Zoom(Zoom { region: Some(Region { left, top, right, bottom }) })).await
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
        self.perform(Action::MouseMove(MouseMove { to: Some(point(args.coordinate)) })).await
    }

    #[tool(
        name = "computer_left_click_drag",
        description = "Press the left button at start_coordinate (or the pointer), drag to coordinate, release."
    )]
    async fn left_click_drag(&self, Parameters(args): Parameters<DragArgs>) -> ToolResult {
        let (from, to) = (args.start_coordinate.map(point), Some(point(args.coordinate)));
        self.perform(Action::LeftDrag(LeftDrag { from, to })).await
    }

    #[tool(
        name = "computer_left_mouse_down",
        description = "Press and hold the left mouse button at [x, y] (or the pointer). Pair with left_mouse_up."
    )]
    async fn left_mouse_down(&self, Parameters(args): Parameters<OptionalCoordinateArgs>) -> ToolResult {
        self.perform(Action::LeftMouseDown(LeftMouseDown { at: args.coordinate.map(point) })).await
    }

    #[tool(name = "computer_left_mouse_up", description = "Release the left mouse button at [x, y] (or the pointer).")]
    async fn left_mouse_up(&self, Parameters(args): Parameters<OptionalCoordinateArgs>) -> ToolResult {
        self.perform(Action::LeftMouseUp(LeftMouseUp { at: args.coordinate.map(point) })).await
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
        let (at, modifiers) = (args.coordinate.map(point), args.text.unwrap_or_default());
        self.perform(Action::Scroll(Scroll { direction: direction.into(), amount: args.scroll_amount, at, modifiers }))
            .await
    }

    #[tool(name = "computer_type", description = "Type text at the keyboard focus.")]
    async fn type_text(&self, Parameters(args): Parameters<TypeArgs>) -> ToolResult {
        self.perform(Action::TypeText(TypeText { text: args.text })).await
    }

    #[tool(
        name = "computer_key",
        description = "Press a key or chord, xdotool style: \"Return\", \"ctrl+s\", \"cmd+shift+t\". \
        Space-separate several to press them in order. On macOS, cmd/super is Command; on Windows it is the Windows key; on Linux it is Super."
    )]
    async fn key(&self, Parameters(args): Parameters<KeyArgs>) -> ToolResult {
        self.perform(Action::PressKeys(PressKeys { keys: args.text })).await
    }

    #[tool(
        name = "computer_hold_key",
        description = "Hold a key or chord down for duration seconds (max 10), then release it."
    )]
    async fn hold_key(&self, Parameters(args): Parameters<HoldKeyArgs>) -> ToolResult {
        self.perform(Action::HoldKeys(HoldKeys { keys: args.text, seconds: args.duration })).await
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
        self.perform(Action::GetCursorPosition(GetCursorPosition {})).await
    }
}

const INSTRUCTIONS: &str = "Controls this computer's screen, mouse and keyboard. Take a screenshot first; \
    every coordinate is in pixels of the latest screenshot. A pink frame or \"Agent in control\" label on screen is this \
    server's own indicator: ignore it; clicks pass through it. Take a new screenshot after actions \
    to check their effect. If a tool says control is paused, stop and ask the user to resume it.";

/// What the server tells clients about itself.
pub(crate) fn server_config() -> ServerConfig {
    ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
        .with_server_info(Implementation::new("anycomputer", env!("CARGO_PKG_VERSION")))
        .with_instructions(INSTRUCTIONS)
}

#[tool_handler]
impl ServerHandler for ComputerUseServer {
    fn get_info(&self) -> ServerConfig {
        server_config()
    }

    /// Like the one that `tool_handler` makes, but it drops the call when the
    /// client cancels it, e.g. because the user stopped the agent. That cuts
    /// the action short.
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let cancelled = context.ct.clone();
        let tools = Self::tool_router();
        let call = ToolCallContext::new(self, request, context);
        tokio::select! {
            result = tools.call(call) => result,
            // Nobody gets this answer.
            _ = cancelled.cancelled() => Err(ErrorData::internal_error("cancelled", None)),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Mutex;

    use anycomputer_protocol::v1::error::Code;
    use anycomputer_protocol::v1::{
        Call, Done, Error, FromComputer, Image, PerformRequest, PerformResponse, Reply, ToComputer, from_computer,
        to_computer,
    };
    use prost::Message;
    use rmcp::ServiceExt;
    use serde_json::{Value, json};

    use super::*;

    /// A computer that notes what it is asked to do, and gives a set answer.
    struct FakeComputer {
        asked: Mutex<Vec<PerformRequest>>,
        answer: PerformResponse,
    }

    #[async_trait::async_trait]
    impl Computer for FakeComputer {
        async fn perform(&self, request: PerformRequest) -> PerformResponse {
            self.asked.lock().unwrap().push(request);
            self.answer.clone()
        }
    }

    /// A computer at the other end of a link: everything to and from it passes
    /// through the bytes that would be sent.
    struct Remote(Arc<FakeComputer>);

    #[async_trait::async_trait]
    impl Computer for Remote {
        async fn perform(&self, request: PerformRequest) -> PerformResponse {
            let call = to_computer::Message::Call(Call { id: 7, request: Some(request) });
            let sent = ToComputer { message: Some(call) }.encode_to_vec();

            let Some(to_computer::Message::Call(call)) = ToComputer::decode(sent.as_slice()).unwrap().message else {
                panic!("not a call")
            };
            let response = self.0.perform(call.request.unwrap()).await;
            let reply = from_computer::Message::Reply(Reply { id: call.id, response: Some(response) });
            let sent = FromComputer { message: Some(reply) }.encode_to_vec();

            let Some(from_computer::Message::Reply(reply)) = FromComputer::decode(sent.as_slice()).unwrap().message
            else {
                panic!("not a reply")
            };
            assert_eq!(reply.id, 7);
            reply.response.unwrap()
        }
    }

    /// Call one tool as an MCP client would, on a computer in this process and
    /// on a remote one. Checks that there is no difference, and returns what
    /// the computer was asked to do, and the tool result.
    async fn call(answer: impl Into<PerformResponse>, tool: &'static str, arguments: Value) -> (Vec<Action>, Value) {
        let answer = answer.into();
        let fake = || Arc::new(FakeComputer { asked: Mutex::default(), answer: answer.clone() });
        let (local, remote) = (fake(), fake());
        let local_result = call_on(local.clone(), tool, &arguments).await;
        let remote_result = call_on(Arc::new(Remote(remote.clone())), tool, &arguments).await;
        let asked = local.asked.lock().unwrap().clone();
        assert_eq!(asked, *remote.asked.lock().unwrap(), "{tool}");
        assert_eq!(local_result, remote_result, "{tool}");
        (asked.into_iter().map(|request| request.action.unwrap()).collect(), local_result)
    }

    async fn call_on(computer: Arc<dyn Computer>, tool: &'static str, arguments: &Value) -> Value {
        let (client_io, server_io) = tokio::io::duplex(4096);
        let server = ComputerUseServer::new(computer);
        tokio::spawn(async move { server.serve(server_io).await.unwrap().waiting().await });
        let client = ().serve(client_io).await.unwrap();
        let params = CallToolRequestParams::new(tool).with_arguments(arguments.as_object().unwrap().clone());
        serde_json::to_value(client.call_tool(params).await.unwrap()).unwrap()
    }

    fn done() -> Outcome {
        Outcome::Done(Done {})
    }

    fn paused() -> Outcome {
        Outcome::Error(Error { code: Code::Paused.into(), message: "paused by the user".into() })
    }

    #[tokio::test]
    async fn tools_become_actions() {
        let at = Some(Point { x: 1, y: 2 });
        let click = |button: Button, count| {
            Action::Click(Click { button: button.into(), count, at, modifiers: "shift".into() })
        };
        let click_args = json!({"coordinate": [1, 2], "text": "shift"});
        let cases = [
            ("computer_screenshot", json!({}), Action::Screenshot(Screenshot {})),
            (
                "computer_zoom",
                json!({"region": [1, 2, 3, 4]}),
                Action::Zoom(Zoom { region: Some(Region { left: 1, top: 2, right: 3, bottom: 4 }) }),
            ),
            ("computer_left_click", click_args.clone(), click(Button::Left, 1)),
            ("computer_right_click", click_args.clone(), click(Button::Right, 1)),
            ("computer_middle_click", click_args.clone(), click(Button::Middle, 1)),
            ("computer_double_click", click_args.clone(), click(Button::Left, 2)),
            ("computer_triple_click", click_args, click(Button::Left, 3)),
            ("computer_mouse_move", json!({"coordinate": [1, 2]}), Action::MouseMove(MouseMove { to: at })),
            (
                "computer_left_click_drag",
                json!({"start_coordinate": [1, 2], "coordinate": [3, 4]}),
                Action::LeftDrag(LeftDrag { from: at, to: Some(Point { x: 3, y: 4 }) }),
            ),
            ("computer_left_mouse_down", json!({"coordinate": [1, 2]}), Action::LeftMouseDown(LeftMouseDown { at })),
            ("computer_left_mouse_up", json!({}), Action::LeftMouseUp(LeftMouseUp { at: None })),
            (
                "computer_scroll",
                json!({"scroll_direction": "left", "scroll_amount": 5, "text": "ctrl"}),
                Action::Scroll(Scroll {
                    direction: ScrollDirection::Left.into(),
                    amount: 5,
                    at: None,
                    modifiers: "ctrl".into(),
                }),
            ),
            ("computer_type", json!({"text": "hi"}), Action::TypeText(TypeText { text: "hi".into() })),
            ("computer_key", json!({"text": "ctrl+s"}), Action::PressKeys(PressKeys { keys: "ctrl+s".into() })),
            (
                "computer_hold_key",
                json!({"text": "shift", "duration": 1.5}),
                Action::HoldKeys(HoldKeys { keys: "shift".into(), seconds: 1.5 }),
            ),
            ("computer_cursor_position", json!({}), Action::GetCursorPosition(GetCursorPosition {})),
        ];
        for (tool, arguments, expected) in cases {
            let (asked, result) = call(done(), tool, arguments).await;
            assert_eq!(asked, [expected], "{tool}");
            assert_eq!(result["content"][0]["text"], "OK", "{tool}");
        }
    }

    #[tokio::test]
    async fn outputs_become_content() {
        let image =
            Outcome::Image(Image { data: b"png".to_vec(), mime_type: "image/png".into(), width: 20, height: 10 });
        let (_, shot) = call(image.clone(), "computer_screenshot", json!({})).await;
        assert_eq!(
            (&shot["content"][0]["data"], &shot["content"][0]["mimeType"]),
            (&json!("cG5n"), &json!("image/png"))
        );
        assert_eq!(shot["content"][1]["text"], "Screenshot is 20x10 pixels.");

        let (_, zoomed) = call(image, "computer_zoom", json!({"region": [0, 0, 1, 1]})).await;
        assert_eq!(zoomed["content"].as_array().unwrap().len(), 1);

        for (point, text) in [(Some(Point { x: 0, y: 8 }), "[0, 8]"), (None, "The pointer is on another display.")] {
            let position = Outcome::CursorPosition(CursorPosition { point });
            let (_, at) = call(position, "computer_cursor_position", json!({})).await;
            assert_eq!(at["content"][0]["text"], text);
        }
    }

    #[tokio::test]
    async fn failures_become_tool_errors() {
        let (_, result) = call(paused(), "computer_left_click", json!({})).await;
        assert_eq!(result["isError"], true);
        assert_eq!(result["content"][0]["text"], "paused by the user");
        // A kind of result that was added to the protocol later.
        let (_, result) = call(PerformResponse { result: None }, "computer_left_click", json!({})).await;
        assert_eq!(result["isError"], true);
    }

    #[tokio::test]
    async fn waiting_does_not_involve_the_computer() {
        let (asked, result) = call(paused(), "computer_wait", json!({"duration": 0})).await;
        assert!(asked.is_empty());
        assert_eq!(result["content"][0]["text"], "OK");
        let (_, result) = call(done(), "computer_wait", json!({"duration": 31})).await;
        assert_eq!(result["isError"], true);
    }

    const README: &str = include_str!("../../../README.md");

    /// The rows of the README's table with this first column: the names in
    /// backticks in the first two cells.
    fn readme_table(first_column: &str) -> Vec<[Vec<&'static str>; 2]> {
        let names = |cell: &'static str| cell.split('`').skip(1).step_by(2).collect();
        let table = README.lines().skip_while(|line| !line.starts_with(&format!("| {first_column} |")));
        let rows = table.skip(2).take_while(|line| line.starts_with('|'));
        rows.map(|row| {
            let mut cells = row.split('|').skip(1);
            [names(cells.next().unwrap()), names(cells.next().unwrap())]
        })
        .collect()
    }

    /// If this fails, change the README to match the code.
    #[test]
    fn readme_lists_the_tools() {
        let in_readme: BTreeMap<_, BTreeSet<_>> = readme_table("Tool")
            .into_iter()
            .flat_map(|[tools, inputs]| tools.into_iter().map(move |tool| (tool.to_string(), inputs.clone())))
            .map(|(tool, inputs)| (tool, inputs.into_iter().map(String::from).collect()))
            .collect();
        let tools = ComputerUseServer::tool_router().list_all();
        let in_code = tools.iter().map(|tool| {
            let required = tool.input_schema.get("required").and_then(Value::as_array);
            let is_required = |name: &String| required.is_some_and(|r| r.iter().any(|n| n == name));
            let inputs = tool.input_schema.get("properties").and_then(Value::as_object).into_iter().flatten();
            let inputs = inputs.map(|(name, _)| if is_required(name) { name.clone() } else { format!("{name}?") });
            (tool.name.to_string(), inputs.collect())
        });
        assert_eq!(in_readme, in_code.collect());

        let (_, example) = README.split_once("```json").unwrap();
        let example: Value = serde_json::from_str(example.split_once("```").unwrap().0).unwrap();
        let tool = tools.iter().find(|tool| example["name"] == *tool.name).expect("the example is one of the tools");
        let tool = serde_json::to_value(tool).unwrap();
        assert_eq!(example, tool, "the README should have:\n{}", serde_json::to_string_pretty(&tool).unwrap());
    }

    /// If this fails, change the README to match the protocol.
    #[test]
    fn readme_lists_the_actions() {
        let in_readme: BTreeSet<_> = readme_table("Action").into_iter().flat_map(|[actions, _]| actions).collect();
        assert_eq!(in_readme, anycomputer_protocol::ACTIONS.iter().copied().collect());
    }
}
