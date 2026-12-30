//! Edit an in-memory copy. Never overwrite the original screenshot.
use crate::state::Act;
use crate::ui::{g, Kind, Ui};
use smooth_compose::Bitmap;
use smooth_core::Rect;
use smooth_platform::image::Pixels;
use std::rc::Rc;
pub struct Editor {
    pub image: Rc<Bitmap>,
    pub undo: Option<Rc<Bitmap>>,
    pub mode: u8,
}
impl Editor {
    pub fn new(p: Pixels) -> Self {
        Self { image: Bitmap::new(p.w, p.h, p.bgra), undo: None, mode: 0 }
    }
    pub fn apply(&mut self, r: Rect, start: (f32, f32), end: (f32, f32)) {
        let b = &self.image;
        let xy = |(x, y): (f32, f32)| (((x - r.x) / r.w * b.w as f32).clamp(0., (b.w - 1) as f32) as i32, ((y - r.y) / r.h * b.h as f32).clamp(0., (b.h - 1) as f32) as i32);
        let (x, y) = xy(start);
        let (a, d) = xy(end);
        if (a - x).abs() + (d - y).abs() < 3 {
            return;
        }
        let mut pixels = b.bgra.clone();
        let ix = |i: i32, j: i32| 4 * (j as usize * b.w as usize + i as usize);
        let width = (b.w as f32 / r.w * 2.).max(2.) as i32;
        if self.mode == 0 {
            let mut line = |u: i32, v: i32| {
                let n = (u - a).abs().max((v - d).abs()).max(1);
                for step in 0..=n {
                    let cx = a + (u - a) * step / n;
                    let cy = d + (v - d) * step / n;
                    for j in (cy - width).max(0)..=(cy + width).min(b.h as i32 - 1) {
                        for i in (cx - width).max(0)..=(cx + width).min(b.w as i32 - 1) {
                            let k = ix(i, j);
                            pixels[k..k + 4].copy_from_slice(&[76, 78, 255, 255]);
                        }
                    }
                }
            };
            line(x, y);
            let angle = ((y - d) as f32).atan2((x - a) as f32);
            for t in [angle - 0.55, angle + 0.55] {
                line(a + (t.cos() * width as f32 * 9.) as i32, d + (t.sin() * width as f32 * 9.) as i32);
            }
        } else {
            let (left, right, top, bottom) = (x.min(a), x.max(a), y.min(d), y.max(d));
            if self.mode == 1 {
                for j in top..=bottom {
                    for i in left..=right {
                        let k = ix(i, j);
                        for (c, v) in [20u16, 230, 255].into_iter().enumerate() {
                            pixels[k + c] = ((pixels[k + c] as u16 + v) / 2) as u8;
                        }
                    }
                }
            } else {
                // Three separable box blur passes with a sliding sum.
                for _ in 0..3 {
                    for horizontal in [true, false] {
                        let (outer, len, step) = if horizontal { (bottom - top, right - left, 4usize) } else { (right - left, bottom - top, 4 * b.w as usize) };
                        let radius = (width * 4).min(len);
                        for row in 0..=outer {
                            let base = if horizontal { ix(left, top + row) } else { ix(left + row, top) };
                            let data: Vec<_> = (0..=len)
                                .map(|p| {
                                    let k = base + p as usize * step;
                                    [pixels[k], pixels[k + 1], pixels[k + 2]]
                                })
                                .collect();
                            let mut sum = [0i32; 3];
                            for p in -radius..=len {
                                for c in 0..3 {
                                    if p + radius <= len {
                                        sum[c] += data[(p + radius) as usize][c] as i32;
                                    }
                                    if p > radius {
                                        sum[c] -= data[(p - radius - 1) as usize][c] as i32;
                                    }
                                    if p >= 0 {
                                        pixels[base + p as usize * step + c] = (sum[c] / ((p + radius).min(len) - (p - radius).max(0) + 1)) as u8;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        self.undo = Some(b.clone());
        self.image = Bitmap::new(b.w, b.h, pixels);
    }
}
pub fn draw(ui: &mut Ui) {
    if ui.st.private() {
        return;
    }
    let Some(editor) = &ui.st.live.editor else { return };
    let mut area = ui.p.area().inset(18., 18.);
    let mut controls = area.cut_bottom(40.);
    area.cut_bottom(12.);
    let b = &editor.image;
    let scale = (area.w / b.w as f32).min(area.h / b.h as f32);
    let r = area.center(b.w as f32 * scale, b.h as f32 * scale);
    ui.p.image(b, r, 4., 1.);
    ui.spot(r, "Drag on the image", 4., Act::Mark(5)).glow = None;
    ui.icon_button(controls.cut_right(30.), g::CLOSE, "Close", Act::Close);
    let width = (controls.w / 5.).min(110.);
    for (i, label) in ["Arrow", "Highlight", "Blur", "Undo", "Copy"].into_iter().enumerate() {
        let button = controls.cut_left(width).inset(2., 3.);
        if i == editor.mode as usize {
            ui.plate(button, 12., ui.c.accent.alpha(0.38));
        }
        ui.button(button, None, label, Kind::Normal, Act::Mark(i as u8));
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn edits_are_local_and_reversible() {
        for mode in 0..3 {
            let mut bgra = vec![255; 32 * 32 * 4];
            bgra[4 * 528] = 0;
            let mut e = Editor::new(Pixels { w: 32, h: 32, bgra: bgra.clone() });
            e.mode = mode;
            e.apply(smooth_core::rect(0., 0., 32., 32.), (4., 4.), (26., 26.));
            assert_ne!(e.image.bgra, bgra);
            assert_eq!(e.undo.unwrap().bgra, bgra);
        }
    }
}
