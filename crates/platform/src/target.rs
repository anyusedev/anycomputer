//! Whether the place an agent is about to click still looks as it did when the
//! agent last looked.
//!
//! Compares a small patch around the point, not the whole screen, so that a
//! clock or a video elsewhere stops nothing. The numbers were chosen on
//! thousands of links and buttons of live websites.

use image::{GenericImageView, RgbaImage};

/// Patches to compare, smallest first, in logical pixels. The middle of a wide
/// button or a list row is often blank, and blank looks like blank wherever the
/// page scrolled to. So use the first patch that has something in it. The last
/// one is as wide as the screen, for long rows with the text at one end.
const PATCHES: [(u32, u32); 7] = [(48, 24), (64, 32), (96, 48), (160, 64), (240, 64), (640, 48), (u32::MAX, 48)];
/// How many edge pixels make a patch recognisable: a short word or an icon.
const ENOUGH_DETAIL: u32 = 30;
/// How much one color channel must differ (of 255) for a pixel to count.
const PIXEL_TOLERANCE: u8 = 24;
/// How many pixels may differ. A blinking text cursor is about this many.
const MAX_CHANGED: u32 = 20;
/// How far a button may shift when the pointer is on it, in logical pixels.
const MAX_SHIFT: i32 = 4;
/// How alike two shapes must be, where 1 is the same.
const SAME_SHAPE: f64 = 0.7;

/// Left, top, width and height.
pub type Rect = (u32, u32, u32, u32);

/// The patch to compare around `point`, in logical pixels of the display.
/// `look` is the raw capture, with `scale` of its pixels per logical one.
pub fn patch(look: &RgbaImage, scale: f64, point: (u32, u32)) -> Rect {
    let size = ((look.width() as f64 / scale) as u32, (look.height() as f64 / scale) as u32);
    let around = |(w, h)| {
        let (left, width) = span(point.0, w, size.0);
        let (top, height) = span(point.1, h, size.1);
        (left, top, width, height)
    };
    let enough = scaled(ENOUGH_DETAIL, scale);
    let found = PATCHES.into_iter().map(around).find(|&rect| detail(look, to_raw(rect, scale)) >= enough);
    found.unwrap_or_else(|| around(PATCHES[PATCHES.len() - 1]))
}

/// A logical rectangle in pixels of the raw capture.
pub fn to_raw((x, y, w, h): Rect, scale: f64) -> Rect {
    let px = |v: u32| (v as f64 * scale).round() as u32;
    (px(x), px(y), px(w), px(h))
}

/// Whether `now`, a capture of the `rect` (in raw pixels) of `look`, shows
/// something else.
pub fn changed(look: &RgbaImage, rect: Rect, now: &RgbaImage, scale: f64) -> bool {
    let (x, y, w, h) = rect;
    // Another size: the display's resolution is not what it was.
    if now.dimensions() != (w, h) || !fits(look, rect) {
        return true;
    }
    let before = look.view(x, y, w, h);
    let differs = before.pixels().zip(now.pixels()).filter(|((_, _, a), b)| distance(a.0, b.0) > PIXEL_TOLERANCE);
    differs.count() as u32 > scaled(MAX_CHANGED, scale)
}

/// Whether `now` shows the same shapes as the `rect` of `look`, in any colors
/// and perhaps a little shifted. Buttons and links change that much when the
/// pointer is on them, so this is for places where the agent has put it.
pub fn same_shape(look: &RgbaImage, rect: Rect, now: &RgbaImage, scale: f64) -> bool {
    let (x, y, w, h) = rect;
    if now.dimensions() != (w, h) || !fits(look, rect) {
        return false;
    }
    let before = Outline::new(&look.view(x, y, w, h).to_image());
    let now = Outline::new(now);
    let step = scale.round().max(1.0) as i32;
    let shifts = || (-MAX_SHIFT..=MAX_SHIFT).map(|i| i * step);
    let margin = (MAX_SHIFT * step) as u32;
    if w <= 2 * margin || h <= 2 * margin {
        return false;
    }
    shifts().any(|dy| shifts().any(|dx| before.likeness(&now, margin, (dx, dy)) >= SAME_SHAPE))
}

