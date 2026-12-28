//! Notification symbols on a 36-unit grid. Round strokes share a single
//! coverage mask so joins never become darker than the rest of the line.
use crate::notices::Kind;

type Point = (f32, f32);

#[derive(Default)]
struct Path(Vec<(Point, Point)>);

impl Path {
    fn stroke(&mut self, points: &[Point]) {
        self.0.extend(points.windows(2).map(|p| (p[0], p[1])));
    }

    fn arc(&mut self, (x, y): Point, (rx, ry): Point, start: f32, end: f32) {
        let steps = ((end - start).abs() / 9.).ceil() as usize;
        let point = |i| {
            let angle = start + (end - start) * i as f32 / steps as f32;
            let (sin, cos) = angle.to_radians().sin_cos();
            (x + cos * rx, y + sin * ry)
        };
        let mut last = point(0);
        for i in 1..=steps {
            let next = point(i);
            self.0.push((last, next));
            last = next;
        }
    }

    fn ring(&mut self, center: Point, radius: f32) {
        self.arc(center, (radius, radius), 0., 360.);
    }
}

fn glyph(kind: Kind) -> Path {
    let mut p = Path::default();
    let check = [(12., 18.), (16., 22.), (23.5, 14.5)];
    match kind {
        Kind::Connected => {
            p.stroke(&[(18., 1.5), (32.5, 6.), (32.5, 18.)]);
            p.stroke(&[(18., 1.5), (3.5, 6.), (3.5, 18.)]);
            for sign in [-1_f32, 1.] {
                let x = |d: f32| 18. + sign * d;
                p.stroke(&[
                    (x(14.5), 18.),
                    (x(14.), 21.5),
                    (x(12.5), 25.),
                    (x(9.5), 28.5),
                    (x(5.), 32.),
                    (18., 34.5),
                ]);
            }
            p.stroke(&check);
        }
        Kind::Lost => {
            // Each half of the broken link is a half-turn of the other.
            for sign in [-1_f32, 1.] {
                let v = |x: f32, y: f32| (18. + sign * x, 18. + sign * y);
                p.stroke(&[v(2., -5.), v(2.5, -7.), v(9., -13.5)]);
                let start = if sign < 0. { 45. } else { 225. };
                p.arc(v(12., -10.5), (4.25, 4.25), start, start + 180.);
                p.stroke(&[v(15., -7.5), v(8.5, -1.), v(6.5, -0.5)]);
                p.stroke(&[v(-3., -8.), v(-3.8, -11.5)]);
                p.stroke(&[v(-7., -4.5), v(-10., -6.)]);
            }
        }
        Kind::Switched => {
            p.stroke(&[
                (4., 15.),
                (5.5, 12.),
                (8., 9.5),
                (11., 8.),
                (14., 7.5),
                (33., 7.5),
            ]);
            p.stroke(&[(27.5, 2.), (33., 7.5), (27.5, 13.)]);
            p.stroke(&[
                (32., 21.),
                (30.5, 24.),
                (28., 26.5),
                (25., 28.),
                (22., 28.5),
                (3., 28.5),
            ]);
            p.stroke(&[(8.5, 23.), (3., 28.5), (8.5, 34.)]);
        }
        Kind::Restored => {
            p.arc((18., 18.), (16., 16.), 9., 338.);
            p.stroke(&[(27., 11.), (33., 12.), (33., 5.5)]);
            p.stroke(&check);
        }
        Kind::Retrying => {
            p.arc((16., 18.), (14.5, 14.5), 53., 379.);
            p.stroke(&[(25., 16.7), (29.7, 22.8), (34.7, 17.8)]);
            p.stroke(&[(16., 9.), (16., 18.), (22., 18.)]);
        }
        Kind::Offline => {
            // Leave a clear channel on each side of the diagonal slash.
            p.arc((17., 17.), (15.5, 15.5), 136., 314.);
            p.arc((17., 17.), (15.5, 15.5), -19., 109.);
            p.arc((17., 17.), (6.4, 15.5), 159., 335.);
            p.arc((17., 17.), (6.4, 15.5), 11., 123.);
            p.stroke(&[(3., 11.), (22.5, 11.)]);
            p.stroke(&[(3., 23.), (10.5, 23.)]);
            p.stroke(&[(20., 23.), (31., 23.)]);
            p.stroke(&[(4., 34.), (34., 4.)]);
        }
        Kind::Excluded => {
            p.stroke(&[
                (17., 28.),
                (4.5, 28.),
                (2.5, 27.),
                (1.5, 25.),
                (1.5, 7.),
                (2.5, 5.),
                (4.5, 4.),
                (28., 4.),
                (30., 5.),
                (31., 7.),
                (31., 13.),
                (30., 15.),
                (28., 16.),
                (1.5, 16.),
            ]);
            p.stroke(&[(7., 10.), (7.5, 10.)]);
            p.stroke(&[(12., 10.), (21., 10.)]);
            for x in [7., 12.] {
                p.stroke(&[(x, 22.), (x + 0.5, 22.)]);
            }
            p.ring((27., 26.5), 7.5);
            p.stroke(&[(24., 26.5), (30., 26.5)]);
        }
        Kind::Proxy => {
            p.ring((17.5, 6.), 4.5);
            p.ring((6., 27.), 4.5);
            p.stroke(&[(7., 22.5), (17.5, 10.5), (23., 16.)]);
            p.ring((27., 26.), 7.8);
            p.stroke(&[(24.5, 23.5), (29.5, 28.5)]);
            p.stroke(&[(24.5, 28.5), (29.5, 23.5)]);
        }
    }
    p
}

pub(super) fn draw(
    pixels: &mut [[u8; 4]],
    width: usize,
    center: Point,
    size: f32,
    kind: Kind,
    color: [u8; 3],
) {
    if width == 0 || size <= 0. {
        return;
    }
    let scale = size / 36.;
    let path = glyph(kind);
    let extent = size * 0.5 + 1.;
    let x_range = (center.0 - extent) as usize..width.min((center.0 + extent).ceil() as usize);
    let y_range = (center.1 - extent) as usize
        ..(pixels.len() / width).min((center.1 + extent).ceil() as usize);
    let [r, g, b] = color;
    for y in y_range {
        for x in x_range.clone() {
            let px = 18. + (x as f32 + 0.5 - center.0) / scale;
            let py = 18. + (y as f32 + 0.5 - center.1) / scale;
            let mut distance2 = f32::INFINITY;
            for &((ax, ay), (bx, by)) in &path.0 {
                let (dx, dy) = (bx - ax, by - ay);
                let (u, v) = (px - ax, py - ay);
                let t = ((u * dx + v * dy) / (dx * dx + dy * dy)).clamp(0., 1.);
                distance2 = distance2.min((u - t * dx).powi(2) + (v - t * dy).powi(2));
            }
            let coverage = (0.5 + (1.15 - distance2.sqrt()) * scale).clamp(0., 1.);
            if coverage > 0. {
                let dst = &mut pixels[y * width + x];
                for (channel, src) in dst.iter_mut().zip([b, g, r, 255]) {
                    *channel =
                        (src as f32 * coverage + *channel as f32 * (1. - coverage)).round() as u8;
                }
            }
        }
    }
}
