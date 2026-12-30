//! End to end on a real Windows desktop: drive the `anycomputer` binary over
//! stdio against a text box owned by this test. It moves the real pointer and
//! types, so it only runs when asked:
//!
//! ```text
//! cargo test -p anycomputer-cli --test windows_desktop -- --ignored
//! ```
#![cfg(windows)]

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DispatchMessageW, ES_AUTOVSCROLL, ES_MULTILINE, GetCursorPos, GetMessageW, GetSystemMetrics, MSG,
    SM_CXSCREEN, SM_CYSCREEN, SendMessageW, TranslateMessage, WINDOW_STYLE, WM_GETTEXT, WS_EX_TOPMOST, WS_POPUP,
    WS_VISIBLE,
};
use windows::core::w;

struct Server {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl Server {
    fn start() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_anycomputer"))
            .arg("stdio")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (stdin, stdout) = (child.stdin.take().unwrap(), BufReader::new(child.stdout.take().unwrap()));
        let mut server = Self { child, stdin, stdout, next_id: 1 };
        server.request(
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "0"}}),
        );
        server.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
        server
    }

    fn send(&mut self, message: Value) {
        writeln!(self.stdin, "{message}").unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        loop {
            let mut line = String::new();
            assert!(self.stdout.read_line(&mut line).unwrap() > 0, "server exited");
            let reply: Value = serde_json::from_str(&line).unwrap();
            if reply["id"] == id {
                return reply["result"].clone();
            }
        }
    }

    /// Call a tool and return the text of its result.
    fn call(&mut self, tool: &str, arguments: Value) -> String {
        let result = self.request("tools/call", json!({"name": tool, "arguments": arguments}));
        assert_ne!(result["isError"], true, "{tool}: {result}");
        let content = result["content"].as_array().unwrap();
        content.iter().filter_map(|c| c["text"].as_str()).collect()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Show a topmost multi-line text box at `rect` (x, y, w, h), on a thread
/// that serves its messages until the process exits.
fn show_text_box((x, y, w, h): (i32, i32, i32, i32)) -> HWND {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let style = WS_POPUP | WS_VISIBLE | WINDOW_STYLE((ES_MULTILINE | ES_AUTOVSCROLL) as u32);
        // SAFETY: standard window creation and message loop, on one thread.
        unsafe {
            let hwnd = CreateWindowExW(WS_EX_TOPMOST, w!("EDIT"), None, style, x, y, w, h, None, None, None, None);
            tx.send(hwnd.unwrap().0 as isize).unwrap();
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    });
    HWND(rx.recv().unwrap() as *mut _)
}

fn text_of(hwnd: HWND) -> String {
    let mut buf = [0u16; 1024];
    // SAFETY: the buffer is as long as WPARAM says and outlives the call.
    let len =
        unsafe { SendMessageW(hwnd, WM_GETTEXT, Some(WPARAM(buf.len())), Some(LPARAM(buf.as_mut_ptr() as isize))) };
    String::from_utf16(&buf[..len.0 as usize]).unwrap()
}

#[track_caller]
fn expect_text(hwnd: HWND, expected: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while text_of(hwnd) != expected && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(text_of(hwnd), expected);
}

#[test]
#[ignore = "needs an interactive desktop; moves the pointer and types"]
fn drives_a_text_box() {
    // Real pixels here too, so positions can be compared with the server's.
    // SAFETY: plain calls, before any window exists.
    let (width, height) = unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).unwrap();
        (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN))
    };
    // Bottom right, where a wrong scale factor misses by the most.
    let (x, y) = (width * 3 / 4, height * 3 / 4);
    let text_box = show_text_box((x - 60, y - 40, 120, 80));

    let mut server = Server::start();
    let shot = server.call("computer_screenshot", json!({}));
    let size = shot.trim_start_matches("Screenshot is ").trim_end_matches(" pixels.");
    let (shot_width, shot_height) = size.split_once('x').unwrap();
    let to_shot = |v: i32, shot: &str, screen: i32| v * shot.parse::<i32>().unwrap() / screen;
    let target = [to_shot(x, shot_width, width), to_shot(y, shot_height, height)];

    server.call("computer_left_click", json!({"coordinate": target}));
    let mut at = POINT::default();
    // SAFETY: plain query.
    unsafe { GetCursorPos(&mut at) }.unwrap();
    assert!((at.x - x).abs() <= 2 && (at.y - y).abs() <= 2, "aimed at ({x}, {y}), pointer is at {at:?}");

    // Line breaks come out once each, and non-ASCII text survives.
    server.call("computer_type", json!({"text": "One\ntwo\r\nthré\tE"}));
    expect_text(text_box, "One\r\ntwo\r\nthré\tE");

    // Chords, shifted characters, and characters next to modifiers. (Select
    // with the arrow-pad keys: this kind of text box has no Ctrl+A.)
    server.call("computer_key", json!({"text": "ctrl+Home ctrl+shift+End ctrl+x A b shift+c plus"}));
    expect_text(text_box, "AbC+");
}
