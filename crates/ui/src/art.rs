//! Hand-projected "pseudo-3D" set. GPUI hands us a 2D canvas, so every piece is
//! built from painted polygons, quads and ellipses laid out in a 100×100 unit
//! space and scaled to the widget's bounds. Perspective is faked the way a
//! illustrator would: a dark silhouette underneath, a lit face offset up-left,
//! a shaded face offset down-right, and a cast shadow on the sand.
//!
//! Everything here is vector: no image assets are shipped in the wasm bundle.

use camelup_core::{CamelColor, CamelId, CrazyColor};
use gpui::{
    point, px, quad, BorderStyle, Bounds, Corners, Edges, Hsla, PathBuilder, Pixels, Point, Window,
};

// ---------------------------------------------------------------------------
// palette
// ---------------------------------------------------------------------------

pub const TABLE: u32 = 0x171310;
pub const TABLE_WARM: u32 = 0x2A2018;
pub const SAND_LIGHT: u32 = 0xF3D9A2;
pub const SAND: u32 = 0xE6C489;
pub const SAND_DARK: u32 = 0xC79A56;
pub const SAND_EDGE: u32 = 0x8E5F2C;
pub const PATH_SAND: u32 = 0xDDB070;
pub const INK: u32 = 0x2A2118;
pub const INK_SOFT: u32 = 0x5B4A35;
pub const CREAM: u32 = 0xF7EED8;
pub const BRASS: u32 = 0xC4923F;
pub const BRASS_DARK: u32 = 0x7E5A1F;
pub const TERRACOTTA: u32 = 0xB96A32;
pub const TERRACOTTA_DARK: u32 = 0x8B471C;
pub const TERRACOTTA_LIGHT: u32 = 0xD98B45;
pub const JUNGLE: u32 = 0x21402C;
pub const JUNGLE_LIGHT: u32 = 0x356245;
pub const JUNGLE_DARK: u32 = 0x142A1C;
pub const WATER: u32 = 0x2E6B72;
/// Vertical offset, in camel units, between two camels in a stack. A real Camel
/// Up camel nests about a quarter of its height into the one below it.
pub const CAMEL_LIFT: f32 = 26.0;

/// Racing camel body colours, read off the 2nd-edition mouldings.
pub fn camel_color(color: CamelColor) -> u32 {
    match color {
        CamelColor::Blue => 0x2F6FD0,
        CamelColor::Green => 0x2E9E5B,
        CamelColor::Purple => 0x7B4CAE,
        CamelColor::Red => 0xC63A3A,
        CamelColor::Yellow => 0xE3A81C,
    }
}

pub fn camel_name(color: CamelColor) -> &'static str {
    match color {
        CamelColor::Blue => "Blue",
        CamelColor::Green => "Green",
        CamelColor::Purple => "Purple",
        CamelColor::Red => "Red",
        CamelColor::Yellow => "Yellow",
    }
}

/// The two crazy camels are moulded in the same shape, painted black and white.
pub fn crazy_color(color: CrazyColor) -> u32 {
    match color {
        CrazyColor::Black => 0x2B2B31,
        CrazyColor::White => 0xEFE9DC,
    }
}

pub fn crazy_name(color: CrazyColor) -> &'static str {
    match color {
        CrazyColor::Black => "Black",
        CrazyColor::White => "White",
    }
}

// ---------------------------------------------------------------------------
// colour helpers
// ---------------------------------------------------------------------------

pub fn hsla_of(hex: u32, alpha: f32) -> Hsla {
    let mut color: Hsla = gpui::rgb(hex).into();
    color.a = alpha;
    color
}

/// Lighten (`amount > 0`) or darken (`amount < 0`) a colour in HSL space.
pub fn shade(hex: u32, amount: f32) -> Hsla {
    let mut color: Hsla = gpui::rgb(hex).into();
    color.l = (color.l + amount).clamp(0.02, 0.98);
    if amount > 0.0 {
        color.s = (color.s - amount * 0.25).clamp(0.0, 1.0);
    }
    color
}

pub fn tone(hex: u32) -> Hsla {
    gpui::rgb(hex).into()
}

// ---------------------------------------------------------------------------
// pen: 100×100 unit space → pixels
// ---------------------------------------------------------------------------

/// A projection from the artwork's unit space onto the widget bounds.
///
/// `k` scales a layer about its ground line (used to make camels further up a
/// stack read as "further away") and `base_y` lifts the layer so a stack of
/// five is visibly a tower.
#[derive(Clone, Copy)]
pub struct Pen {
    origin: Point<Pixels>,
    /// Pixels per unit on each axis (non-uniform for stretched backgrounds).
    sx: f32,
    sy: f32,
    base_y: f32,
    k: f32,
    flip: bool,
}

impl Pen {
    /// Uniform fit, centred both ways.
    pub fn fit(bounds: Bounds<Pixels>) -> Self {
        let w = f32::from(bounds.size.width);
        let h = f32::from(bounds.size.height);
        let s = w.min(h) / 100.0;
        Pen {
            origin: point(
                bounds.origin.x + px((w - 100.0 * s) / 2.0),
                bounds.origin.y + px((h - 100.0 * s) / 2.0),
            ),
            sx: s,
            sy: s,
            base_y: 100.0,
            k: 1.0,
            flip: false,
        }
    }

    /// Uniform fit, anchored to the bottom edge (pieces stand on the sand).
    pub fn grounded(bounds: Bounds<Pixels>) -> Self {
        let w = f32::from(bounds.size.width);
        let h = f32::from(bounds.size.height);
        let s = w.min(h) / 100.0;
        Pen {
            origin: point(
                bounds.origin.x + px((w - 100.0 * s) / 2.0),
                bounds.origin.y + px((h - 100.0 * s).max(0.0)),
            ),
            sx: s,
            sy: s,
            base_y: 100.0,
            k: 1.0,
            flip: false,
        }
    }

    /// Stretch the unit square to the whole box (plates, tent cards, gates).
    pub fn stretched(bounds: Bounds<Pixels>) -> Self {
        Pen {
            origin: bounds.origin,
            sx: f32::from(bounds.size.width) / 100.0,
            sy: f32::from(bounds.size.height) / 100.0,
            base_y: 100.0,
            k: 1.0,
            flip: false,
        }
    }

    /// A layer further up a stack: everything shrinks slightly towards its own
    /// ground line and moves up. `dy` is measured in the parent layer's units.
    pub fn layer(mut self, dy: f32, k: f32) -> Self {
        self.base_y -= dy;
        self.k *= k;
        self
    }

