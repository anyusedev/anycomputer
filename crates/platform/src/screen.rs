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
use std::sync::Mutex;

use anycomputer_protocol::v1::Image;
use fast_image_resize::images::{Image as Pixels, ImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder};
use image::imageops;
use image::{ExtendedColorType, ImageEncoder, ImageResult, RgbaImage};
use xcap::Monitor;

use crate::Error;
use crate::os::{Current, OpenWindow, Os};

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

    fn capture_raw(&self) -> Result<(RgbaImage, ScreenMap), Error> {
        Current::check_capture()?;
        let monitor = self.monitor()?;
        let raw = monitor.capture_image().map_err(Error::capture)?;
        let map = self.map_for(&monitor, Some((raw.width(), raw.height())))?;
        *self.last_map.lock().unwrap() = Some(map);
        Ok((raw, map))
    }

    /// What the display shows, to compare with a later one. Nothing if it can't
    /// be captured.
    pub fn glimpse(&self) -> Option<RgbaImage> {
        Current::check_capture().ok()?;
        self.monitor().ok()?.capture_image().ok()
    }

    pub fn screenshot(&self) -> Result<Image, Error> {
        let (raw, map) = self.capture_raw()?;
        shrink(raw, &map)
    }

    /// A picture of one window, and how its coordinates map onto the screen.
    pub fn window_picture(&self, window: &OpenWindow) -> Result<(Image, ScreenMap), Error> {
        Current::check_capture()?;
        let raw = Current::capture_window(window)?;
        let map = ScreenMap::new(window.origin, window.size, raw.dimensions(), self.bounds);
        Ok((shrink(raw, &map)?, map))
    }

    /// Full-resolution crop of a screenshot-space region, scaled to fit the
    /// screenshot bounds. Coordinates for later actions stay in screenshot space.
    pub fn zoom(&self, region: [i32; 4]) -> Result<Image, Error> {
        let (raw, map) = self.capture_raw()?;
        let (x, y, w, h) = map.to_physical_rect(region)?;
        let crop = imageops::crop_imm(&raw, x, y, w, h).to_image();
        let (tw, th) = fit_within((w, h), self.bounds);
        let img = if (tw, th) == (w, h) { crop } else { resize(&crop, (tw, th), FilterType::Lanczos3)? };
        encode(&img)
    }
}

fn shrink(raw: RgbaImage, map: &ScreenMap) -> Result<Image, Error> {
    if raw.dimensions() == (map.shot_width, map.shot_height) {
        return encode(&raw);
    }
    encode(&resize(&raw, (map.shot_width, map.shot_height), FilterType::Bilinear)?)
}

/// Like `imageops::resize`, but about ten times as fast, which matters on Retina displays.
fn resize(img: &RgbaImage, (width, height): (u32, u32), filter: FilterType) -> Result<RgbaImage, Error> {
    let error = |e: &dyn std::fmt::Display| Error::Capture(format!("can't resize the image: {e}"));
    let from = ImageRef::new(img.width(), img.height(), img.as_raw(), PixelType::U8x4).map_err(|e| error(&e))?;
    let mut to = Pixels::new(width, height, PixelType::U8x4);
    // Screens aren't transparent.
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(filter)).use_alpha(false);
    Resizer::new().resize(&from, &mut to, &options).map_err(|e| error(&e))?;
    Ok(RgbaImage::from_raw(width, height, to.into_vec()).expect("four bytes for each pixel"))
}

/// Largest encoded image. Claude Desktop refuses tool results over 1 MB, and the
/// base64 of this many bytes is 0.93 MB.
const MAX_IMAGE_BYTES: usize = 700_000;

