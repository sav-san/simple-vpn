#[cfg(windows)]
use eframe::egui;
use std::{cell::RefCell, collections::HashMap, sync::LazyLock};
static NAMES: LazyLock<Vec<(String, Vec<String>)>> =
    LazyLock::new(|| serde_json::from_str(include_str!("../assets/countries.json")).unwrap());
thread_local! {
 static FLAGS:RefCell<HashMap<String,Option<egui::TextureHandle>>> = RefCell::default();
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
pub fn flag(ctx: &egui::Context, name: &str) -> Option<egui::TextureId> {
    static SHEET: LazyLock<image::RgbaImage> = LazyLock::new(|| {
        image::load_from_memory(include_bytes!("../assets/flags.png"))
            .unwrap()
            .to_rgba8()
    });
    FLAGS.with_borrow_mut(|map| {
        if map.len() > 512 {
            map.clear()
        }
        map.entry(name.to_owned())
            .or_insert_with(|| {
                let i = find(name)? as u32;
                let img =
                    image::imageops::crop_imm(&*SHEET, i % 16 * 64, i / 16 * 64, 64, 64).to_image();
                Some(ctx.load_texture(
                    format!("flag-{i}"),
                    egui::ColorImage::from_rgba_unmultiplied([64, 64], &img),
                    Default::default(),
                ))
            })
            .as_ref()
            .map(|t| t.id())
    })
}