    /// Grounded pen that has room for a stack of `len` camels: the unit space
    /// grows from 100 to `100 + (len - 1) * LIFT` so the tower still fits.
    pub fn stacked(bounds: Bounds<Pixels>, len: usize) -> Self {
        let lift = len.saturating_sub(1) as f32 * CAMEL_LIFT;
        let needed = 100.0 + lift;
        let w = f32::from(bounds.size.width);
        let h = f32::from(bounds.size.height);
        let s = (w / 100.0).min(h / needed);
        Pen {
            origin: point(
                bounds.origin.x + px((w - 100.0 * s) / 2.0),
                bounds.origin.y + px(h - 100.0 * s),
            ),
            sx: s,
            sy: s,
            base_y: 100.0,
            k: 1.0,
            flip: false,
        }
    }

    pub fn mirrored(mut self) -> Self {
        self.flip = !self.flip;
        self
    }

    /// Grow the artwork slightly about the pen origin (outline passes).
    pub fn zoom(mut self, factor: f32) -> Self {
        self.sx *= factor;
        self.sy *= factor;
        self
    }

    fn project(&self, x: f32, y: f32) -> (f32, f32) {
        let x = if self.flip { 100.0 - x } else { x };
        (
            50.0 + (x - 50.0) * self.k,
            self.base_y - (100.0 - y) * self.k,
        )
    }

    pub fn p(&self, x: f32, y: f32) -> Point<Pixels> {
        let (x, y) = self.project(x, y);
        point(
            self.origin.x + px(x * self.sx),
            self.origin.y + px(y * self.sy),
        )
    }

    pub fn len(&self, units: f32) -> Pixels {
        px(units * (self.sx + self.sy) * 0.5 * self.k)
    }

    // -- primitives ---------------------------------------------------------

    pub fn poly(&self, window: &mut Window, points: &[(f32, f32)], color: impl Into<Hsla>) {
        if points.len() < 3 {
            return;
        }
        let mut builder = PathBuilder::fill();
        for (index, (x, y)) in points.iter().enumerate() {
            let p = self.p(*x, *y);
            if index == 0 {
                builder.move_to(p);
            } else {
                builder.line_to(p);
            }
        }
        builder.close();
        if let Ok(path) = builder.build() {
            window.paint_path(path, color.into());
        }
    }

    /// Build a path with curves. The closure receives the builder and the pen
    /// so callers can mix line/quadratic/cubic segments in unit space.
    pub fn shape(
        &self,
        window: &mut Window,
        style: PathBuilder,
        build: impl FnOnce(&mut PathBuilder, &Pen),
        color: impl Into<Hsla>,
    ) {
        let mut builder = style;
        build(&mut builder, self);
        if let Ok(path) = builder.build() {
            window.paint_path(path, color.into());
        }
    }

    /// Quadratic curve through unit-space points: start → (ctrl, to) pairs.
    #[allow(clippy::type_complexity)]
    pub fn curved(
        &self,
        window: &mut Window,
        start: (f32, f32),
        segs: &[((f32, f32), (f32, f32))],
        color: impl Into<Hsla>,
    ) {
        let mut builder = PathBuilder::fill();
        builder.move_to(self.p(start.0, start.1));
        for (ctrl, to) in segs {
            builder.curve_to(self.p(to.0, to.1), self.p(ctrl.0, ctrl.1));
        }
        builder.close();
        if let Ok(path) = builder.build() {
            window.paint_path(path, color.into());
        }
    }

    pub fn ellipse(
        &self,
        window: &mut Window,
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        color: impl Into<Hsla>,
    ) {
        self.ellipse_ring(window, cx, cy, rx, ry, 0.0, color);
    }

    /// Ellipse outline of the given stroke width.
    #[allow(clippy::too_many_arguments)]
    pub fn ellipse_ring(
        &self,
        window: &mut Window,
        cx: f32,
        cy: f32,
        rx: f32,
        ry: f32,
        width: f32,
        color: impl Into<Hsla>,
    ) {
        const KAPPA: f32 = 0.552_284_8;
        let center = self.p(cx, cy);
        let rxp = rx * self.sx * self.k;
        let ryp = ry * self.sy * self.k;
        let kx = px(rxp * KAPPA);
        let ky = px(ryp * KAPPA);
        let top = point(center.x, center.y - px(ryp));
        let bottom = point(center.x, center.y + px(ryp));
        let left = point(center.x - px(rxp), center.y);
        let right = point(center.x + px(rxp), center.y);
        let mut builder = if width > 0.0 {
            PathBuilder::stroke(self.len(width))
        } else {
            PathBuilder::fill()
        };
        builder.move_to(top);
        builder.cubic_bezier_to(
            right,
            point(top.x + kx, top.y),
            point(right.x, right.y - ky),
        );
        builder.cubic_bezier_to(
            bottom,
            point(right.x, right.y + ky),
            point(bottom.x + kx, bottom.y),
        );
        builder.cubic_bezier_to(
            left,
            point(bottom.x - kx, bottom.y),
            point(left.x, left.y + ky),
        );
        builder.cubic_bezier_to(
            top,
            point(left.x, left.y - ky),
            point(top.x - kx, top.y),
        );
        builder.close();
        if let Ok(path) = builder.build() {
            window.paint_path(path, color.into());
        }
    }

    /// A straight segment in unit space (stroke only).
    pub fn line(
        &self,
        window: &mut Window,
        from: (f32, f32),
        to: (f32, f32),
        width: f32,
        color: impl Into<Hsla>,
    ) {
        let mut builder = PathBuilder::stroke(self.len(width));
        builder.move_to(self.p(from.0, from.1));
        builder.line_to(self.p(to.0, to.1));
        if let Ok(path) = builder.build() {
            window.paint_path(path, color.into());
        }
    }

    /// Rounded rectangle in unit space.
    #[allow(clippy::too_many_arguments)]
    pub fn rrect(
        &self,
        window: &mut Window,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        color: impl Into<Hsla>,
    ) {
        self.rrect_border(window, x, y, w, h, radius, color, 0.0, 0x000000);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn rrect_border(
        &self,
        window: &mut Window,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        color: impl Into<Hsla>,
        border: f32,
        border_color: u32,
    ) {
        let (x0, y0) = self.project(x, y);
        let (x1, y1) = self.project(x + w, y + h);
        let left = self.origin.x + px(x0.min(x1) * self.sx);
        let top = self.origin.y + px(y0.min(y1) * self.sy);
        let width = px((x1 - x0).abs() * self.sx);
        let height = px((y1 - y0).abs() * self.sy);
        let bounds = Bounds {
            origin: point(left, top),
            size: gpui::size(width, height),
        };
        window.paint_quad(quad(
            bounds,
            Corners::all(self.len(radius)),
            color.into(),
            Edges::all(self.len(border)),
            tone(border_color),
            BorderStyle::default(),
        ));
    }

    // -- picture elements ---------------------------------------------------

    /// Soft cast shadow on the sand.
    pub fn cast_shadow(&self, window: &mut Window, cx: f32, cy: f32, rx: f32) {
        self.ellipse(window, cx, cy, rx, rx * 0.16, hsla_of(0x1B120A, 0.26));
        self.ellipse(window, cx, cy - 0.6, rx * 0.72, rx * 0.12, hsla_of(0x1B120A, 0.18));
    }
}

// ---------------------------------------------------------------------------
// camels
// ---------------------------------------------------------------------------

/// Which physical camel this is, and therefore how it is painted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CamelLook {
    Racing(CamelColor),
    Crazy(CrazyColor),
}

