//! Screen capture and the coordinate system the model sees.
//!
//! Three coordinate spaces are involved:
//!
//! * **Screenshot space**: pixels of the (possibly downscaled) image we return
//!   to the model. Every coordinate the model sends is in this space, and
//!   `zoom` does not change it.
//! * **Logical space**: what the OS input APIs take. On macOS this is points
//!   (a Retina display is 2 physical pixels per point); on Linux/X11 and
//!   Windows it is pixels. `xcap` reports monitor position and size in this
//!   space on all of them.
//! * **Physical space**: pixels of the raw capture.
//!
//! `ScreenMap` converts screenshot space to logical space for input, and to
//! physical space for zoom crops.

use std::io::Cursor;
use std::ops::Range;
use std::sync::Mutex;

use anycomputer_protocol::v1::Image;
use image::codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder};
use image::imageops::{self, FilterType};
use image::{ImageEncoder, RgbaImage};
use xcap::Monitor;

use crate::Error;
use crate::limits::{Permit, View};
use crate::os::{Current, Os};
use crate::windows::Rect;

/// Largest screenshot we send to the model, in pixels. Larger screens are
/// downscaled to fit (keeping aspect ratio); smaller ones are sent as-is.
#[derive(Debug, Clone, Copy)]
pub struct ScreenshotBounds {
    pub max_width: u32,
    pub max_height: u32,
}

impl Default for ScreenshotBounds {
    /// 1080p: a good balance between accuracy and image-token cost.
    fn default() -> Self {
        Self { max_width: 1920, max_height: 1080 }
    }
}

impl Error {
    pub(crate) fn capture(e: impl std::fmt::Display) -> Self {
        Error::Capture(e.to_string())
    }
}

/// Geometry of the target display, and how screenshot coordinates map onto it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenMap {
    /// Top-left of the display in global logical coordinates.
    pub origin_x: i32,
    pub origin_y: i32,
    pub logical_width: u32,
    pub logical_height: u32,
    pub physical_width: u32,
    pub physical_height: u32,
    pub shot_width: u32,
    pub shot_height: u32,
}

impl ScreenMap {
    pub fn new(origin: (i32, i32), logical: (u32, u32), physical: (u32, u32), bounds: ScreenshotBounds) -> Self {
        let (shot_width, shot_height) = fit_within(physical, bounds);
        Self {
            origin_x: origin.0,
            origin_y: origin.1,
            logical_width: logical.0,
            logical_height: logical.1,
            physical_width: physical.0,
            physical_height: physical.1,
            shot_width,
            shot_height,
        }
    }

    fn check(&self, x: i32, y: i32) -> Result<(), Error> {
        if x < 0 || y < 0 || x >= self.shot_width as i32 || y >= self.shot_height as i32 {
            return Err(Error::OutOfBounds { x, y, width: self.shot_width, height: self.shot_height });
        }
        Ok(())
    }

    /// Screenshot coordinate -> global logical coordinate for input injection.
    pub fn to_logical(self, x: i32, y: i32) -> Result<(i32, i32), Error> {
        self.check(x, y)?;
        let lx = self.origin_x as f64 + (x as f64 + 0.5) * self.logical_width as f64 / self.shot_width as f64;
        let ly = self.origin_y as f64 + (y as f64 + 0.5) * self.logical_height as f64 / self.shot_height as f64;
        Ok((lx.floor() as i32, ly.floor() as i32))
    }

    /// Global logical coordinate -> screenshot coordinate (None if off this display).
    pub fn locate(&self, lx: i32, ly: i32) -> Option<(i32, i32)> {
        let x = ((lx - self.origin_x) as f64 * self.shot_width as f64 / self.logical_width as f64).floor() as i32;
        let y = ((ly - self.origin_y) as f64 * self.shot_height as f64 / self.logical_height as f64).floor() as i32;
        self.check(x, y).ok().map(|_| (x, y))
    }

    /// Logical rectangle -> the columns and rows of the raw capture that it covers,
    /// and, if `outward`, the ones that it covers in part.
    fn to_pixels(self, rect: Rect, outward: bool) -> (Range<usize>, Range<usize>) {
        let along = |from: i32, to: i32, origin: i32, logical: u32, physical: u32| {
            let pixel = |at: i32| f64::from(at - origin) * f64::from(physical) / f64::from(logical);
            let (from, to) = (pixel(from), pixel(to));
            let (from, to) = if outward { (from.floor(), to.ceil()) } else { (from.ceil(), to.floor()) };
            let (from, to) = (from.clamp(0.0, physical.into()), to.clamp(0.0, physical.into()));
            from as usize..to.max(from) as usize
        };
        (
            along(rect.left, rect.right, self.origin_x, self.logical_width, self.physical_width),
            along(rect.top, rect.bottom, self.origin_y, self.logical_height, self.physical_height),
        )
    }

