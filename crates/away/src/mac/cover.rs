//! An opaque window over each display, above everything else, which the
//! agent's clicks go through.

use std::time::Duration;

use anyhow::{Context, Result, ensure};
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSBox, NSBoxType, NSColor, NSEventMask, NSFont,
    NSScreen, NSTextAlignment, NSTextField, NSTitlePosition, NSWindow, NSWindowCollectionBehavior, NSWindowSharingType,
    NSWindowStyleMask,
};
use objc2_foundation::{NSDate, NSDefaultRunLoopMode, NSPoint, NSRect, NSSize, NSString};

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGShieldingWindowLevel() -> i32;
}

const TEXT: &str = "An agent is using this Mac\n\nPress any key to stop it. The Mac locks at once.";

pub struct Cover {
    main: MainThreadMarker,
    app: Retained<NSApplication>,
    windows: Vec<Retained<NSWindow>>,
    frames: Vec<NSRect>,
}

fn displays(main: MainThreadMarker) -> Vec<NSRect> {
    NSScreen::screens(main).iter().map(|screen| screen.frame()).collect()
}

impl Cover {
    pub fn show() -> Result<Self> {
        let main = MainThreadMarker::new().context("not on the main thread")?;
        let app = NSApplication::sharedApplication(main);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        app.finishLaunching();
        let frames = displays(main);
        ensure!(!frames.is_empty(), "there is no display to cover");
        let windows: Vec<_> = frames.iter().map(|&frame| window(main, frame)).collect();
        let cover = Self { main, app, windows, frames };
        cover.wait(Duration::from_millis(50));
        ensure!(cover.fits(), "the cover doesn't fit the displays");
        Ok(cover)
    }

    /// Whether each display is still as it was, with its window over all of it.
    pub fn fits(&self) -> bool {
        displays(self.main) == self.frames
            && self
                .windows
                .iter()
                .zip(&self.frames)
                .all(|(window, frame)| window.isVisible() && window.frame() == *frame)
    }

    /// Cover the displays as they are now. The old windows go last.
    pub fn refit(&mut self) {
        self.frames = displays(self.main);
        let windows = self.frames.iter().map(|&frame| window(self.main, frame)).collect();
        for old in std::mem::replace(&mut self.windows, windows) {
            old.orderOut(None);
        }
    }

    /// Let macOS draw and do its other work for a while.
    pub fn wait(&self, time: Duration) {
        let until = NSDate::dateWithTimeIntervalSinceNow(time.as_secs_f64());
        // SAFETY: a constant of Foundation.
        let mode = unsafe { NSDefaultRunLoopMode };
        while let Some(event) =
            self.app.nextEventMatchingMask_untilDate_inMode_dequeue(NSEventMask::Any, Some(&until), mode, true)
        {
            self.app.sendEvent(&event);
        }
    }
}

fn window(main: MainThreadMarker, frame: NSRect) -> Retained<NSWindow> {
    // SAFETY: on the main thread. Released only by us, see below.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(main),
            frame,
            NSWindowStyleMask::Borderless,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: `Retained` releases it.
    unsafe { window.setReleasedWhenClosed(false) };
    // macOS tells apps behind an opaque window that nobody can see them, and
    // browsers then stop drawing. So the window says that it isn't opaque, and
    // the box in it covers every pixel. (Learned from HyperNeo's guardian.)
    window.setOpaque(false);
    window.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(0.07, 0.07, 0.09, 0.995)));
    // SAFETY: no preconditions.
    window.setLevel(unsafe { CGShieldingWindowLevel() } as isize + 1);
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    window.setIgnoresMouseEvents(true);
    window.setCanHide(false);
    window.setHidesOnDeactivate(false);
    // Out of the agent's screenshots. ScreenCaptureKit ignores this.
    window.setSharingType(NSWindowSharingType::None);

    let inside = NSRect::new(NSPoint::ZERO, frame.size);
    let solid = NSBox::initWithFrame(NSBox::alloc(main), inside);
    solid.setBoxType(NSBoxType::Custom);
    solid.setTitlePosition(NSTitlePosition::NoTitle);
    solid.setBorderWidth(0.0);
    solid.setContentViewMargins(NSSize::ZERO);
    solid.setFillColor(&NSColor::colorWithSRGBRed_green_blue_alpha(0.07, 0.07, 0.09, 1.0));
    let label = NSTextField::labelWithString(&NSString::from_str(TEXT), main);
    label.setFont(Some(&NSFont::systemFontOfSize(28.0)));
    label.setTextColor(Some(&NSColor::whiteColor()));
    label.setAlignment(NSTextAlignment::Center);
    let height = 140.0;
    label.setFrame(NSRect::new(
        NSPoint::new(0.0, (frame.size.height - height) / 2.0),
        NSSize::new(frame.size.width, height),
    ));
    solid.addSubview(&label);
    window.setContentView(Some(&solid));
    window.orderFrontRegardless();
    window
}