impl CamelLook {
    pub fn of(camel: CamelId) -> Self {
        match camel {
            CamelId::Blue => CamelLook::Racing(CamelColor::Blue),
            CamelId::Green => CamelLook::Racing(CamelColor::Green),
            CamelId::Yellow => CamelLook::Racing(CamelColor::Yellow),
            CamelId::Purple => CamelLook::Racing(CamelColor::Purple),
            CamelId::Red => CamelLook::Racing(CamelColor::Red),
            CamelId::Black => CamelLook::Crazy(CrazyColor::Black),
            CamelId::White => CamelLook::Crazy(CrazyColor::White),
        }
    }

    pub fn base_hex(self) -> u32 {
        match self {
            CamelLook::Racing(color) => camel_color(color),
            CamelLook::Crazy(color) => crazy_color(color),
        }
    }

    pub fn is_crazy(self) -> bool {
        matches!(self, CamelLook::Crazy(_))
    }
}

/// Paint one moulded camel: cast shadow, dark silhouette, lit humps, two-tone
/// body, wavy saddle blanket with a stitched trim, long neck and head.
///
/// `layer` is the camel's index in the stack (0 = on the sand). Higher layers
/// are lifted and shrunk slightly so a stack reads as a tower.
pub fn paint_camel(pen: Pen, window: &mut Window, look: CamelLook, layer: usize) {
    // Crazy camels run counter-clockwise, so they face the other way.
    let pen = if look.is_crazy() { pen.mirrored() } else { pen };
    let lift = layer as f32 * CAMEL_LIFT;
    let pen = pen.layer(lift, 1.0 - layer as f32 * 0.035);

    let base_hex = look.base_hex();
    let base = tone(base_hex);
    let lit = shade(base_hex, 0.16);
    let lightest = shade(base_hex, 0.26);
    let dark = shade(base_hex, -0.22);
    let darkest = shade(base_hex, -0.38);

    // every layer keeps its own ground shadow, which is what separates one camel
    // from the next in a tall stack
    pen.cast_shadow(window, 47.0, 99.0, 33.0);

    // 1. dark silhouette underneath everything (reads as a soft outline).
    let silhouette = |pen: &Pen, window: &mut Window, color: Hsla| {
        pen.shape(
            window,
            PathBuilder::fill(),
            |b, pen| {
                b.move_to(pen.p(20.0, 52.0));
                // humps
                b.curve_to(pen.p(31.0, 29.0), pen.p(22.0, 32.0));
                b.curve_to(pen.p(43.0, 45.0), pen.p(36.0, 29.0));
                b.curve_to(pen.p(55.0, 30.0), pen.p(48.0, 30.0));
                b.curve_to(pen.p(68.0, 51.0), pen.p(64.0, 31.0));
                // shoulder → neck → head → muzzle
                b.curve_to(pen.p(78.0, 20.0), pen.p(74.0, 36.0));
                b.curve_to(pen.p(84.0, 12.0), pen.p(81.0, 14.0));
                b.curve_to(pen.p(93.0, 17.0), pen.p(91.0, 12.0));
                b.curve_to(pen.p(92.0, 24.0), pen.p(95.0, 22.0));
                b.curve_to(pen.p(80.0, 30.0), pen.p(88.0, 28.0));
                b.curve_to(pen.p(72.0, 52.0), pen.p(76.0, 44.0));
                // belly
                b.curve_to(pen.p(20.0, 52.0), pen.p(46.0, 72.0));
                b.close();
            },
            color,
        );
    };

    silhouette(&pen.zoom(1.035), window, hsla_of(0x1B120A, 0.55));
    silhouette(&pen, window, base);

    // 2. legs + tail, in the shaded tone, standing on the sand.
    for x in [30.0_f32, 36.5, 62.0, 68.5] {
        pen.poly(
            window,
            &[
                (x - 3.6, 58.0),
                (x + 3.6, 58.0),
                (x + 3.2, 74.0),
                (x + 2.6, 99.0),
                (x - 2.4, 99.0),
                (x - 2.8, 74.0),
            ],
            dark,
        );
        // hoof
        pen.rrect(window, x - 2.8, 95.5, 5.6, 3.4, 1.2, darkest);
    }
    pen.poly(
        window,
        &[(21.0, 46.0), (24.5, 47.0), (21.0, 66.0), (17.5, 68.0), (19.5, 58.0)],
        dark,
    );

    // 3. body barrel with a shaded belly and a lit back.
    pen.ellipse(window, 46.0, 56.0, 26.5, 14.5, base);
    pen.ellipse(window, 46.0, 63.5, 22.5, 8.0, dark);
    pen.ellipse(window, 43.0, 50.0, 20.0, 7.5, lit);

    // 4. humps: lit tops.
    pen.shape(
        window,
        PathBuilder::fill(),
        |b, pen| {
            b.move_to(pen.p(20.0, 53.0));
            b.curve_to(pen.p(31.0, 29.5), pen.p(22.0, 33.0));
            b.curve_to(pen.p(43.0, 45.0), pen.p(36.0, 30.0));
            b.curve_to(pen.p(55.0, 30.5), pen.p(48.0, 30.5));
            b.curve_to(pen.p(68.0, 52.0), pen.p(64.0, 31.0));
            b.curve_to(pen.p(20.0, 53.0), pen.p(44.0, 44.0));
            b.close();
        },
        lightest,
    );
    // hump crease
    pen.line(window, (43.0, 32.0), (43.0, 44.0), 1.0, dark);

    // 5. saddle blanket: the wavy trimmed cloth that identifies the camel.
    let blanket = shade(base_hex, -0.10);
    pen.shape(
        window,
        PathBuilder::fill(),
        |b, pen| {
            b.move_to(pen.p(33.0, 39.0));
            b.line_to(pen.p(63.0, 40.0));
            b.line_to(pen.p(63.0, 49.0));
            // eight scallops along the fringe
            for i in 0..8 {
                let x0 = 63.0 - (i as f32 + 1.0) * 3.75;
                let xm = x0 + 1.875;
                b.curve_to(pen.p(x0, 51.5), pen.p(xm, 55.0));
            }
            b.line_to(pen.p(33.0, 49.0));
            b.close();
        },
        blanket,
    );
    // stitched trim
    pen.line(window, (33.0, 39.6), (63.0, 40.6), 1.1, hsla_of(CREAM, 0.85));
    pen.line(window, (33.4, 44.0), (33.4, 49.0), 0.9, hsla_of(CREAM, 0.55));
    // saddle straps
    pen.line(window, (38.0, 45.0), (38.0, 56.0), 1.4, darkest);
    pen.line(window, (58.0, 46.0), (58.0, 56.0), 1.4, darkest);

    // 6. neck, in two tones, then head.
    pen.shape(
        window,
        PathBuilder::fill(),
        |b, pen| {
            b.move_to(pen.p(62.0, 49.0));
            b.curve_to(pen.p(79.0, 19.0), pen.p(71.0, 38.0));
            b.line_to(pen.p(85.5, 21.0));
            b.curve_to(pen.p(69.0, 55.0), pen.p(81.0, 44.0));
            b.close();
        },
        base,
    );
    pen.line(window, (66.0, 48.0), (80.5, 21.0), 1.2, hsla_of(CREAM, 0.30));
    // head
    pen.ellipse(window, 83.0, 17.0, 7.4, 6.2, base);
    pen.ellipse(window, 90.5, 20.0, 4.6, 4.0, dark);
    // ear
    pen.poly(window, &[(80.5, 12.0), (83.0, 6.5), (85.0, 12.0)], base);
    pen.ellipse(window, 80.5, 11.5, 2.6, 2.2, lit);
    // eye + brow
    pen.ellipse(window, 85.0, 15.4, 1.35, 1.35, tone(0x14100C));
    pen.ellipse(window, 85.4, 14.8, 0.5, 0.5, hsla_of(CREAM, 0.95));
    pen.line(window, (82.0, 13.2), (88.0, 13.0), 0.7, darkest);
    // nostril
    pen.ellipse(window, 92.0, 20.6, 0.8, 0.6, hsla_of(0x14100C, 0.8));

    // 7. outline of the head/hump rim to keep the shape crisp at small sizes.
    pen.shape(
        window,
        PathBuilder::stroke(pen.len(0.7)),
        |b, pen| {
            b.move_to(pen.p(20.0, 53.0));
            b.curve_to(pen.p(31.0, 29.5), pen.p(22.0, 33.0));
            b.curve_to(pen.p(43.0, 45.0), pen.p(36.0, 30.0));
            b.curve_to(pen.p(55.0, 30.5), pen.p(48.0, 30.5));
            b.curve_to(pen.p(68.0, 52.0), pen.p(64.0, 31.0));
        },
        hsla_of(0x1B120A, 0.35),
    );
}