    /// Screenshot-space rectangle `[x1, y1, x2, y2]` -> physical crop `(x, y, w, h)`.
    pub fn to_physical_rect(self, region: [i32; 4]) -> Result<(u32, u32, u32, u32), Error> {
        let [x1, y1, x2, y2] = region;
        if x2 <= x1 || y2 <= y1 {
            return Err(Error::InvalidArgument(format!(
                "region must be [x1, y1, x2, y2] with x2 > x1 and y2 > y1, got {region:?}"
            )));
        }
        self.check(x1, y1)?;
        // x2/y2 are exclusive, so they may equal the width/height.
        let x2 = x2.min(self.shot_width as i32);
        let y2 = y2.min(self.shot_height as i32);
        let sx = self.physical_width as f64 / self.shot_width as f64;
        let sy = self.physical_height as f64 / self.shot_height as f64;
        let px = (x1 as f64 * sx).floor() as u32;
        let py = (y1 as f64 * sy).floor() as u32;
        let pw = ((x2 as f64 * sx).ceil() as u32).min(self.physical_width).saturating_sub(px).max(1);
        let ph = ((y2 as f64 * sy).ceil() as u32).min(self.physical_height).saturating_sub(py).max(1);
        Ok((px, py, pw, ph))
    }
}

/// Scale `size` down (never up) to fit inside `bounds`, keeping aspect ratio.
pub fn fit_within((w, h): (u32, u32), bounds: ScreenshotBounds) -> (u32, u32) {
    let scale = (bounds.max_width as f64 / w as f64).min(bounds.max_height as f64 / h as f64).min(1.0);
    (((w as f64 * scale).round() as u32).max(1), ((h as f64 * scale).round() as u32).max(1))
}

/// Captures one display. Which display is chosen once at startup.
pub struct Screen {
    display: DisplaySelector,
    bounds: ScreenshotBounds,
    last_map: Mutex<Option<ScreenMap>>,
}

#[derive(Debug, Clone)]
pub enum DisplaySelector {
    Primary,
    Index(usize),
}

impl Screen {
    pub fn new(display: DisplaySelector, bounds: ScreenshotBounds) -> Self {
        Self { display, bounds, last_map: Mutex::new(None) }
    }

    fn monitor(&self) -> Result<Monitor, Error> {
        let monitors = Monitor::all().map_err(Error::capture)?;
        let found = match &self.display {
            DisplaySelector::Primary => monitors
                .iter()
                .position(|m| m.is_primary().unwrap_or(false))
                .or(if monitors.is_empty() { None } else { Some(0) }),
            DisplaySelector::Index(i) => (*i < monitors.len()).then_some(*i),
        };
        let i = found.ok_or_else(|| Error::Capture(format!("display {:?} not found", self.display)))?;
        Ok(monitors.into_iter().nth(i).expect("index checked"))
    }

    fn map_for(&self, monitor: &Monitor, physical: Option<(u32, u32)>) -> Result<ScreenMap, Error> {
        let logical = (monitor.width().map_err(Error::capture)?, monitor.height().map_err(Error::capture)?);
        let physical = match physical {
            Some(p) => p,
            None => {
                let scale = Current::pixel_scale(monitor)?;
                ((logical.0 as f64 * scale).round() as u32, (logical.1 as f64 * scale).round() as u32)
            }
        };
        let origin = (monitor.x().map_err(Error::capture)?, monitor.y().map_err(Error::capture)?);
        Ok(ScreenMap::new(origin, logical, physical, self.bounds))
    }

    /// The current mapping. Uses the one from the last screenshot if there is
    /// one, so clicks always line up with the image the model last saw.
    pub fn map(&self) -> Result<ScreenMap, Error> {
        if let Some(m) = *self.last_map.lock().unwrap() {
            return Ok(m);
        }
        self.map_for(&self.monitor()?, None)
    }

    /// What the job doesn't include is black.
    fn capture_raw(&self, permit: &Permit) -> Result<(RgbaImage, ScreenMap), Error> {
        Current::check_capture()?;
        let monitor = self.monitor()?;
        // Windows can move during the capture. So show only what is allowed both
        // before and after it.
        let before = permit.view()?;
        let mut raw = monitor.capture_image().map_err(Error::capture)?;
        let map = self.map_for(&monitor, Some((raw.width(), raw.height())))?;
        for view in [before, permit.view()?].into_iter().flatten() {
            hide_outside(&mut raw, &map, &view);
        }
        *self.last_map.lock().unwrap() = Some(map);
        Ok((raw, map))
    }

    pub fn screenshot(&self, permit: &Permit) -> Result<Image, Error> {
        let (raw, map) = self.capture_raw(permit)?;
        let img = if (raw.width(), raw.height()) == (map.shot_width, map.shot_height) {
            raw
        } else {
            imageops::resize(&raw, map.shot_width, map.shot_height, FilterType::Triangle)
        };
        encode(&img)
    }

