//! Rectangles in logical (desktop) coordinates and in image pixels, and the mapping between them.
//!
//! Wayland desktops lay monitors out in logical coordinates, while captured images are in physical
//! pixels. A monitor at 200% scale is 1280 logical units wide but 2560 pixels wide in a capture.

/// A point in logical coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    pub fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

/// A rectangle in logical coordinates. Width and height are never negative.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width: width.max(0),
            height: height.max(0),
        }
    }

    /// The rectangle spanned by two corner points, in either order, rounded outwards to whole
    /// logical units.
    pub fn from_corners(a: Point, b: Point) -> Self {
        let left = a.x.min(b.x).floor() as i32;
        let top = a.y.min(b.y).floor() as i32;
        let right = a.x.max(b.x).ceil() as i32;
        let bottom = a.y.max(b.y).ceil() as i32;
        Self::new(left, top, right - left, bottom - top)
    }

    pub fn right(&self) -> i32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.height
    }

    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// The smallest rectangle containing every rectangle given, or `None` if there are none.
    pub fn bounding<'a>(rects: impl IntoIterator<Item = &'a Rect>) -> Option<Rect> {
        rects.into_iter().copied().reduce(|acc, r| {
            let left = acc.x.min(r.x);
            let top = acc.y.min(r.y);
            let right = acc.right().max(r.right());
            let bottom = acc.bottom().max(r.bottom());
            Rect::new(left, top, right - left, bottom - top)
        })
    }

    /// The same rectangle expressed relative to `origin`.
    pub fn relative_to(&self, origin: &Rect) -> Rect {
        Rect::new(
            self.x - origin.x,
            self.y - origin.y,
            self.width,
            self.height,
        )
    }

    /// Moves the rectangle by the given offset, keeping it inside `bounds`. A rectangle larger than
    /// `bounds` is pinned to its top-left corner.
    pub fn moved_within(&self, dx: i32, dy: i32, bounds: &Rect) -> Rect {
        let max_x = (bounds.right() - self.width).max(bounds.x);
        let max_y = (bounds.bottom() - self.height).max(bounds.y);
        Rect::new(
            (self.x + dx).clamp(bounds.x, max_x),
            (self.y + dy).clamp(bounds.y, max_y),
            self.width,
            self.height,
        )
    }

    /// Grows or shrinks the rectangle by moving its right and bottom edges, keeping it at least one
    /// unit in each direction and inside `bounds`.
    pub fn resized_within(&self, dw: i32, dh: i32, bounds: &Rect) -> Rect {
        let max_width = (bounds.right() - self.x).max(1);
        let max_height = (bounds.bottom() - self.y).max(1);
        Rect::new(
            self.x,
            self.y,
            (self.width + dw).clamp(1, max_width),
            (self.height + dh).clamp(1, max_height),
        )
    }

    /// Whether `point` lies inside the rectangle. The right and bottom edges are outside.
    pub fn contains(&self, point: Point) -> bool {
        point.x >= f64::from(self.x)
            && point.x < f64::from(self.right())
            && point.y >= f64::from(self.y)
            && point.y < f64::from(self.bottom())
    }

    /// The overlap with `other`, or `None` if they don't overlap.
    pub fn intersection(&self, other: &Rect) -> Option<Rect> {
        let left = self.x.max(other.x);
        let top = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        (right > left && bottom > top).then(|| Rect::new(left, top, right - left, bottom - top))
    }

    /// Converts to image pixels at the given scale, rounding outwards so no selected content is
    /// lost, and clamped to an image of `image_width` by `image_height` pixels.
    pub fn to_pixels(&self, scale: f64, image_width: u32, image_height: u32) -> PixelRect {
        let to_px = |v: i32, round: fn(f64) -> f64, max: u32| -> u32 {
            (round(f64::from(v) * scale).max(0.0) as u32).min(max)
        };
        let left = to_px(self.x, f64::floor, image_width);
        let top = to_px(self.y, f64::floor, image_height);
        let right = to_px(self.right(), f64::ceil, image_width);
        let bottom = to_px(self.bottom(), f64::ceil, image_height);
        PixelRect {
            x: left,
            y: top,
            width: right.saturating_sub(left),
            height: bottom.saturating_sub(top),
        }
    }
}

