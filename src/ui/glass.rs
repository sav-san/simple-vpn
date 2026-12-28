//! Neutral surfaces over the system backdrop. Only UI geometry is drawn here.
//! Transitions are driven by egui on demand and honor the system motion setting.
use super::*;

pub(super) fn motion(ctx: &Context, id: Id, enabled: bool) -> f32 {
    let duration = ctx.style().animation_time.min(0.16);
    if duration <= 0. {
        return u8::from(enabled) as f32;
    }
    let x = ctx.animate_bool_with_time(id, enabled, duration);
    x * x * (3. - 2. * x)
}

/// A rounded pane with a subtle light-catching rim. Three rings interpolate
/// the face, one-point edge and antialias fringe without textures or a blur pass.
pub(super) fn glass(p: &Painter, r: Rect, radius: u8, strength: f32) {
    if !p.clip_rect().intersects(r) || r.width().min(r.height()) < 4. {
        return;
    }
    let dark = p.ctx().style().visuals.dark_mode;
    let active = strength.clamp(0., 1.);
    let radius = f32::from(radius)
        .min(r.width().min(r.height()) / 2.)
        .max(2.);
    let aa = (0.5 / p.pixels_per_point()).min(0.5);
    let mut mesh = Mesh::default();
    let white = |alpha: f32| Color32::WHITE.gamma_multiply(alpha / 255.);
    let face = |y: f32| {
        if dark {
            white(7. + active * 20. + (1. - y) * (5. + 8. * active))
        } else {
            white(5. + active * 34. + (1. - y).powi(2) * (19. + 23. * active))
        }
    };
    if !dark {
        // A silver hairline keeps the clear edge visible on a white desktop.
        outline(
            p,
            r.expand(0.75),
            radius.ceil() as u8,
            Color32::from_black_alpha((25. + active * 18.) as u8),
        );
    }
    mesh.colored_vertex(r.center(), face(0.5));
    let corners = [
        r.right_bottom() - vec2(radius, radius),
        r.left_bottom() + vec2(radius, -radius),
        r.left_top() + vec2(radius, radius),
        r.right_top() + vec2(-radius, radius),
    ];
    // Quarter-circle sectors, joined by straight sides. No full-window gradients.
    let n = 6.max((radius * 0.3).ceil() as u32);
    const STRIDE: u32 = 4;
    for (q, corner) in corners.into_iter().enumerate() {
        for step in 0..=n {
            let angle = (q as f32 + step as f32 / n as f32) * std::f32::consts::FRAC_PI_2;
            let unit = Vec2::angled(angle);
            let edge = corner + unit * radius;
            let y = (edge.y - r.top()) / r.height();
            // The strongest reflection sits on the upper-left bevel.
            let glint = (-unit.x - unit.y - 1.).max(0.) * 96.;
            let rim = if dark {
                white(24. + active * 21. + (1. - y) * (24. + 24. * active) + glint)
            } else {
                white(34. + active * 24. + (1. - y).powi(2) * 128. + glint)
            };
            mesh.colored_vertex(edge - unit * (1. + aa), face(y));
            mesh.colored_vertex(edge - unit * (1. - aa), rim);
            mesh.colored_vertex(edge - unit * aa, rim);
            mesh.colored_vertex(edge + unit * aa, Color32::TRANSPARENT);
        }
    }
    let count = 4 * (n + 1);
    for i in 0..count {
        let a = 1 + STRIDE * i;
        let b = 1 + STRIDE * ((i + 1) % count);
        mesh.add_triangle(0, a, b);
        for j in 0..STRIDE - 1 {
            mesh.add_triangle(a + j, a + j + 1, b + j);
            mesh.add_triangle(b + j, a + j + 1, b + j + 1);
        }
    }
    p.add(mesh);
}

pub(super) fn draw_switch(
    p: &Painter,
    id: Id,
    track: Rect,
    on: bool,
    hover: bool,
    accent: Color32,
    t: Theme,
) {
    let x = motion(p.ctx(), id.with("position"), on);
    let focus = motion(p.ctx(), id.with("thumb-hover"), hover);
    let radius = track.height() * 0.5;
    let travel = track.width() - track.height();
    let center = track.left_center() + vec2(radius + travel * x, 0.);
    glass(p, track, radius as u8, 0.65 * x + 0.35 * focus);
    p.rect_filled(
        track.shrink(1.),
        radius as u8,
        accent.gamma_multiply(if t.light { 0.12 + 0.68 * x } else { 0.22 * x }),
    );
    // The thumb elongates slightly while moving, without overshooting its track.
    let diameter = track.height() - 6. + focus;
    let thumb = Rect::from_center_size(center, vec2(diameter + 12. * x * (1. - x), diameter));
    p.rect_filled(
        thumb.translate(vec2(0., 1.)),
        radius as u8,
        Color32::from_black_alpha(65),
    );
    p.rect_filled(
        thumb,
        radius as u8,
        if t.light {
            Color32::WHITE
        } else {
            t.text.gamma_multiply(0.40 + 0.36 * x)
        },
    );
    glass(p, thumb, radius as u8, 0.8);
    outline(
        p,
        thumb,
        radius as u8,
        if t.light {
            Color32::WHITE
        } else {
            t.text.gamma_multiply(0.7)
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn motion_reverses_settles_and_respects_disabled_animations() {
        let ctx = Context::default();
        let frame = |time, on| {
            let mut value = 0.;
            let _ = ctx.run(
                RawInput {
                    time: Some(time),
                    predicted_dt: 0.04,
                    ..Default::default()
                },
                |ctx| {
                    value = motion(ctx, Id::new("test switch"), on);
                },
            );
            value
        };
        assert_eq!(frame(0., false), 0.);
        let mid = frame(0.04, true);
        assert!(mid > 0. && mid < 1.);
        assert!(frame(0.06, false) < mid);
        for i in 1..=10 {
            frame(0.06 + i as f64 * 0.04, true);
        }
        assert_eq!(frame(0.5, true), 1.);
        ctx.style_mut(|s| s.animation_time = 0.);
        assert_eq!(frame(0.51, false), 0.);
        assert_eq!(frame(0.52, true), 1.);
    }
}