/// How much each pixel differs from its neighbours: shapes without colors.
struct Outline {
    width: u32,
    height: u32,
    edges: Vec<f64>,
}

impl Outline {
    fn new(image: &RgbaImage) -> Self {
        let (width, height) = image.dimensions();
        let gray = |x, y| image.get_pixel(x, y).0[..3].iter().map(|&c| f64::from(c)).sum::<f64>() / 3.0;
        let mut edges = Vec::with_capacity((width * height) as usize);
        for y in 0..height {
            for x in 0..width {
                let right = if x + 1 < width { (gray(x, y) - gray(x + 1, y)).abs() } else { 0.0 };
                let below = if y + 1 < height { (gray(x, y) - gray(x, y + 1)).abs() } else { 0.0 };
                edges.push(right + below);
            }
        }
        Self { width, height, edges }
    }

    /// The correlation of this, without a margin, with the other one shifted.
    fn likeness(&self, other: &Self, margin: u32, (dx, dy): (i32, i32)) -> f64 {
        let (mut n, mut a, mut b, mut aa, mut bb, mut ab) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
        for y in margin..self.height - margin {
            let row = (y * self.width) as usize;
            let other_row = (y.wrapping_add_signed(dy) * self.width) as usize;
            for x in margin..self.width - margin {
                let p = self.edges[row + x as usize];
                let q = other.edges[other_row + x.wrapping_add_signed(dx) as usize];
                (n, a, b) = (n + 1.0, a + p, b + q);
                (aa, bb, ab) = (aa + p * p, bb + q * q, ab + p * q);
            }
        }
        let spread = ((aa - a * a / n) * (bb - b * b / n)).sqrt();
        if spread > 0.0 { (ab - a * b / n) / spread } else { 0.0 }
    }
}

/// Lengths grow with the scale of the display, so numbers of pixels grow with its square.
fn scaled(pixels: u32, scale: f64) -> u32 {
    (pixels as f64 * scale * scale) as u32
}

fn span(center: u32, length: u32, limit: u32) -> (u32, u32) {
    let (start, end) = (center.saturating_sub(length / 2), center.saturating_add(length / 2).min(limit));
    (start, end.saturating_sub(start))
}

fn fits(image: &RgbaImage, (x, y, w, h): Rect) -> bool {
    x + w <= image.width() && y + h <= image.height()
}

/// The largest difference in red, green or blue.
fn distance(a: [u8; 4], b: [u8; 4]) -> u8 {
    (0..3).map(|i| a[i].abs_diff(b[i])).max().unwrap_or(0)
}

/// How many pixels differ from the one to the right. Not from the one below:
/// the lines between the rows of a list look the same in every row.
fn detail(image: &RgbaImage, rect: Rect) -> u32 {
    let (x, y, w, h) = rect;
    if !fits(image, rect) {
        return 0;
    }
    let at = |x, y| image.get_pixel(x, y).0;
    let mut edges = 0;
    for j in y..y + h {
        for i in x..x + w {
            edges += u32::from(i + 1 < x + w && distance(at(i, j), at(i + 1, j)) > PIXEL_TOLERANCE);
        }
    }
    edges
}

#[cfg(test)]
mod tests {
    use image::{Rgba, imageops};

    use super::*;

    const WHITE: Rgba<u8> = Rgba([255, 255, 255, 255]);
    const BLACK: Rgba<u8> = Rgba([0, 0, 0, 255]);

    /// A white screen with stripes, like a word, at each of these places.
    fn screen(words: &[(u32, u32)], scale: u32) -> RgbaImage {
        RgbaImage::from_fn(400 * scale, 200 * scale, |x, y| {
            let (x, y) = (x / scale, y / scale);
            let word = words.iter().any(|&(l, t)| (l..l + 30).contains(&x) && (t..t + 10).contains(&y));
            if word && x % 4 < 2 { BLACK } else { WHITE }
        })
    }

    fn changed_at(look: &RgbaImage, now: &RgbaImage, scale: u32, point: (u32, u32)) -> bool {
        let scale = f64::from(scale);
        let rect = to_raw(patch(look, scale, point), scale);
        let now = imageops::crop_imm(now, rect.0, rect.1, rect.2, rect.3).to_image();
        changed(look, rect, &now, scale)
    }