/// A rectangle in image pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl PixelRect {
    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_corners_accepts_either_order_and_rounds_outwards() {
        let a = Point::new(10.4, 20.6);
        let b = Point::new(5.5, 2.2);
        assert_eq!(Rect::from_corners(a, b), Rect::new(5, 2, 6, 19));
        assert_eq!(Rect::from_corners(b, a), Rect::new(5, 2, 6, 19));
    }

    #[test]
    fn new_clamps_negative_sizes() {
        assert_eq!(Rect::new(1, 2, -5, -1), Rect::new(1, 2, 0, 0));
        assert!(Rect::new(1, 2, -5, 3).is_empty());
    }

    #[test]
    fn bounding_covers_side_by_side_monitors() {
        let left = Rect::new(0, 0, 1920, 1080);
        let right = Rect::new(1920, -200, 2560, 1440);
        assert_eq!(
            Rect::bounding([&left, &right]),
            Some(Rect::new(0, -200, 4480, 1440))
        );
        assert_eq!(Rect::bounding(std::iter::empty()), None);
    }

    #[test]
    fn moved_within_stops_at_the_edges() {
        let bounds = Rect::new(0, 0, 100, 100);
        let rect = Rect::new(10, 10, 20, 20);
        assert_eq!(rect.moved_within(5, -3, &bounds), Rect::new(15, 7, 20, 20));
        assert_eq!(
            rect.moved_within(-50, 500, &bounds),
            Rect::new(0, 80, 20, 20)
        );

        let too_big = Rect::new(0, 0, 150, 10);
        assert_eq!(
            too_big.moved_within(10, 0, &bounds),
            Rect::new(0, 0, 150, 10)
        );
    }

    #[test]
    fn resized_within_keeps_a_minimum_size_and_stays_inside() {
        let bounds = Rect::new(0, 0, 100, 100);
        let rect = Rect::new(10, 10, 20, 20);
        assert_eq!(
            rect.resized_within(5, -5, &bounds),
            Rect::new(10, 10, 25, 15)
        );
        assert_eq!(
            rect.resized_within(-50, -50, &bounds),
            Rect::new(10, 10, 1, 1)
        );
        assert_eq!(
            rect.resized_within(500, 500, &bounds),
            Rect::new(10, 10, 90, 90)
        );
    }

    #[test]
    fn contains_includes_the_top_left_edge_only() {
        let rect = Rect::new(10, 10, 20, 20);
        assert!(rect.contains(Point::new(10.0, 10.0)));
        assert!(rect.contains(Point::new(29.9, 29.9)));
        assert!(!rect.contains(Point::new(30.0, 15.0)));
        assert!(!rect.contains(Point::new(15.0, 9.9)));
    }

    #[test]
    fn intersection_of_overlapping_and_disjoint_rects() {
        let a = Rect::new(0, 0, 10, 10);
        assert_eq!(
            a.intersection(&Rect::new(5, 5, 10, 10)),
            Some(Rect::new(5, 5, 5, 5))
        );
        assert_eq!(a.intersection(&Rect::new(10, 0, 5, 5)), None);
    }

    #[test]
    fn to_pixels_scales_and_rounds_outwards() {
        let rect = Rect::new(10, 20, 30, 40);
        assert_eq!(
            rect.to_pixels(2.0, 1000, 1000),
            PixelRect {
                x: 20,
                y: 40,
                width: 60,
                height: 80
            }
        );
        // 125%: 10 * 1.25 = 12.5 -> 12, (10 + 3) * 1.25 = 16.25 -> 17.
        assert_eq!(
            Rect::new(10, 10, 3, 3).to_pixels(1.25, 1000, 1000),
            PixelRect {
                x: 12,
                y: 12,
                width: 5,
                height: 5
            }
        );
    }

    #[test]
    fn to_pixels_clamps_to_the_image() {
        let rect = Rect::new(-10, 90, 50, 50);
        assert_eq!(
            rect.to_pixels(1.0, 100, 100),
            PixelRect {
                x: 0,
                y: 90,
                width: 40,
                height: 10
            }
        );
    }
}