    /// Full-resolution crop of a screenshot-space region, scaled to fit the
    /// screenshot bounds. Coordinates for later actions stay in screenshot space.
    pub fn zoom(&self, region: [i32; 4], permit: &Permit) -> Result<Image, Error> {
        let (raw, map) = self.capture_raw(permit)?;
        let (x, y, w, h) = map.to_physical_rect(region)?;
        let crop = imageops::crop_imm(&raw, x, y, w, h).to_image();
        let (tw, th) = fit_within((w, h), self.bounds);
        let img = if (tw, th) == (w, h) { crop } else { imageops::resize(&crop, tw, th, FilterType::Lanczos3) };
        encode(&img)
    }
}

/// Make everything black that the agent may not see.
fn hide_outside(image: &mut RgbaImage, map: &ScreenMap, view: &View) {
    let (width, height) = (image.width() as usize, image.height() as usize);
    let mut shown = vec![false; width * height];
    // From back to front, so that each window covers what is behind it.
    for (rects, allowed) in view.0.iter().rev() {
        for rect in rects {
            let (columns, rows) = map.to_pixels(*rect, !allowed);
            for row in rows {
                shown[row * width..][columns.clone()].fill(*allowed);
            }
        }
    }
    for (pixel, shown) in image.pixels_mut().zip(shown) {
        if !shown {
            pixel.0 = [0, 0, 0, 255];
        }
    }
}

fn encode(img: &RgbaImage) -> Result<Image, Error> {
    let mut png = Vec::with_capacity((img.width() * img.height()) as usize);
    PngEncoder::new_with_quality(Cursor::new(&mut png), CompressionType::Fast, PngFilter::Adaptive)
        .write_image(img.as_raw(), img.width(), img.height(), image::ExtendedColorType::Rgba8)
        .map_err(|e| Error::Capture(format!("png encode: {e}")))?;
    Ok(Image { data: png, mime_type: "image/png".into(), width: img.width(), height: img.height() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn retina() -> ScreenMap {
        // 1512x982pt MacBook display, 2x Retina, sent as <= 1920x1080.
        ScreenMap::new((0, 0), (1512, 982), (3024, 1964), ScreenshotBounds::default())
    }

    #[test]
    fn fit_keeps_aspect_and_never_upscales() {
        let b = ScreenshotBounds::default();
        assert_eq!(fit_within((3840, 2160), b), (1920, 1080));
        assert_eq!(fit_within((1280, 800), b), (1280, 800));
        assert_eq!(fit_within((3024, 1964), b), (1663, 1080));
    }

    #[test]
    fn retina_maps_to_points() {
        let m = retina();
        assert_eq!((m.shot_width, m.shot_height), (1663, 1080));
        assert_eq!(m.to_logical(0, 0).unwrap(), (0, 0));
        let (x, y) = m.to_logical(1662, 1079).unwrap();
        assert!((1510..1512).contains(&x) && (980..982).contains(&y), "{x},{y}");
        // Centre of the screenshot is the centre of the display.
        let (cx, cy) = m.to_logical(831, 540).unwrap();
        assert!((cx - 756).abs() <= 1 && (cy - 491).abs() <= 1, "{cx},{cy}");
    }

    #[test]
    fn round_trips_through_logical() {
        let m = ScreenMap::new((1920, -200), (2560, 1440), (2560, 1440), ScreenshotBounds::default());
        for (x, y) in [(0, 0), (100, 200), (1919, 1079), (960, 540)] {
            let (lx, ly) = m.to_logical(x, y).unwrap();
            assert_eq!(m.locate(lx, ly), Some((x, y)));
        }
        assert_eq!(m.locate(0, 0), None, "point on another display");
    }

    #[test]
    fn hides_what_is_not_allowed() {
        // Two pixels per point, on a display that starts at (10, 0).
        let map = ScreenMap::new((10, 0), (4, 2), (8, 4), ScreenshotBounds::default());
        let rect = |left, right| vec![Rect { left, top: 0, right, bottom: 2 }];
        // An allowed window on the left half reaches past the edge, and another
        // app covers a part of it.
        let view = View(vec![(rect(11, 12), false), (rect(0, 12), true)]);
        let mut image = RgbaImage::from_pixel(8, 4, image::Rgba([9, 9, 9, 255]));
        hide_outside(&mut image, &map, &view);
        let rows: Vec<String> =
            image.rows().map(|row| row.map(|p| if p.0[0] == 9 { '#' } else { '.' }).collect()).collect();
        assert_eq!(rows, ["##......"; 4]);
    }

    #[test]
    fn rejects_out_of_bounds() {
        let m = retina();
        assert!(m.to_logical(1663, 0).is_err());
        assert!(m.to_logical(-1, 5).is_err());
    }

    #[test]
    fn zoom_rect_scales_to_physical() {
        let m = retina();
        let (x, y, w, h) = m.to_physical_rect([0, 0, 1663, 1080]).unwrap();
        assert_eq!((x, y, w, h), (0, 0, 3024, 1964));
        let (x, y, w, h) = m.to_physical_rect([100, 100, 200, 150]).unwrap();
        assert_eq!((x, y), (181, 181));
        assert!((181..=183).contains(&w) && (90..=92).contains(&h), "{w}x{h}");
        assert!(m.to_physical_rect([10, 10, 5, 20]).is_err());
    }
}
