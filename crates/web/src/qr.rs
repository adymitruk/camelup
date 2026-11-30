//! Pure-Rust QR code SVG generator (error correction M, crisp white quiet zone).

use qrcode::{Color, EcLevel, QrCode};

pub fn render_svg(data: &str) -> String {
    let Ok(code) = QrCode::with_error_correction_level(data.as_bytes(), EcLevel::M) else {
        return String::new();
    };
    let width = code.width();
    let quiet = 4usize;
    let total = width + quiet * 2;
    let mut svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {total} {total}" shape-rendering="crispEdges" width="280" height="280"><rect width="{total}" height="{total}" fill="#ffffff"/>"##
    );
    for y in 0..width {
        for x in 0..width {
            if code[(x, y)] == Color::Dark {
                use std::fmt::Write as _;
                let _ = write!(
                    &mut svg,
                    r##"<rect x="{}" y="{}" width="1" height="1" fill="#111827"/>"##,
                    x + quiet,
                    y + quiet
                );
            }
        }
    }
    svg.push_str("</svg>");
    svg
}
