//! Draw once per notification and display, in premultiplied BGRA.
use super::{CLOSE_INSET, HEIGHT};

fn inset(x: f32, y: f32, w: f32, h: f32, radius: f32) -> f32 {
    let dx = radius - x.min(w - x);
    let dy = radius - y.min(h - y);
    radius - dx.max(dy).min(0.) - (dx.max(0.).powi(2) + dy.max(0.).powi(2)).sqrt()
}

pub(super) fn compose(
    pixels: &mut [[u8; 4]],
    width: usize,
    scale: f32,
    light: bool,
    translucent: bool,
) {
    let w = width as f32 / scale;
    let h = (pixels.len() / width) as f32 / scale;
    let alpha = if !translucent {
        1.
    } else if light {
        0.67
    } else {
        0.75
    };
    let tint = if light {
        [233., 228., 224.]
    } else {
        [36., 29., 25.]
    };
    for (j, row) in pixels.chunks_exact_mut(width).enumerate() {
        let y = (j as f32 + 0.5) / scale;
        let top = (1. - y / HEIGHT).clamp(0., 1.);
        for (i, pixel) in row.iter_mut().enumerate() {
            let x = (i as f32 + 0.5) / scale;
            let depth = inset(x, y, w, h, 18.);
            let coverage = (depth * scale + 0.5).clamp(0., 1.);
            if coverage == 0. {
                *pixel = [0; 4];
                continue;
            }
            let mut bg = tint.map(|v| (v + 12. * top).min(255.) * alpha);
            let mut opacity = alpha;
            let mut coat = |tone: f32, amount: f32| {
                for channel in &mut bg {
                    *channel += (tone - *channel) * amount;
                }
                opacity += (1. - opacity) * amount;
            };
            // Fine reflective outer edge, stronger along the top.
            let rim = ((0.75 - depth) * scale + 0.5).clamp(0., 1.);
            coat(
                if light { 85. + 170. * top } else { 245. },
                rim * (0.25 + 0.26 * top),
            );
            // Inset glass lens behind the pictogram, illuminated from above.
            if x < 90. {
                let d = inset(x - 18., y - 18., 64., 64., 16.);
                let face = (d * scale + 0.5).clamp(0., 1.);
                let bevel = (1. - d / 8.).clamp(0., 1.).powi(2);
                let line = ((0.8 - d) * scale + 0.5).clamp(0., 1.);
                coat(
                    0.,
                    (1. - face)
                        * (1. + d / 6.).clamp(0., 1.).powi(2)
                        * if light { 0.08 } else { 0.13 },
                );
                coat(255., face * (0.075 + top * 0.14 + bevel * 0.15));
                coat(if light { 45. } else { 250. }, face * line * 0.23);
            }
            // The dismiss glyph stays inside the separate clickable area.
            let dx = (x - (w - CLOSE_INSET)).abs();
            let dy = (y - CLOSE_INSET).abs();
            if dx < 6. && dy < 6. {
                let dist = ((dx - dy).powi(2) + (dx + dy - 9.).max(0.).powi(2)).sqrt()
                    * std::f32::consts::FRAC_1_SQRT_2;
                coat(
                    if light { 36. } else { 245. },
                    0.78 * ((0.58 - dist) * scale + 0.5).clamp(0., 1.),
                );
            }
            let [b, g, r] = bg;
            *pixel = [b, g, r, 255. * opacity].map(|v| (v * coverage).round() as u8);
        }
    }
}
