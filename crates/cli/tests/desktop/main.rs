//! End to end on a real macOS or Linux (X11) desktop: start the server, send
//! it MCP tool calls the way an agent does, and check what reaches a window
//! owned by this test (see `probe`). It moves the real pointer and types, so
//! it only runs when asked:
//!
//! ```text
//! cargo test -p anycomputer-cli --test desktop -- --ignored [name]
//! ```
//!
//! With `ANYCOMPUTER_APP` set to the desktop app's executable, the app is
//! tested too. Windows has its own test, `windows_desktop.rs`.
//!
//! This has its own `main` because macOS only allows windows on the main
//! thread, and because the tests share one pointer and can't run in parallel.

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod probe;
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[path = "../support/mod.rs"]
mod support;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod tests;

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(target_os = "linux")]
    if let [flag, name] = &args[..]
        && flag == probe::APP_FLAG
    {
        return probe::run_app(name);
    }
    if !args.iter().any(|a| a == "--ignored" || a == "--include-ignored") {
        println!("desktop tests ignored: they move the pointer and type; pass --ignored to run them");
        return;
    }
    let filter = args.into_iter().find(|a| !a.starts_with('-')).unwrap_or_default();
    probe::run(move |probe| {
        let (mut passed, mut failed) = (0, Vec::new());
        for (name, test) in tests::ALL.iter().filter(|(name, _)| name.contains(&filter)) {
            println!("test {name} ...");
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                probe.focus();
                test(&probe);
            })) {
                Ok(()) => passed += 1,
                Err(_) => {
                    println!("test {name} FAILED; the window received {:#?}", probe.events());
                    failed.push(*name);
                }
            }
        }
        println!("\n{passed} passed, {} failed {failed:?}", failed.len());
        if !failed.is_empty() || passed == 0 {
            std::process::exit(1);
        }
    });
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn main() {}