/// Paint a whole stack (bottom→top = slice order). Each camel draws its own
/// cast shadow, so the tower reads as stacked pieces rather than one blob.
pub fn paint_stack(pen: Pen, window: &mut Window, stack: &[CamelId]) {
    for (index, camel) in stack.iter().enumerate() {
        paint_camel(pen, window, CamelLook::of(*camel), index);
    }
}

// ---------------------------------------------------------------------------
// dice
// ---------------------------------------------------------------------------

/// Bilinear point inside a quad: `u`,`v` in 0..1, `(0,0)` = first corner.
fn quad_point(quad: &[(f32, f32); 4], u: f32, v: f32) -> (f32, f32) {
    let top = (
        quad[0].0 + (quad[1].0 - quad[0].0) * u,
        quad[0].1 + (quad[1].1 - quad[0].1) * u,
    );
    let bottom = (
        quad[3].0 + (quad[2].0 - quad[3].0) * u,
        quad[3].1 + (quad[2].1 - quad[3].1) * u,
    );
    (
        top.0 + (bottom.0 - top.0) * v,
        top.1 + (bottom.1 - top.1) * v,
    )
}

/// Pip layout per face value, in face-local `u,v` coordinates.
fn pips_for(value: u8) -> &'static [(f32, f32)] {
    match value {
        1 => &[(0.5, 0.5)],
        2 => &[(0.28, 0.28), (0.72, 0.72)],
        3 => &[(0.26, 0.26), (0.5, 0.5), (0.74, 0.74)],
        4 => &[(0.28, 0.28), (0.72, 0.28), (0.28, 0.72), (0.72, 0.72)],
        5 => &[
            (0.27, 0.27),
            (0.73, 0.27),
            (0.5, 0.5),
            (0.27, 0.73),
            (0.73, 0.73),
        ],
        _ => &[
            (0.28, 0.24),
            (0.72, 0.24),
            (0.28, 0.5),
            (0.72, 0.5),
            (0.28, 0.76),
            (0.72, 0.76),
        ],
    }
}

fn paint_pips(
    pen: &Pen,
    window: &mut Window,
    face: &[(f32, f32); 4],
    value: u8,
    pip_color: Hsla,
    squash: f32,
    radius: f32,
) {
    for (u, v) in pips_for(value) {
        // inset the pip grid so pips never touch the face edge
        let u = 0.16 + u * 0.68;
        let v = 0.16 + v * 0.68;
        let (x, y) = quad_point(face, u, v);
        pen.ellipse(window, x, y, radius, radius * squash, pip_color);
    }
}

/// A die seen in three-quarter view: lit top face, shaded front face, dark side.
pub fn paint_die(pen: Pen, window: &mut Window, hex: u32, value: u8, grey: bool) {
    let top: [(f32, f32); 4] = [(50.0, 16.0), (82.0, 33.0), (50.0, 50.0), (18.0, 33.0)];
    let left: [(f32, f32); 4] = [(18.0, 33.0), (50.0, 50.0), (50.0, 84.0), (18.0, 67.0)];
    let right: [(f32, f32); 4] = [(82.0, 33.0), (82.0, 67.0), (50.0, 84.0), (50.0, 50.0)];

    pen.cast_shadow(window, 50.0, 88.0, 32.0);

    let lit = shade(hex, 0.16);
    let front = shade(hex, -0.02);
    let side = shade(hex, -0.20);
    pen.poly(window, &left, front);
    pen.poly(window, &right, side);
    pen.poly(window, &top, lit);
    // bevels
    pen.line(window, top[0], top[1], 0.8, hsla_of(CREAM, 0.35));
    pen.line(window, top[1], top[2], 0.8, hsla_of(0x000000, 0.25));
    pen.line(window, left[0], left[3], 0.8, hsla_of(0x000000, 0.28));

    let pip_color = if grey {
        hsla_of(0x14100C, 0.85)
    } else {
        hsla_of(CREAM, 0.95)
    };
    // front face shows the value; top shows the complement (as if rolled)
    paint_pips(&pen, window, &left, value, pip_color, 0.62, 4.6);
    paint_pips(&pen, window, &top, (value % 3) + 1, hsla_of(0xFFFFFF, 0.30), 0.5, 3.4);
}