/// Encode an image in at most `MAX_IMAGE_BYTES`: as a PNG, which keeps text sharp,
/// or if that is too large, as with a photo on the screen, as the best JPEG that fits.
fn encode(img: &RgbaImage) -> Result<Image, Error> {
    let (width, height) = img.dimensions();
    // Screens aren't transparent, and JPEG can't be.
    let rgb: Vec<u8> = img.pixels().flat_map(|p| [p[0], p[1], p[2]]).collect();
    let write = |encoder: &dyn Fn(&mut Vec<u8>) -> ImageResult<()>| {
        let mut data = Vec::with_capacity(MAX_IMAGE_BYTES);
        encoder(&mut data).map(|()| data).map_err(|e| Error::Capture(format!("can't encode the image: {e}")))
    };
    let mut data = write(&|out| {
        PngEncoder::new_with_quality(Cursor::new(out), CompressionType::Fast, PngFilter::Adaptive).write_image(
            &rgb,
            width,
            height,
            ExtendedColorType::Rgb8,
        )
    })?;
    let mut mime_type = "image/png";
    for quality in [90, 75, 50, 25, 10] {
        if data.len() <= MAX_IMAGE_BYTES {
            break;
        }
        mime_type = "image/jpeg";
        data = write(&|out| {
            JpegEncoder::new_with_quality(out, quality).write_image(&rgb, width, height, ExtendedColorType::Rgb8)
        })?;
    }
    Ok(Image { data, mime_type: mime_type.into(), width, height, front_window: None })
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

    /// Encodes the image, and decodes it as the type that it is said to be.
    fn round_trip(img: &RgbaImage) -> (Image, RgbaImage) {
        let encoded = encode(img).unwrap();
        assert!(encoded.data.len() <= MAX_IMAGE_BYTES, "{} bytes", encoded.data.len());
        assert_eq!((encoded.width, encoded.height), img.dimensions());
        let format = image::ImageFormat::from_mime_type(&encoded.mime_type).unwrap();
        let decoded = image::load_from_memory_with_format(&encoded.data, format).unwrap().into_rgba8();
        assert_eq!(decoded.dimensions(), img.dimensions());
        (encoded, decoded)
    }

    /// An image with up to `noise` added to each color of a gradient.
    fn noisy(noise: u32) -> RgbaImage {
        let mut random = 1u32;
        RgbaImage::from_fn(960, 540, |x, y| {
            let mut color = |base: u32| {
                random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (base + (random >> 16) % (noise + 1)).min(255) as u8
            };
            image::Rgba([color(x / 8), color(y / 4), color(60), 255])
        })
    }

    #[test]
    fn plain_screens_stay_exact() {
        let img = RgbaImage::from_fn(1920, 1080, |x, y| image::Rgba([(x / 64) as u8, (y / 8 % 2) as u8 * 255, 7, 255]));
        let (encoded, decoded) = round_trip(&img);
        assert_eq!(encoded.mime_type, "image/png");
        assert!(decoded == img);
    }

    #[test]
    fn busy_screens_become_jpegs_that_fit() {
        let img = noisy(24);
        let (encoded, decoded) = round_trip(&img);
        assert_eq!(encoded.mime_type, "image/jpeg");
        let off = img.as_raw().iter().zip(decoded.as_raw()).map(|(a, b)| u64::from(a.abs_diff(*b))).sum::<u64>();
        let average = off as f64 / img.as_raw().len() as f64;
        assert!(average < 6.0, "off by {average} on average");
        // Nothing but noise is as bad as it gets.
        assert_eq!(round_trip(&noisy(255)).0.mime_type, "image/jpeg");
    }

    #[test]
    fn resizing_gives_the_same_picture() {
        let img = noisy(60);
        for (filter, slow) in [
            (FilterType::Bilinear, imageops::FilterType::Triangle),
            (FilterType::Lanczos3, imageops::FilterType::Lanczos3),
        ] {
            let (fast, slow) = (resize(&img, (600, 338), filter).unwrap(), imageops::resize(&img, 600, 338, slow));
            let off = fast.as_raw().iter().zip(slow.as_raw()).map(|(a, b)| a.abs_diff(*b)).max();
            assert!(off <= Some(2), "{filter:?} is off by {off:?}");
        }
    }
}
