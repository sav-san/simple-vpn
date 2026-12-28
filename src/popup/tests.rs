use super::*;

fn sample(kind: Kind) -> &'static str {
    match kind {
        Kind::Connected => "Sweden  ·  Пинг 167 мс",
        Kind::Switched => "Latvia  ·  Пинг 35 мс",
        Kind::Restored => "Sweden  ·  Сервер не менялся",
        _ => kind.detail(),
    }
}

#[test]
fn placements_follow_each_monitor_dpi_work_area_and_negative_origins() {
    for (area, dpi) in [
        ([0, 0, 1920, 1040], 96),
        ([-2560, -180, 0, 1220], 120),
        ([-360, -2160, 3480, -80], 192),
        ([1920, 20, 2300, 920], 144),
    ] {
        let pos = Placement::new(area, dpi).unwrap();
        assert!(pos.x >= area[0] && pos.y >= area[1]);
        assert!(pos.x + pos.width < area[2] && pos.y + pos.height < area[3]);
        assert!((area[2] - pos.x - pos.width - (16. * pos.scale).round() as i32).abs() <= 1);
        let [x, y, w, h] = pos.close_rect();
        let cx = pos.x + pos.width - (CLOSE_INSET * pos.scale).round() as i32;
        let cy = pos.y + (CLOSE_INSET * pos.scale).round() as i32;
        assert!((x..x + w).contains(&cx) && (y..y + h).contains(&cy));
        assert!(x > pos.x + pos.width * 9 / 10 && y + h < pos.y + pos.height / 3);
    }
    assert!(Placement::new([20, 20, 20, 40], 96).is_none());
}

#[test]
fn each_event_has_distinct_art_and_premultiplied_edges() {
    for (light, transparent, dpi) in [
        (false, true, 96),
        (true, true, 120),
        (false, false, 144),
        (true, false, 192),
    ] {
        let pos = Placement::new([0, 0, 2560, 1440], dpi).unwrap();
        let mut seen = std::collections::HashSet::new();
        let width = pos.width as usize;
        for kind in Kind::ALL {
            let card = Card {
                kind,
                detail: sample(kind),
                light,
                translucent: transparent,
            };
            let mut pixels = vec![[0; 4]; width * pos.height as usize];
            card.draw(&mut pixels, pos);
            assert_eq!(pixels[0], [0; 4]);
            assert!(pixels.iter().all(|p| p[0].max(p[1]).max(p[2]) <= p[3]));
            assert_eq!(pixels[width * 5 + width / 2][3] < 255, transparent);
            let tile: Vec<_> = pixels
                .chunks_exact(width)
                .flat_map(|row| row[..(90. * pos.scale) as usize].iter().copied())
                .collect();
            assert!(seen.insert(tile));
        }
    }
}

#[test]
#[ignore = "render the notification sheet with the actual Windows rasterizer"]
fn notification_preview() {
    use image::{Rgb, RgbImage};
    let dir = std::env::var_os("SIMPLEVPN_PREVIEW_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "target".into());
    for (light, dpi, name) in [
        (false, 192, "Notifications.png"),
        (true, 192, "Notifications-Light.png"),
        (false, 96, "Notifications-100.png"),
    ] {
        let pos = Placement::new([0, 0, 2560, 1440], dpi).unwrap();
        let w = pos.width as u32;
        let h = pos.height as u32;
        let mut sheet = RgbImage::from_fn(2 * w + 104, 4 * h + 196, |x, y| {
            let x = x as f32 / 1600.;
            let y = y as f32 / 1000.;
            // A neutral blurred desktop for checking translucency and contrast.
            let tone = if light { 167. } else { 55. };
            let b = tone
                + 22. * (x * 13. + y * 4.).sin()
                + 17. * (x * 5. - y * 12.).cos()
                + 19. * (x * 11. + y * 16.).cos();
            Rgb([(b + 3.) as u8, (b + 19.) as u8, (b + 36.) as u8])
        });
        for (i, kind) in Kind::ALL.into_iter().enumerate() {
            let x0 = 40 + (w + 24) * (i as u32 % 2);
            let y0 = 62 + (h + 24) * (i as u32 / 2);
            let mut pixels = vec![[0; 4]; (w * h) as usize];
            Card {
                kind,
                detail: sample(kind),
                light,
                translucent: true,
            }
            .draw(&mut pixels, pos);
            for (j, [b, g, r, a]) in pixels.into_iter().enumerate() {
                let p = sheet.get_pixel_mut(x0 + j as u32 % w, y0 + j as u32 / w);
                for (d, v) in p.0.iter_mut().zip([r, g, b]) {
                    *d = v.saturating_add(((*d as u16 * (255 - a as u16) + 127) / 255) as u8);
                }
            }
        }
        sheet.save(dir.join(name)).unwrap();
    }
}