/// The grey die: a neutral cube with black/white pips.
pub fn paint_grey_die(pen: Pen, window: &mut Window, value: u8) {
    paint_die(pen, window, 0x8D8A84, value, true);
}

// ---------------------------------------------------------------------------
// dice pyramid
// ---------------------------------------------------------------------------

/// Faceted 4-sided dice pyramid with a warm inner glow.
pub fn paint_pyramid(pen: Pen, window: &mut Window, glow: f32) {
    let apex = (50.0, 8.0);
    let front = (50.0, 92.0);
    let left = (8.0, 84.0);
    let right = (92.0, 84.0);

    // glow halo (three translucent shells)
    for (i, radius) in [46.0_f32, 38.0, 30.0].iter().enumerate() {
        pen.ellipse(
            window,
            50.0,
            62.0,
            radius * glow,
            radius * 0.55 * glow,
            hsla_of(TERRACOTTA_LIGHT, 0.05 + i as f32 * 0.035),
        );
    }
    pen.cast_shadow(window, 50.0, 92.0, 44.0);

    // left facet: lit, gradient from rim light to body
    pen.shape(
        window,
        PathBuilder::fill(),
        |b, pen| {
            b.move_to(pen.p(apex.0, apex.1));
            b.line_to(pen.p(left.0, left.1));
            b.line_to(pen.p(front.0, front.1));
            b.close();
        },
        shade(TERRACOTTA_LIGHT, 0.04),
    );
    // right facet: in shadow, gradient down to deep terracotta
    pen.shape(
        window,
        PathBuilder::fill(),
        |b, pen| {
            b.move_to(pen.p(apex.0, apex.1));
            b.line_to(pen.p(front.0, front.1));
            b.line_to(pen.p(right.0, right.1));
            b.close();
        },
        shade(TERRACOTTA_DARK, -0.02),
    );
    // base lip
    pen.poly(
        window,
        &[(10.0, 84.0), (50.0, 92.0), (90.0, 84.0), (90.0, 89.0), (50.0, 97.0), (10.0, 89.0)],
        shade(TERRACOTTA_DARK, -0.12),
    );
    // moulded ridge texture
    for row in 0..5 {
        let t = 0.15 + row as f32 * 0.16;
        let y_left = 84.0 - t * (84.0 - 8.0);
        let y_right = 84.0 - t * (84.0 - 8.0);
        let x_left = 8.0 + t * (50.0 - 8.0);
        let x_right = 92.0 - t * (92.0 - 50.0);
        pen.line(
            window,
            (x_left, y_left),
            (x_right, y_right),
            0.8,
            hsla_of(TERRACOTTA_LIGHT, 0.16),
        );
    }
    // seam ridges
    pen.line(window, apex, front, 1.4, hsla_of(TERRACOTTA_LIGHT, 0.55));
    pen.line(window, apex, front, 3.2, hsla_of(TERRACOTTA_LIGHT, 0.12));
    pen.line(window, apex, left, 1.0, hsla_of(TERRACOTTA_LIGHT, 0.35));
    pen.line(window, apex, right, 1.0, hsla_of(0x000000, 0.22));
    // opening flap at the base-left
    pen.poly(
        window,
        &[(30.0, 76.0), (44.0, 71.0), (46.0, 79.0), (32.0, 84.0)],
        shade(TERRACOTTA_DARK, 0.06),
    );
    pen.poly(
        window,
        &[(31.5, 77.5), (43.0, 73.0), (44.0, 77.0), (32.5, 81.5)],
        hsla_of(0x2B1508, 0.75),
    );
}

/// A pyramid ticket: cream card with a stamped camel and a "1 EP" band.
pub fn paint_ticket(pen: Pen, window: &mut Window, accent: u32) {
    pen.rrect(window, 18.0, 10.0, 64.0, 80.0, 6.0, hsla_of(CREAM, 1.0));
    pen.rrect(window, 24.0, 16.0, 52.0, 26.0, 4.0, tone(accent));
    // camel emblem
    pen.ellipse(window, 50.0, 29.0, 10.0, 5.0, hsla_of(CREAM, 0.85));
    pen.shape(
        window,
        PathBuilder::fill(),
        |b, pen| {
            b.move_to(pen.p(58.0, 30.0));
            b.curve_to(pen.p(63.0, 20.0), pen.p(58.0, 26.0));
            b.line_to(pen.p(66.0, 21.0));
            b.curve_to(pen.p(60.0, 33.0), pen.p(64.0, 30.0));
            b.close();
        },
        hsla_of(CREAM, 0.85),
    );
    pen.rrect(window, 26.0, 50.0, 48.0, 4.0, 2.0, hsla_of(INK, 0.55));
    pen.rrect(window, 26.0, 58.0, 40.0, 4.0, 2.0, hsla_of(INK, 0.40));
    pen.rrect(window, 26.0, 66.0, 44.0, 4.0, 2.0, hsla_of(INK, 0.30));
    pen.rrect_border(window, 18.0, 10.0, 64.0, 80.0, 6.0, hsla_of(0x000000, 0.0), 0.9, accent);
}

// ---------------------------------------------------------------------------
// ticket tent
// ---------------------------------------------------------------------------