    #[test]
    fn notices_changes_at_the_target_only() {
        for scale in [1, 2] {
            let look = screen(&[(100, 50)], scale);
            assert!(!changed_at(&look, &look, scale, (115, 55)), "nothing changed");
            assert!(!changed_at(&look, &screen(&[(100, 50), (300, 150)], scale), scale, (115, 55)), "elsewhere");
            assert!(changed_at(&look, &screen(&[(100, 62)], scale), scale, (115, 55)), "it moved");
            assert!(changed_at(&look, &screen(&[], scale), scale, (115, 55)), "it is gone");
        }
    }

    #[test]
    fn looks_further_from_a_blank_spot() {
        let look = screen(&[(100, 50)], 1);
        // Between the words of a wide row, with nothing within 60 pixels.
        assert!(changed_at(&look, &screen(&[(100, 90)], 1), 1, (210, 55)));
    }

    #[test]
    fn notices_that_a_list_moved_up() {
        // Long rows with lines between them, and the text at the left.
        let list = |first: u32| {
            RgbaImage::from_fn(1200, 400, |x, y| {
                let (row, in_row) = (first + y / 40, y % 40);
                let text = (10..60).contains(&x) && (15..25).contains(&in_row) && (x / 2 + row * 3) % (4 + row) < 2;
                if text || in_row == 0 { BLACK } else { WHITE }
            })
        };
        assert!(!changed_at(&list(1), &list(1), 1, (600, 100)));
        assert!(changed_at(&list(1), &list(2), 1, (600, 100)));
    }

    #[test]
    fn a_button_under_the_pointer_keeps_its_shape() {
        for scale in [1, 2] {
            let button = |x: u32, top: u32, back: u8, text: u8, stripe: u32| {
                RgbaImage::from_fn(200 * scale, 100 * scale, move |px, py| {
                    let (px, py) = (px / scale, py / scale);
                    let inside = (20..120).contains(&px) && (top..top + 40).contains(&py);
                    let word = (x..x + 40).contains(&px) && (top + 15..top + 25).contains(&py) && (px - x) % stripe < 2;
                    let c = if word {
                        text
                    } else if inside {
                        back
                    } else {
                        255
                    };
                    Rgba([c, c, c, 255])
                })
            };
            let look = button(50, 30, 90, 255, 5);
            let s = f64::from(scale);
            let rect = to_raw(patch(&look, s, (70, 50)), s);
            let same = |now: RgbaImage| {
                let now = imageops::crop_imm(&now, rect.0, rect.1, rect.2, rect.3).to_image();
                assert!(changed(&look, rect, &now, s));
                same_shape(&look, rect, &now, s)
            };
            assert!(same(button(50, 30, 40, 255, 5)), "darker");
            assert!(same(button(50, 30, 240, 20, 5)), "inverted");
            assert!(same(button(50, 27, 40, 255, 5)), "lifted");
            assert!(!same(button(50, 30, 90, 255, 7)), "another word");
            assert!(!same(button(50, 60, 90, 255, 5)), "moved away");
        }
    }

    #[test]
    fn ignores_a_blinking_cursor() {
        for scale in [1, 2] {
            let look = screen(&[(100, 50)], scale);
            let mut now = look.clone();
            for y in 46 * scale..64 * scale {
                for x in 0..scale {
                    now.put_pixel(133 * scale + x, y, BLACK);
                }
            }
            assert!(!changed_at(&look, &now, scale, (120, 55)));
        }
    }

    #[test]
    fn works_at_the_edges_of_the_screen() {
        let look = screen(&[(0, 0)], 1);
        for point in [(0, 0), (399, 199), (399, 0)] {
            assert!(!changed_at(&look, &look, 1, point), "{point:?}");
        }
        assert!(changed_at(&look, &screen(&[], 1), 1, (0, 0)));
    }

    #[test]
    fn another_resolution_is_a_change() {
        let look = screen(&[], 1);
        assert!(changed(&look, (0, 0, 48, 24), &RgbaImage::new(96, 48), 1.0));
    }
}
