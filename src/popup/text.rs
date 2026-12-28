//! Inter's weight axis supplies all three text styles without installing
//! fonts on the machine. Render the outlines directly at the monitor DPI.
use ab_glyph::{point, Font, FontRef, Glyph, ScaleFont, VariableFont};
use std::sync::LazyLock;

fn inter(weight: f32) -> FontRef<'static> {
    let mut font = FontRef::try_from_slice(include_bytes!("../../assets/Inter.ttf")).unwrap();
    font.set_variation(b"wght", weight);
    font
}

static BRAND: LazyLock<FontRef<'static>> = LazyLock::new(|| inter(550.));
static TITLE: LazyLock<FontRef<'static>> = LazyLock::new(|| inter(670.));
static DETAIL: LazyLock<FontRef<'static>> = LazyLock::new(|| inter(420.));

fn layout(font: &FontRef<'_>, size: f32, text: &str) -> (Vec<Glyph>, f32) {
    let scaled = font.as_scaled(size * font.height_unscaled() / font.units_per_em().unwrap());
    let mut x = 0.;
    let mut previous = None;
    let glyphs = text
        .chars()
        .map(|ch| {
            let mut glyph = scaled.scaled_glyph(ch);
            if let Some(last) = previous {
                x += scaled.kern(last, glyph.id);
            }
            glyph.position.x = x;
            x += scaled.h_advance(glyph.id);
            previous = Some(glyph.id);
            glyph
        })
        .collect();
    (glyphs, x)
}

const MAX_WIDTH: f32 = super::WIDTH - 98. - 16.;
const DETAIL_SIZE: f32 = 14.;

// Reserve the measured suffix first. Never ellipsize the latency or the
// recovery status to make space for a subscription's long display name.
fn fitted_detail(detail: &str) -> String {
    let (name, suffix) = detail
        .split_once("  ·  ")
        .map_or((detail, ""), |(n, _)| (n, &detail[n.len()..]));
    let name = if name.chars().any(|ch| DETAIL.glyph_id(ch).0 == 0) {
        "Сервер"
    } else {
        name
    };
    let mut text = format!("{name}{suffix}");
    if !suffix.is_empty() && layout(&DETAIL, DETAIL_SIZE, &text).1 > MAX_WIDTH {
        for (i, _) in name.char_indices().rev() {
            text = format!("{}…{suffix}", &name[..i]);
            if layout(&DETAIL, DETAIL_SIZE, &text).1 <= MAX_WIDTH {
                break;
            }
        }
    }
    text
}

pub(super) fn draw(
    pixels: &mut [[u8; 4]],
    width: usize,
    scale: f32,
    light: bool,
    title: &str,
    detail: &str,
) {
    let mut line = |font: &FontRef<'_>, text: &str, size: f32, baseline: f32, grey: u8| {
        let (mut glyphs, length) = layout(font, size * scale, text);
        if length > MAX_WIDTH * scale {
            glyphs = layout(font, size * scale * MAX_WIDTH * scale / length, text).0;
        }
        for mut glyph in glyphs {
            glyph.position += point((98. * scale).round(), (baseline * scale).round());
            let Some(outline) = font.outline_glyph(glyph) else {
                continue;
            };
            let min = outline.px_bounds().min;
            outline.draw(|x, y, coverage| {
                let col = min.x as i32 + x as i32;
                let row = min.y as i32 + y as i32;
                if col < 0 || col >= width as i32 || row < 0 || row as usize >= pixels.len() / width
                {
                    return;
                }
                let dst = &mut pixels[row as usize * width + col as usize];
                let alpha = coverage.clamp(0., 1.);
                for (d, v) in dst.iter_mut().zip([grey, grey, grey, 255]) {
                    *d = (*d as f32 * (1. - alpha) + v as f32 * alpha).round() as u8;
                }
            });
        }
    };
    line(&BRAND, "SimpleVPN", 14., 27., if light { 53 } else { 199 });
    line(&TITLE, title, 18.5, 53., if light { 15 } else { 252 });
    line(
        &DETAIL,
        &fitted_detail(detail),
        DETAIL_SIZE,
        75.,
        if light { 36 } else { 235 },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inter_has_russian_letters_and_every_label_fits() {
        for kind in crate::notices::Kind::ALL {
            for (font, size, copy) in [
                (&*TITLE, 18.5, kind.title()),
                (&*DETAIL, DETAIL_SIZE, kind.detail()),
            ] {
                let (glyphs, width) = layout(font, size, copy);
                assert!(glyphs.iter().all(|g| g.id.0 != 0));
                assert!(width < MAX_WIDTH * 1.08, "{copy}: {width}");
            }
        }
        assert!(layout(&TITLE, 18., "Соединение").1 > layout(&DETAIL, 18., "Соединение").1);
    }

    #[test]
    fn long_names_cannot_hide_the_ping_or_recovery_message() {
        for suffix in ["  ·  Пинг 10000 мс", "  ·  Сервер не менялся"] {
            let text = fitted_detail(&format!("{}{suffix}", "Ш".repeat(24)));
            assert!(text.contains('…') && text.ends_with(suffix));
            assert!(layout(&DETAIL, DETAIL_SIZE, &text).1 <= MAX_WIDTH);
        }
    }
}