/// A die-cut ticket tent in jungle print, with the saddle-stitched ticket stack
/// on the ridge. `remaining` is the number of tickets still in the stack.
pub fn paint_tent(pen: Pen, window: &mut Window, accent: u32, remaining: usize) {
    let accent_light = shade(accent, 0.18);
    let accent_dark = shade(accent, -0.20);

    pen.cast_shadow(window, 50.0, 96.0, 44.0);

    // printed card, pentagon front face
    pen.shape(
        window,
        PathBuilder::fill(),
        |b, pen| {
            b.move_to(pen.p(15.0, 50.0));
            b.line_to(pen.p(50.0, 17.0));
            b.line_to(pen.p(85.0, 50.0));
            b.line_to(pen.p(85.0, 94.0));
            b.line_to(pen.p(15.0, 94.0));
            b.close();
        },
        tone(JUNGLE),
    );
    // jungle print: fronds and flowers
    pen.ellipse(window, 32.0, 74.0, 10.0, 3.4, hsla_of(JUNGLE_LIGHT, 0.95));
    pen.ellipse(window, 36.0, 82.0, 8.0, 2.8, hsla_of(JUNGLE_LIGHT, 0.75));
    pen.ellipse(window, 28.0, 64.0, 6.0, 2.4, hsla_of(JUNGLE_LIGHT, 0.6));
    pen.ellipse(window, 64.0, 76.0, 9.0, 3.2, hsla_of(JUNGLE_LIGHT, 0.7));
    pen.ellipse(window, 70.0, 62.0, 4.6, 4.6, hsla_of(0xB4453A, 0.85));
    pen.ellipse(window, 38.0, 58.0, 3.6, 3.6, hsla_of(0xC9A227, 0.75));
    pen.ellipse(window, 60.0, 88.0, 4.0, 1.8, hsla_of(0x8E5F2C, 0.6));

    // roof: two slopes meeting at the ridge, lit from the left
    pen.poly(
        window,
        &[(6.0, 54.0), (50.0, 12.0), (50.0, 24.0), (17.0, 52.0)],
        accent_light,
    );
    pen.poly(
        window,
        &[(50.0, 12.0), (94.0, 54.0), (83.0, 52.0), (50.0, 24.0)],
        accent_dark,
    );
    // cream die-cut trim
    pen.line(window, (6.0, 54.0), (50.0, 12.0), 1.6, hsla_of(CREAM, 0.9));
    pen.line(window, (50.0, 12.0), (94.0, 54.0), 1.1, hsla_of(CREAM, 0.55));
    pen.line(window, (17.0, 52.0), (50.0, 24.0), 0.8, hsla_of(CREAM, 0.4));

    // the ticket stack riding the ridge
    let cards = remaining.min(4);
    for i in 0..cards {
        let y = 6.0 - i as f32 * 5.0;
        let x = 34.0 + i as f32 * 1.5;
        pen.poly(
            window,
            &[
                (x, y + 8.0),
                (x + 30.0, y + 4.0),
                (x + 26.0, y - 4.0),
                (x - 4.0, y),
            ],
            if i == cards - 1 {
                tone(CREAM)
            } else {
                shade(CREAM, -0.07)
            },
        );
        pen.line(
            window,
            (x + 4.0, y + 1.0),
            (x + 22.0, y - 1.0),
            1.0,
            hsla_of(accent, 0.75),
        );
    }
    if remaining == 0 {
        pen.rrect(window, 34.0, 6.0, 32.0, 9.0, 3.0, hsla_of(0x000000, 0.4));
    }
}

// ---------------------------------------------------------------------------
// coins
// ---------------------------------------------------------------------------

/// A single EP coin seen face-on with its value stamped in the middle: bronze
/// rim, inset face, inner ring and a blocky "1" or "5".
pub fn paint_ep_coin(pen: Pen, window: &mut Window, value: u8) {
    let center_x = 50.0;
    let center_y = 50.0;
    pen.cast_shadow(window, center_x, 94.0, 34.0);
    // rim
    pen.ellipse(window, center_x, center_y + 4.0, 40.0, 10.0, tone(BRASS_DARK));
    pen.ellipse(window, center_x, center_y + 2.0, 40.0, 40.0, tone(BRASS_DARK));
    pen.ellipse(window, center_x, center_y, 39.0, 39.0, tone(BRASS));
    pen.ellipse(window, center_x, center_y, 34.0, 34.0, shade(BRASS, 0.10));
    pen.ellipse_ring(window, center_x, center_y, 30.0, 30.0, 1.2, hsla_of(BRASS_DARK, 0.85));
    pen.ellipse(window, center_x - 12.0, center_y - 14.0, 16.0, 10.0, hsla_of(0xFFFFFF, 0.18));

    let ink = hsla_of(0x4A3410, 0.95);
    if value >= 5 {
        // blocky "5"
        pen.rrect(window, 36.0, 33.0, 28.0, 6.0, 2.0, ink);
        pen.rrect(window, 36.0, 33.0, 6.0, 18.0, 2.0, ink);
        pen.rrect(window, 36.0, 45.0, 24.0, 6.0, 2.0, ink);
        pen.ellipse_ring(window, 58.0, 58.0, 12.0, 12.0, 5.0, ink);
        pen.rrect(window, 52.0, 58.0, 6.0, 14.0, 2.0, ink);
    } else {
        // "1" with a flag and a base
        pen.rrect(window, 47.0, 32.0, 7.0, 36.0, 2.0, ink);
        pen.poly(window, &[(47.0, 34.0), (38.0, 42.0), (40.0, 48.0), (47.0, 44.0)], ink);
        pen.rrect(window, 38.0, 62.0, 26.0, 6.0, 2.0, ink);
    }
}

/// Stack of EP coins: overlapping shaded discs with a rim and a stamped face.
pub fn paint_coins(pen: Pen, window: &mut Window, ones: i64, fives: i64) {
    let fives = fives.clamp(0, 3);
    let ones = ones.clamp(0, 6);
    let total = fives + ones;
    if total == 0 {
        return;
    }
    let discs = total.min(6);
    let base_x = 50.0 - (discs as f32 - 1.0) * 3.0;
    for i in 0..discs {
        let x = base_x + i as f32 * 6.0;
        let y = 74.0 - i as f32 * 4.0;
        // thickness (side of the coin)
        pen.ellipse(window, x, y + 3.2, 17.0, 6.4, tone(BRASS_DARK));
        pen.ellipse(window, x, y, 17.0, 6.4, tone(BRASS));
        pen.ellipse(window, x, y - 0.6, 14.0, 4.8, shade(BRASS, 0.10));
        pen.ellipse_ring(window, x, y - 0.6, 11.0, 3.6, 0.7, hsla_of(BRASS_DARK, 0.75));
    }
}

// ---------------------------------------------------------------------------
// spectator tile
// ---------------------------------------------------------------------------

