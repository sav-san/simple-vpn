#[cfg(windows)]
use eframe::egui;
use egui::{Color32, ColorImage, Pos2, Rect, Vec2};
use std::{cell::RefCell, collections::HashMap, sync::LazyLock};
static NAMES: LazyLock<Vec<(String, Vec<String>)>> =
    LazyLock::new(|| serde_json::from_str(include_str!("../assets/countries.json")).unwrap());
thread_local! {
    static COUNTRIES: RefCell<HashMap<String, Option<usize>>> = RefCell::default();
}
fn find(name: &str) -> Option<usize> {
    let code: String = name
        .chars()
        .filter(|c| ('🇦'..='🇿').contains(c))
        .take(2)
        .map(|c| (c as u32 - '🇦' as u32 + 97) as u8 as char)
        .collect();
    if let Some(i) = NAMES.iter().position(|(id, _)| id == &code) {
        return Some(i);
    }
    let text = format!(
        " {} ",
        name.to_lowercase()
            .split(|c: char| !c.is_alphabetic())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    );
    NAMES
        .iter()
        .position(|(_, terms)| terms.iter().any(|k| text.contains(&format!(" {k} "))))
}
static SHEET: LazyLock<image::RgbaImage> = LazyLock::new(|| {
    image::load_from_memory(include_bytes!("../assets/flags.png"))
        .unwrap()
        .to_rgba8()
});

/// Paint one physical texel per pixel. The caller adds the globe glyph if the
/// server has no recognised flag, over the same clear bezel.
pub fn paint(p: &egui::Painter, name: &str, at: Pos2, size: f32) -> bool {
    let country = COUNTRIES.with_borrow_mut(|map| {
        if let Some(country) = map.get(name) {
            return *country;
        }
        if map.len() >= 512 {
            map.clear();
        }
        let country = find(name);
        map.insert(name.to_owned(), country);
        country
    });
    let ctx = p.ctx();
    let dark = ctx.style().visuals.dark_mode;
    let scale = p.pixels_per_point();
    let side = ((size + 2.) * scale).round().clamp(8., 160.) as usize;
    // Keep textures local to the egui context. Multiple labels for one
    // country reuse its badge. Changing monitors replaces the cached size.
    let key = egui::Id::new(("flag-glass", country, size.to_bits(), dark));
    let texture = ctx
        .data(|d| d.get_temp::<egui::TextureHandle>(key))
        .filter(|t| t.size() == [side; 2])
        .unwrap_or_else(|| {
            let badge = rasterize(country, side, side as f32 / (size + 2.), dark);
            let texture = ctx.load_texture("flag-glass", badge, egui::TextureOptions::LINEAR);
            ctx.data_mut(|d| d.insert_temp(key, texture.clone()));
            texture
        });
    let extent = Vec2::splat(side as f32);
    let min = (at * scale - extent * 0.5).round() / scale;
    p.image(
        texture.id(),
        Rect::from_min_size(min, extent / scale),
        Rect::from_min_max(Pos2::ZERO, egui::pos2(1., 1.)),
        Color32::WHITE,
    );
    country.is_some()
}

fn rasterize(country: Option<usize>, side: usize, scale: f32, dark: bool) -> ColorImage {
    let tile = country.map(|i| (i as u32 % 16 * 64, i as u32 / 16 * 64));
    let outer = side as f32 * 0.5;
    let radius = outer - scale * 1.1;
    let mut image = ColorImage::new([side; 2], Color32::TRANSPARENT);
    // Area sampling at upload time smooths the tiny emblems and both edges
    // of the one-point rim. Average premultiplied samples, including empty
    // ones outside the circle, so there is no black fringe over light glass.
    const SAMPLES: usize = 4;
    for (index, pixel) in image.pixels.iter_mut().enumerate() {
        let left = (index % side) as f32 - outer;
        let top = (index / side) as f32 - outer;
        let mut sum = [0u32; 4];
        for sy in 0..SAMPLES {
            for sx in 0..SAMPLES {
                let x = left + (sx as f32 + 0.5) / SAMPLES as f32;
                let y = top + (sy as f32 + 0.5) / SAMPLES as f32;
                let distance2 = x * x + y * y;
                if distance2 >= outer * outer {
                    continue;
                }
                let rgba = if distance2 > radius * radius {
                    // White upper-left reflection fading to a silver edge.
                    let light = (0.5 - (x + y) * 0.35 / outer).clamp(0., 1.);
                    let shade = (if dark {
                        155. + 100. * light
                    } else {
                        83. + 172. * light
                    }) as u8;
                    [shade, shade, shade, (97. + 104. * light * light) as u8]
                } else if let Some((u, v)) = tile {
                    // Stay inside the baked pixelated mask of the 64px atlas.
                    let coord = |d: f32| (32. + 30.5 * d / radius) as u32;
                    SHEET.get_pixel(u + coord(x), v + coord(y)).0
                } else {
                    [255, 255, 255, if dark { 22 } else { 54 }]
                };
                for k in 0..3 {
                    sum[k] += rgba[k] as u32 * rgba[3] as u32;
                }
                sum[3] += 255 * rgba[3] as u32;
            }
        }
        let divisor = (255 * SAMPLES * SAMPLES) as u32;
        let [r, g, b, a] = sum.map(|v| ((v + divisor / 2) / divisor) as u8);
        *pixel = Color32::from_rgba_premultiplied(r, g, b, a);
    }
    image
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_edges_and_opaque_colours_at_common_display_scales() {
        let pl = find("🇵🇱 Poland").unwrap();
        for size in [16., 20., 26.] {
            for scale in [1_f32, 1.25, 1.5, 2.] {
                let side = ((size + 2.) * scale).round() as usize;
                for dark in [false, true] {
                    let flag = rasterize(Some(pl), side, scale, dark);
                    assert_eq!(flag[(0, 0)], Color32::TRANSPARENT);
                    assert_eq!(flag[(side / 2, side / 4)], Color32::WHITE);
                    let red = flag[(side / 2, 3 * side / 4)];
                    assert!(red.a() == 255 && red.r() > 180 && red.g() < 60);
                    let rim = flag[(side / 2, 0)];
                    assert!((1..255).contains(&rim.a()));
                    assert!(rim.r() > flag[(side / 2, side - 1)].r());
                    assert!(flag
                        .pixels
                        .iter()
                        .all(|c| c.r().max(c.g()).max(c.b()) <= c.a()));
                }
            }
        }
    }

    #[test]
    fn unknown_server_gets_the_same_rim_with_a_translucent_face() {
        let flag = rasterize(find("Poland"), 22, 1., true);
        let globe = rasterize(find(""), 22, 1., true);
        assert_eq!(globe[(11, 0)], flag[(11, 0)]);
        assert!((1..80).contains(&globe[(11, 11)].a()));
    }
}
