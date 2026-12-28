//! The toast is a single premultiplied BGRA image shared by the Windows
//! layered window and the offline renderer. All coordinates here are in DIPs.
mod glass;
mod icons;
mod text;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::show;

use crate::notices::Kind;

const WIDTH: f32 = 392.;
const HEIGHT: f32 = 100.;
const CLOSE_INSET: f32 = 18.;
const HIT: f32 = 22.;

#[derive(Debug, Clone, Copy)]
struct Placement {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    scale: f32,
}

impl Placement {
    // All coordinates are signed physical pixels, including displays to
    // the left of or above the primary one. Work areas exclude taskbars.
    fn new([left, top, right, bottom]: [i32; 4], dpi: u32) -> Option<Self> {
        let w = right.checked_sub(left)?;
        let h = bottom.checked_sub(top)?;
        let margin = 16.;
        let scale = (dpi.max(96) as f32 / 96.)
            .min(w as f32 / (WIDTH + 2. * margin))
            .min(h as f32 / (HEIGHT + 2. * margin))
            .min(6.);
        if scale < 0.5 {
            return None;
        }
        let px = |v: f32| (v * scale).round() as i32;
        Some(Self {
            x: right - px(WIDTH + margin),
            y: bottom - px(HEIGHT + margin),
            width: px(WIDTH),
            height: px(HEIGHT),
            scale,
        })
    }

    fn close_rect(&self) -> [i32; 4] {
        let offset = ((CLOSE_INSET - HIT * 0.5) * self.scale).round() as i32;
        let size = (HIT * self.scale).round() as i32;
        [
            self.x + self.width - offset - size,
            self.y + offset,
            size,
            size,
        ]
    }
}

struct Card<'a> {
    kind: Kind,
    detail: &'a str,
    light: bool,
    translucent: bool,
}

impl Card<'_> {
    fn draw(&self, pixels: &mut [[u8; 4]], layout: Placement) {
        let width = layout.width as usize;
        let scale = layout.scale;
        debug_assert_eq!(pixels.len(), width * layout.height as usize);
        glass::compose(pixels, width, scale, self.light, self.translucent);
        let color = match self.kind {
            Kind::Connected | Kind::Switched | Kind::Restored => {
                if self.light {
                    [20, 33, 54]
                } else {
                    [250, 252, 255]
                }
            }
            Kind::Lost | Kind::Offline => {
                if self.light {
                    [150, 57, 14]
                } else {
                    [255, 195, 160]
                }
            }
            Kind::Retrying | Kind::Excluded => {
                if self.light {
                    [139, 77, 5]
                } else {
                    [255, 213, 147]
                }
            }
            Kind::Proxy => {
                if self.light {
                    [165, 38, 40]
                } else {
                    [255, 158, 141]
                }
            }
        };
        icons::draw(
            pixels,
            width,
            (50. * scale, 50. * scale),
            36. * scale,
            self.kind,
            color,
        );
        text::draw(
            pixels,
            width,
            scale,
            self.light,
            self.kind.title(),
            self.detail,
        );
    }
}

#[cfg(test)]
mod tests;