/// Chunky two-tone spectator tile: cheer side (cream, arrow up) or boo side
/// (charcoal, arrow down). Drawn as a slightly skewed quad so it sits flat on
/// the track.
pub fn paint_spectator(pen: Pen, window: &mut Window, boo: bool, owner: u32) {
    let face = if boo { 0x2B2A2E } else { 0xF2E9D6 };
    let ink = if boo { 0xF2E9D6 } else { 0x2B2A2E };
    // slab side
    pen.poly(
        window,
        &[(20.0, 56.0), (62.0, 42.0), (84.0, 54.0), (42.0, 68.0)],
        shade(face, -0.28),
    );
    // top face
    pen.poly(
        window,
        &[(20.0, 44.0), (62.0, 30.0), (84.0, 42.0), (42.0, 56.0)],
        tone(face),
    );
    // owner ring colour
    pen.shape(
        window,
        PathBuilder::stroke(pen.len(1.4)),
        |b, pen| {
            b.move_to(pen.p(25.0, 44.5));
            b.line_to(pen.p(62.0, 32.5));
            b.line_to(pen.p(79.0, 42.5));
            b.line_to(pen.p(42.0, 54.5));
            b.close();
        },
        tone(owner),
    );
    // arrow: up = cheer, down = boo
    let (tip, tail) = if boo {
        ((46.0, 51.0), (46.0, 38.0))
    } else {
        ((46.0, 36.0), (46.0, 50.0))
    };
    pen.poly(
        window,
        &[
            tip,
            (tail.0 - 8.0, tail.1),
            (tail.0 - 3.5, tail.1),
            (tail.0 + 3.5, tail.1),
            (tail.0 + 8.0, tail.1),
        ],
        hsla_of(ink, 0.9),
    );
    pen.poly(
        window,
        &[(tip.0, tip.1), (tip.0 - 8.0, tail.1), (tip.0 + 8.0, tail.1)],
        hsla_of(ink, 0.9),
    );
    pen.rrect(window, tail.0 - 3.0, tail.1.min(tip.1), 6.0, 10.0, 1.5, hsla_of(ink, 0.9));
}

// ---------------------------------------------------------------------------
// track furniture
// ---------------------------------------------------------------------------

/// A track space: sandy tile with a stitched border, a drift of lighter sand
/// along the top and a shaded foot where the camels stand. The space number is
/// drawn by the widget as text on a brass plaque.
pub fn paint_space(pen: Pen, window: &mut Window, number: u8) {
    let base = if number % 2 == 0 { SAND } else { SAND_DARK };
    pen.rrect(window, 1.5, 1.5, 97.0, 97.0, 9.0, shade(base, -0.06));
    pen.rrect(window, 3.0, 3.0, 94.0, 94.0, 8.0, tone(base));
    // sand drift along the top of the tile
    pen.ellipse(window, 40.0, 26.0, 38.0, 14.0, hsla_of(SAND_LIGHT, 0.30));
    pen.ellipse(window, 70.0, 18.0, 26.0, 9.0, hsla_of(SAND_LIGHT, 0.20));
    // shaded foot so the camels have something to stand on
    pen.ellipse(window, 50.0, 92.0, 44.0, 10.0, hsla_of(SAND_EDGE, 0.22));
    // stitched border
    pen.rrect_border(window, 3.0, 3.0, 94.0, 94.0, 8.0, hsla_of(0, 0.0), 0.9, SAND_EDGE);
}

/// Start / finish gate: two posts and a banner, drawn over the track.
pub fn paint_gate(pen: Pen, window: &mut Window, finish: bool) {
    let cloth = if finish { 0xC63A3A } else { 0x2E6B72 };
    let cloth_dark = shade(cloth, -0.18);
    pen.cast_shadow(window, 50.0, 97.0, 40.0);
    // posts
    for x in [10.0_f32, 82.0] {
        pen.rrect(window, x, 16.0, 8.0, 82.0, 3.0, tone(0x6B4A24));
        pen.rrect(window, x + 1.2, 16.0, 3.0, 82.0, 2.0, shade(0x6B4A24, 0.14));
        pen.ellipse(window, x + 4.0, 16.0, 4.0, 2.6, tone(BRASS));
    }
    // banner
    pen.poly(
        window,
        &[(18.0, 10.0), (82.0, 10.0), (82.0, 30.0), (18.0, 34.0)],
        tone(cloth),
    );
    pen.poly(
        window,
        &[(18.0, 22.0), (82.0, 18.0), (82.0, 30.0), (18.0, 34.0)],
        cloth_dark,
    );
    // checkered trim
    for i in 0..6 {
        let x = 20.0 + i as f32 * 10.4;
        let color = if i % 2 == 0 { CREAM } else { 0x1B120A };
        pen.poly(
            window,
            &[(x, 33.0), (x + 10.4, 32.0), (x + 10.4, 36.0), (x, 37.0)],
            hsla_of(color, 0.9),
        );
    }
    // brass rods
    pen.line(window, (16.0, 9.0), (84.0, 9.0), 1.4, tone(BRASS));
    pen.line(window, (16.0, 34.0), (84.0, 33.0), 1.4, tone(BRASS));
}

/// A face-down finish card (overall winner/loser piles).
pub fn paint_finish_card(pen: Pen, window: &mut Window, accent: u32) {
    pen.cast_shadow(window, 50.0, 84.0, 30.0);
    pen.rrect(window, 16.0, 12.0, 68.0, 74.0, 7.0, hsla_of(CREAM, 1.0));
    pen.rrect(window, 20.0, 16.0, 60.0, 66.0, 5.0, tone(accent));
    // back-of-card emblem
    pen.ellipse(window, 50.0, 46.0, 20.0, 20.0, hsla_of(CREAM, 0.20));
    pen.shape(
        window,
        PathBuilder::fill(),
        |b, pen| {
            b.move_to(pen.p(32.0, 50.0));
            b.curve_to(pen.p(42.0, 36.0), pen.p(32.0, 42.0));
            b.curve_to(pen.p(56.0, 42.0), pen.p(48.0, 34.0));
            b.curve_to(pen.p(70.0, 50.0), pen.p(66.0, 40.0));
            b.curve_to(pen.p(32.0, 50.0), pen.p(50.0, 60.0));
            b.close();
        },
        hsla_of(CREAM, 0.55),
    );
    pen.rrect_border(window, 16.0, 12.0, 68.0, 74.0, 7.0, hsla_of(0, 0.0), 1.0, 0x000000);
}

/// Background of the whole board: warm sand with a winding dune band and a
/// faint racing-circle engraving like the 2nd-edition board.
pub fn paint_board_background(pen: Pen, window: &mut Window) {
    pen.rrect(window, 0.0, 0.0, 100.0, 100.0, 3.0, tone(SAND_LIGHT));
    // dune bands
    pen.shape(
        window,
        PathBuilder::fill(),
        |b, pen| {
            b.move_to(pen.p(0.0, 100.0));
            b.line_to(pen.p(0.0, 60.0));
            b.curve_to(pen.p(40.0, 52.0), pen.p(18.0, 70.0));
            b.curve_to(pen.p(70.0, 60.0), pen.p(56.0, 44.0));
            b.curve_to(pen.p(100.0, 48.0), pen.p(86.0, 70.0));
            b.line_to(pen.p(100.0, 100.0));
            b.close();
        },
        hsla_of(SAND_DARK, 0.45),
    );
    pen.shape(
        window,
        PathBuilder::fill(),
        |b, pen| {
            b.move_to(pen.p(0.0, 100.0));
            b.line_to(pen.p(0.0, 78.0));
            b.curve_to(pen.p(50.0, 70.0), pen.p(22.0, 92.0));
            b.curve_to(pen.p(100.0, 76.0), pen.p(74.0, 62.0));
            b.line_to(pen.p(100.0, 100.0));
            b.close();
        },
        hsla_of(SAND, 0.60),
    );
}

