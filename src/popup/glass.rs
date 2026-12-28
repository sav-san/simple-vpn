//! Compose the notification once, independently of the monitor contents.
//! UpdateLayeredWindow consumes premultiplied BGRA, not straight RGBA.

pub(super) const RADIUS: i32 = 18;
pub(super) const TITLE_Y: i32 = 51;

pub(super) fn compose(
    pixels: &mut [[u8; 4]],
    width: usize,
    scale: f32,
    light: bool,
    translucent: bool,
    warning: bool,
) {
    let w = width as f32 / scale;
    let h = (pixels.len() / width) as f32 / scale;
    let radius = (RADIUS as f32).min(w.min(h) * 0.5);
    let alpha = if !translucent {
        255.
    } else if light {
        196.
    } else {
        212.
    };
    for (j, row) in pixels.chunks_exact_mut(width).enumerate() {
        let y = (j as f32 + 0.5) / scale;
        let dy = (radius - y.min(h - y)).max(0.);
        let top = 1. - y / h;
        let pane = if light {
            248. + 7. * top
        } else {
            14. + 14. * top
        };
        let rim = if light { 255. } else { 66. + 70. * top };
        let title = (y - TITLE_Y as f32).abs() < 14.;
        let text = match (light, title) {
            (true, true) => 15.,
            (true, false) => 50.,
            (false, true) => 250.,
            (false, false) => 211.,
        };
        for (i, pixel) in row.iter_mut().enumerate() {
            let x = (i as f32 + 0.5) / scale;
            let dx = (radius - x.min(w - x)).max(0.);
            let inset = radius - (dx * dx + dy * dy).sqrt();
            let coverage = (inset * scale + 0.5).clamp(0., 1.);
            let edge = ((1. - inset) * scale + 0.5).clamp(0., 1.);
            let surface = pane + (rim - pane) * edge;
            let opacity = alpha + (255. - alpha) * edge;

            // GDI ignores alpha. Use the antialiased glyph coverage to
            // keep solid text opaque while the underlying pane transmits light.
            let [b, g, r, _] = *pixel;
            let ink = b.max(g).max(r) as f32 / 255.;
            let color = if warning && title && x < 40. {
                if light {
                    [12., 79., 145.]
                } else {
                    [125., 196., 255.]
                }
            } else {
                [text; 3]
            };
            let background = surface * opacity / 255. * (1. - ink);
            for k in 0..3 {
                pixel[k] = ((background + color[k] * ink) * coverage).round() as u8;
            }
            pixel[3] = ((opacity * (1. - ink) + 255. * ink) * coverage).round() as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_themes_transmit_light_only_through_the_pane() {
        for light in [true, false] {
            for dpi in [1, 2] {
                let w = 384 * dpi;
                let mut pixels = vec![[0; 4]; w * 106 * dpi];
                let text = w * TITLE_Y as usize * dpi + 52 * dpi;
                pixels[text] = [255, 255, 255, 0];
                pixels[text + 1] = [128, 128, 128, 0];
                compose(&mut pixels, w, dpi as f32, light, true, false);
                assert_eq!(pixels[0], [0; 4]);
                assert_eq!(pixels[text][3], 255);
                let background = pixels[text + 2];
                assert!((170..230).contains(&background[3]));
                assert!((background[3] + 1..255).contains(&pixels[text + 1][3]));
                assert!(pixels.iter().all(|p| p[0].max(p[1]).max(p[2]) <= p[3]));
                assert_eq!(pixels[text][0] < background[0], light);
            }
        }
    }

    #[test]
    fn disabling_transparency_preserves_readable_solid_background() {
        for light in [true, false] {
            let mut pixels = vec![[0; 4]; 384 * 106];
            compose(&mut pixels, 384, 1., light, false, true);
            assert_eq!(pixels[384 * 53 + 192][3], 255);
        }
    }
}
