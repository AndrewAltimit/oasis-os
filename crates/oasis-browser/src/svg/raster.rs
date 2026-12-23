//! An SVG document as a bitmap, for `<img>` and CSS images.

use oasis_rasterize::SoftwareBuffer;
use oasis_types::backend::{Color, SdiCore, TextureId, unsupported};
use oasis_types::error::Result;
use oasis_types::geometry::ClipRect;

use super::SvgElement;
use crate::html::{tokenizer::Tokenizer, tree_builder::TreeBuilder};

/// Most samples taken for one image. A large image gets fewer for each
/// pixel.
const MAX_SAMPLES: u32 = if cfg!(feature = "psp") {
    512 * 512
} else {
    2048 * 2048
};
/// Samples along each side of a pixel, if there is room for them.
const SAMPLES: u32 = 3;

/// The `<svg>` of a document in a file of its own.
pub(crate) fn parse_document(text: &str) -> Option<SvgElement> {
    let doc = TreeBuilder::build(Tokenizer::new(text).tokenize());
    let root = (0..doc.nodes.len()).find(|&id| {
        doc.element(id)
            .is_some_and(|elem| elem.tag.as_str() == "svg")
    })?;
    super::parse_svg(&doc, root)
}

/// Draw `svg` as `width` x `height` pixels of RGBA.
pub(crate) fn rasterize(svg: &SvgElement, width: u32, height: u32) -> Vec<u8> {
    let pixels = u64::from(width) * u64::from(height);
    let n = (1..=SAMPLES)
        .rev()
        .find(|n| pixels * u64::from(n * n) <= u64::from(MAX_SAMPLES))
        .unwrap_or(1);
    let (w, h) = (width * n, height * n);
    let mut canvas = Canvas(SoftwareBuffer::new(w, h));
    canvas.0.data_mut().fill(0);
    // (Nothing in a canvas fails.)
    let _ = super::paint_svg(svg, &mut canvas, 0, 0, w as f32, h as f32);
    let samples = canvas.0.data();
    if n == 1 {
        return samples.to_vec();
    }

    // The mean of the samples in each pixel, the colours by their alpha.
    let mut out = Vec::with_capacity((pixels * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let mut sum = [0u32; 4];
            for sy in y * n..(y + 1) * n {
                let row = ((sy * w + x * n) * 4) as usize;
                for px in samples[row..row + (n * 4) as usize].as_chunks::<4>().0 {
                    let a = u32::from(px[3]);
                    for (total, c) in sum.iter_mut().zip(px) {
                        *total += u32::from(*c) * a;
                    }
                    // (The alpha itself was just weighted by itself.)
                    sum[3] = sum[3] + a - a * a;
                }
            }
            let a = sum[3].max(1);
            let mean = |c: u32| ((c + a / 2) / a) as u8;
            let count = n * n;
            out.extend([
                mean(sum[0]),
                mean(sum[1]),
                mean(sum[2]),
                ((sum[3] + count / 2) / count) as u8,
            ]);
        }
    }
    out
}

/// The least a backend has to do for SVG content; the shapes are the
/// default ones.
struct Canvas(SoftwareBuffer);

oasis_types::impl_sdi_defaults!(Canvas);

impl SdiCore for Canvas {
    fn init(&mut self, _w: u32, _h: u32) -> Result<()> {
        Ok(())
    }

    fn clear(&mut self, color: Color) -> Result<()> {
        self.0.clear(color);
        Ok(())
    }

    fn blit(&mut self, _tex: TextureId, _x: i32, _y: i32, _w: u32, _h: u32) -> Result<()> {
        Err(unsupported("textures in an SVG image"))
    }

    fn fill_rect(&mut self, x: i32, y: i32, w: u32, h: u32, color: Color) -> Result<()> {
        self.0.fill_rect(x, y, w, h, color);
        Ok(())
    }

    fn draw_text(&mut self, text: &str, x: i32, y: i32, size: u16, color: Color) -> Result<()> {
        self.0.draw_text(text, x, y, size, color, false, false);
        Ok(())
    }

    fn swap_buffers(&mut self) -> Result<()> {
        Ok(())
    }

    fn load_texture(&mut self, _w: u32, _h: u32, _rgba: &[u8]) -> Result<TextureId> {
        Err(unsupported("textures in an SVG image"))
    }

    fn destroy_texture(&mut self, _tex: TextureId) -> Result<()> {
        Ok(())
    }

    fn set_clip_rect(&mut self, x: i32, y: i32, w: u32, h: u32) -> Result<()> {
        self.0.set_clip(Some(ClipRect::new(x, y, w, h)));
        Ok(())
    }

    fn reset_clip_rect(&mut self) -> Result<()> {
        self.0.set_clip(None);
        Ok(())
    }

    fn viewport_size(&self) -> (u32, u32) {
        (self.0.width(), self.0.height())
    }

    fn read_pixels(&self, x: i32, y: i32, w: u32, h: u32) -> Result<Vec<u8>> {
        Ok(self.0.read_pixels(x, y, w, h))
    }

    fn shutdown(&mut self) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw(svg: &str, w: u32, h: u32) -> impl Fn(u32, u32) -> [u8; 4] {
        let svg = parse_document(svg).expect("an <svg>");
        let pixels = rasterize(&svg, w, h);
        move |x, y| {
            let i = ((y * w + x) * 4) as usize;
            [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
        }
    }

    #[test]
    fn edges_are_smooth_and_the_rest_is_clear() {
        let at = draw(
            "<?xml version='1.0'?><svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 40 40'>\
             <path d='M0 0L40 40L0 40z' fill='#f00'/></svg>",
            40,
            40,
        );
        assert_eq!(at(5, 30), [255, 0, 0, 255]);
        assert_eq!(at(30, 5), [0, 0, 0, 0]);
        // Half covered, and still red.
        let edge = at(20, 20);
        assert_eq!(edge[..3], [255, 0, 0]);
        assert!((60..200).contains(&edge[3]), "{edge:?}");
    }

    #[test]
    fn a_large_image_takes_fewer_samples() {
        let svg = parse_document("<svg viewBox='0 0 1 1'><rect width='1' height='1'/></svg>");
        let pixels = rasterize(&svg.expect("an <svg>"), 2000, 1500);
        assert_eq!(pixels.len(), 2000 * 1500 * 4);
        assert_eq!(pixels[..4], [0, 0, 0, 255]);
    }
}