/// Swaying desert palm tree (animated by `sway` in `-1.0..1.0`).
pub fn paint_palm_tree(pen: Pen, window: &mut Window, sway: f32) {
    let bend = sway * 7.5;
    // Trunk
    pen.shape(
        window,
        PathBuilder::fill(),
        |b, pen| {
            b.move_to(pen.p(44.0, 96.0));
            b.line_to(pen.p(56.0, 96.0));
            b.curve_to(pen.p(53.0 + bend, 42.0), pen.p(55.0 + bend * 0.4, 68.0));
            b.line_to(pen.p(47.0 + bend, 42.0));
            b.curve_to(pen.p(44.0, 96.0), pen.p(47.0 + bend * 0.4, 68.0));
            b.close();
        },
        tone(0x7C4E28),
    );
    // Fronds radiating from crown
    let cx = 50.0 + bend;
    let cy = 42.0;
    let fronds: [(f32, f32, f32, f32, u32); 5] = [
        (cx - 32.0, cy + 12.0, cx - 18.0, cy - 14.0, JUNGLE),
        (cx - 22.0, cy - 18.0, cx - 12.0, cy - 22.0, JUNGLE_LIGHT),
        (cx + 4.0 + bend * 0.3, cy - 26.0, cx + 2.0, cy - 16.0, JUNGLE_LIGHT),
        (cx + 28.0 + bend * 0.4, cy - 10.0, cx + 18.0, cy - 20.0, JUNGLE),
        (cx + 32.0 + bend * 0.3, cy + 14.0, cx + 22.0, cy - 4.0, JUNGLE_DARK),
    ];
    for (tx, ty, kx, ky, col) in fronds {
        pen.shape(
            window,
            PathBuilder::fill(),
            |b, pen| {
                b.move_to(pen.p(cx, cy));
                b.curve_to(pen.p(tx, ty), pen.p(kx, ky));
                b.curve_to(pen.p(cx, cy + 5.0), pen.p(kx + 2.0, ky + 8.0));
                b.close();
            },
            tone(col),
        );
    }
    // Coconuts
    pen.ellipse(window, cx - 2.5, cy + 4.0, 2.5, 2.5, tone(0x523117));
    pen.ellipse(window, cx + 2.5, cy + 4.5, 2.5, 2.5, tone(0x422610));
}

/// Upward festive confetti burst (`phase` in `0.0..1.0`).
pub fn paint_confetti(pen: Pen, window: &mut Window, phase: f32) {
    const COLORS: [u32; 6] = [0xFACC15, 0x38BDF8, 0x34D399, 0xF472B6, 0xF97316, 0xA78BFA];
    let alpha = (1.0 - phase * 0.85).clamp(0.0, 1.0);
    for i in 0..18 {
        let f = i as f32;
        let angle = -2.6 + (f / 17.0) * 2.1;
        let speed = 28.0 + ((i * 37) % 34) as f32;
        let x = 50.0 + angle.cos() * speed * phase * 1.1;
        let y = 82.0 + angle.sin() * speed * phase + 24.0 * phase * phase;
        let col = COLORS[i % COLORS.len()];
        let w = 3.2 + (i % 3) as f32 * 0.9;
        let h = 2.0 + ((i + 1) % 3) as f32 * 0.8;
        pen.rrect(window, x, y, w, h, 0.8, hsla_of(col, alpha));
    }
}

/// Wobbling & shattering chocolate-chip cookie for missed/negative bets (`phase` in `0.0..1.0`).
pub fn paint_crumbling_cookie(pen: Pen, window: &mut Window, phase: f32) {
    let alpha = (1.0 - (phase - 0.55).max(0.0) * 2.0).clamp(0.0, 1.0);
    if phase < 0.35 {
        let wobble = (phase * 45.0).sin() * 4.0;
        let cx = 50.0 + wobble;
        pen.ellipse(window, cx, 50.0, 26.0, 26.0, hsla_of(0xC68A4B, alpha));
        pen.ellipse_ring(window, cx, 50.0, 26.0, 26.0, 2.5, hsla_of(0x7C4A1D, alpha));
        for &(dx, dy) in &[(-9.0, -7.0), (8.0, -5.0), (-4.0, 9.0), (10.0, 8.0), (0.0, -1.0)] {
            pen.ellipse(window, cx + dx, 50.0 + dy, 3.2, 2.8, hsla_of(0x3B2110, alpha));
        }
    } else {
        let t = (phase - 0.35) / 0.65;
        let shards: [(f32, f32, f32, f32, f32); 6] = [
            (-10.0, -8.0, -28.0, -18.0, 9.0),
            (10.0, -8.0, 26.0, -14.0, 8.5),
            (-12.0, 6.0, -32.0, 18.0, 8.0),
            (12.0, 8.0, 30.0, 22.0, 8.0),
            (0.0, -12.0, -6.0, -28.0, 6.5),
            (2.0, 12.0, 8.0, 30.0, 6.5),
        ];
        for (sx, sy, vx, vy, r) in shards {
            let x = 50.0 + sx + vx * t;
            let y = 50.0 + sy + vy * t + 26.0 * t * t;
            let sr = r * (1.0 - t * 0.45);
            pen.ellipse(window, x, y, sr, sr * 0.85, hsla_of(0xB87A3C, alpha));
            pen.ellipse(window, x + 1.5, y - 1.0, 1.8, 1.5, hsla_of(0x3B2110, alpha));
        }
    }
}

/// Golden host crown badge.
pub fn paint_crown(pen: Pen, window: &mut Window) {
    pen.poly(
        window,
        &[
            (14.0, 78.0),
            (86.0, 78.0),
            (90.0, 32.0),
            (68.0, 52.0),
            (50.0, 20.0),
            (32.0, 52.0),
            (10.0, 32.0),
        ],
        tone(0xF5B942),
    );
    pen.rrect(window, 14.0, 78.0, 72.0, 10.0, 3.0, tone(0xC48A1E));
}
