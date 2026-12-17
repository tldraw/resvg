// Copyright 2018 the Resvg Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

pub fn render(
    image: &usvg::Image,
    transform: tiny_skia::Transform,
    pixmap: &mut tiny_skia::PixmapMut,
) {
    if !image.is_visible() {
        return;
    }

    render_inner(image.kind(), transform, image.rendering_mode(), pixmap);
}

pub fn render_inner(
    image_kind: &usvg::ImageKind,
    transform: tiny_skia::Transform,
    #[allow(unused_variables)] rendering_mode: usvg::ImageRendering,
    pixmap: &mut tiny_skia::PixmapMut,
) {
    match image_kind {
        usvg::ImageKind::SVG(tree) => {
            render_vector(tree, transform, pixmap);
        }
        #[cfg(feature = "raster-images")]
        _ => {
            raster_images::render_raster(image_kind, transform, rendering_mode, pixmap);
        }
        #[cfg(not(feature = "raster-images"))]
        _ => {
            log::warn!("Images decoding was disabled by a build feature.");
        }
    }
}

fn render_vector(
    tree: &usvg::Tree,
    transform: tiny_skia::Transform,
    pixmap: &mut tiny_skia::PixmapMut,
) -> Option<()> {
    let mut sub_pixmap = tiny_skia::Pixmap::new(pixmap.width(), pixmap.height()).unwrap();
    crate::render(tree, transform, &mut sub_pixmap.as_mut());
    pixmap.draw_pixmap(
        0,
        0,
        sub_pixmap.as_ref(),
        &tiny_skia::PixmapPaint::default(),
        tiny_skia::Transform::default(),
        None,
    );

    Some(())
}

#[cfg(feature = "raster-images")]
pub(crate) mod raster_images {
    use crate::OptionLog;
    use std::io::Cursor;
    use usvg::ImageRendering;

    /// A raster image's pixels, or a GIF's or WebP's first frame's; none for an SVG, or an image
    /// that can't be read. A JPEG is turned as its EXIF says.
    pub fn decode_raster(image: &usvg::ImageKind) -> Option<tiny_skia::Pixmap> {
        match image {
            usvg::ImageKind::SVG(_) => None,
            usvg::ImageKind::JPEG(data) => {
                let pixmap =
                    decode_jpeg(data).log_none(|| log::warn!("Failed to decode a JPEG image."))?;
                turn(pixmap, image.orientation())
            }
            usvg::ImageKind::PNG(data) => {
                decode_png(data).log_none(|| log::warn!("Failed to decode a PNG image."))
            }
            usvg::ImageKind::GIF(data) => {
                decode_gif(data).log_none(|| log::warn!("Failed to decode a GIF image."))
            }
            usvg::ImageKind::WEBP(data) => {
                decode_webp(data).log_none(|| log::warn!("Failed to decode a WebP image."))
            }
        }
    }

    fn decode_png(data: &[u8]) -> Option<tiny_skia::Pixmap> {
        tiny_skia::Pixmap::decode_png(data).ok()
    }

    fn decode_jpeg(data: &[u8]) -> Option<tiny_skia::Pixmap> {
        use zune_jpeg::zune_core::colorspace::ColorSpace;
        use zune_jpeg::zune_core::options::DecoderOptions;

        let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
        let mut decoder = zune_jpeg::JpegDecoder::new_with_options(Cursor::new(data), options);
        decoder.decode_headers().ok()?;
        // A JPEG stored as RGB rather than YCbCr (an Adobe marker with no colour transform, as
        // some phones write them): zune-jpeg can't give RGBA for one, so take its RGB and add
        // the alpha. The same for CMYK and YCCK: as RGBA, zune-jpeg 0.5.15 converts only the first
        // three quarters of each row (fixed in 0.5.16).
        let through_rgb = matches!(
            decoder.input_colorspace()?,
            ColorSpace::RGB | ColorSpace::CMYK | ColorSpace::YCCK
        );
        if through_rgb {
            // A decoder of its own: zune-jpeg picks how to convert YCCK by the output colours it's
            // given before it reads the headers.
            let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
            decoder = zune_jpeg::JpegDecoder::new_with_options(Cursor::new(data), options);
        }

        let img_data = {
            let data = decoder.decode().ok()?;
            match decoder.output_colorspace()? {
                ColorSpace::RGBA => data,
                ColorSpace::RGB if through_rgb => data
                    .chunks_exact(3)
                    .flat_map(|p| [p[0], p[1], p[2], 255])
                    .collect(),
                _ => return None,
            }
        };

        let info = decoder.info()?;

        let size = tiny_skia::IntSize::from_wh(info.width as u32, info.height as u32)?;
        tiny_skia::Pixmap::from_vec(img_data, size)
    }

    /// The pixels turned and flipped as an EXIF orientation says (`usvg::ImageKind::orientation`).
    fn turn(pixmap: tiny_skia::Pixmap, orientation: u8) -> Option<tiny_skia::Pixmap> {
        if !(2..=8).contains(&orientation) {
            return Some(pixmap);
        }
        let (w, h) = (pixmap.width() as usize, pixmap.height() as usize);
        let (out_w, out_h) = if orientation >= 5 { (h, w) } else { (w, h) };
        let mut out = tiny_skia::Pixmap::new(out_w as u32, out_h as u32)?;
        let pixels = pixmap.pixels();
        for (i, pixel) in out.pixels_mut().iter_mut().enumerate() {
            let (x, y) = (i % out_w, i / out_w);
            let (from_x, from_y) = match orientation {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (y, h - 1 - x),
                7 => (w - 1 - y, h - 1 - x),
                _ => (w - 1 - y, x),
            };
            *pixel = pixels[from_y * w + from_x];
        }
        Some(out)
    }

    fn decode_gif(data: &[u8]) -> Option<tiny_skia::Pixmap> {
        let mut decoder = gif::DecodeOptions::new();
        decoder.set_color_output(gif::ColorOutput::RGBA);
        let mut decoder = decoder.read_info(data).ok()?;
        let first_frame = decoder.read_next_frame().ok()??;

        let size = tiny_skia::IntSize::from_wh(
            u32::from(first_frame.width),
            u32::from(first_frame.height),
        )?;

        let (w, h) = size.dimensions();
        let mut pixmap = tiny_skia::Pixmap::new(w, h)?;
        rgba_to_pixmap(&first_frame.buffer, &mut pixmap);
        Some(pixmap)
    }

    fn decode_webp(data: &[u8]) -> Option<tiny_skia::Pixmap> {
        let mut decoder = image_webp::WebPDecoder::new(std::io::Cursor::new(data)).ok()?;
        let mut first_frame = vec![0; decoder.output_buffer_size()?];
        decoder.read_image(&mut first_frame).ok()?;

        let (w, h) = decoder.dimensions();
        let mut pixmap = tiny_skia::Pixmap::new(w, h)?;

        if decoder.has_alpha() {
            rgba_to_pixmap(&first_frame, &mut pixmap);
        } else {
            rgb_to_pixmap(&first_frame, &mut pixmap);
        }

        Some(pixmap)
    }

    fn rgb_to_pixmap(data: &[u8], pixmap: &mut tiny_skia::Pixmap) {
        use rgb::FromSlice;

        let mut i = 0;
        let dst = pixmap.data_mut();
        for p in data.as_rgb() {
            dst[i + 0] = p.r;
            dst[i + 1] = p.g;
            dst[i + 2] = p.b;
            dst[i + 3] = 255;

            i += tiny_skia::BYTES_PER_PIXEL;
        }
    }

    fn rgba_to_pixmap(data: &[u8], pixmap: &mut tiny_skia::Pixmap) {
        use rgb::FromSlice;

        let mut i = 0;
        let dst = pixmap.data_mut();
        for p in data.as_rgba() {
            let a = p.a as f64 / 255.0;
            dst[i + 0] = (p.r as f64 * a + 0.5) as u8;
            dst[i + 1] = (p.g as f64 * a + 0.5) as u8;
            dst[i + 2] = (p.b as f64 * a + 0.5) as u8;
            dst[i + 3] = p.a;

            i += tiny_skia::BYTES_PER_PIXEL;
        }
    }

    pub(crate) fn render_raster(
        image: &usvg::ImageKind,
        transform: tiny_skia::Transform,
        rendering_mode: usvg::ImageRendering,
        pixmap: &mut tiny_skia::PixmapMut,
    ) -> Option<()> {
        let raster = decode_raster(image)?;

        let rect = tiny_skia::Size::from_wh(raster.width() as f32, raster.height() as f32)?
            .to_rect(0.0, 0.0)?;

        let quality = match rendering_mode {
            ImageRendering::OptimizeQuality => tiny_skia::FilterQuality::Bicubic,
            ImageRendering::OptimizeSpeed => tiny_skia::FilterQuality::Nearest,
            ImageRendering::Smooth => tiny_skia::FilterQuality::Bilinear,
            ImageRendering::HighQuality => tiny_skia::FilterQuality::Bicubic,
            ImageRendering::CrispEdges => tiny_skia::FilterQuality::Nearest,
            ImageRendering::Pixelated => tiny_skia::FilterQuality::Nearest,
        };

        let pattern = tiny_skia::Pattern::new(
            raster.as_ref(),
            tiny_skia::SpreadMode::Pad,
            quality,
            1.0,
            tiny_skia::Transform::default(),
        );
        let mut paint = tiny_skia::Paint::default();
        paint.shader = pattern;

        pixmap.fill_rect(rect, &paint, transform, None);

        Some(())
    }

    #[cfg(test)]
    mod tests {
        /// A JPEG stored as RGB rather than YCbCr draws: a 40×20 red image.
        #[test]
        fn jpeg_stored_as_rgb_draws() {
            let data = include_bytes!("../tests/resources/image-rgb.jpg");
            let pixmap = super::decode_jpeg(data).expect("decoded");
            assert_eq!((pixmap.width(), pixmap.height()), (40, 20));
            let p = pixmap.pixel(20, 10).unwrap();
            assert!(
                p.red() > 240 && p.green() < 16 && p.blue() < 16 && p.alpha() == 255,
                "{p:?}"
            );
        }

        /// The colour in each corner, by name: top left, top right, bottom left, bottom right.
        fn corners(pixmap: &tiny_skia::Pixmap) -> [&'static str; 4] {
            let (right, bottom) = (pixmap.width() - 6, pixmap.height() - 6);
            [(5, 5), (right, 5), (5, bottom), (right, bottom)].map(|(x, y)| {
                let p = pixmap.pixel(x, y).unwrap();
                assert_eq!(p.alpha(), 255);
                match (p.red() > 140, p.green() > 120, p.blue() > 110) {
                    (true, false, false) => "red",
                    (false, true, false) => "green",
                    (false, false, true) => "blue",
                    (true, true, false) => "yellow",
                    _ => panic!("{p:?}"),
                }
            })
        }

        /// Red, green, blue and yellow corners, in a JPEG stored as CMYK and one stored as YCCK.
        #[test]
        fn cmyk_jpegs_draw_to_the_end_of_each_row() {
            for data in [
                &include_bytes!("../tests/resources/image-cmyk.jpg")[..],
                include_bytes!("../tests/resources/image-ycck.jpg"),
            ] {
                let pixmap = super::decode_jpeg(data).expect("decoded");
                assert_eq!((pixmap.width(), pixmap.height()), (60, 40));
                assert_eq!(corners(&pixmap), ["red", "green", "blue", "yellow"]);
            }
        }

        /// The same picture with each EXIF orientation. The file is the one for 6; the others
        /// change its orientation's byte.
        #[test]
        fn a_jpeg_is_turned_as_its_exif_says() {
            let file = include_bytes!("../tests/resources/image-exif-6.jpg");
            let orientation = 2 + 4 + 6 + 8 + 2 + 9;
            assert_eq!(file[orientation], 6);
            let drawn = |value: u8| {
                let mut data = file.to_vec();
                data[orientation] = value;
                let image = usvg::ImageKind::JPEG(std::sync::Arc::new(data));
                let pixmap = super::decode_raster(&image).expect("decoded");
                ((pixmap.width(), pixmap.height()), corners(&pixmap))
            };
            let (wide, tall) = ((60, 40), (40, 60));
            let [r, g, b, y] = ["red", "green", "blue", "yellow"];
            assert_eq!(drawn(1), (wide, [r, g, b, y]));
            assert_eq!(drawn(2), (wide, [g, r, y, b]));
            assert_eq!(drawn(3), (wide, [y, b, g, r]));
            assert_eq!(drawn(4), (wide, [b, y, r, g]));
            assert_eq!(drawn(5), (tall, [r, b, g, y]));
            assert_eq!(drawn(6), (tall, [b, r, y, g]));
            assert_eq!(drawn(7), (tall, [y, g, b, r]));
            assert_eq!(drawn(8), (tall, [g, y, r, b]));
            // Not an orientation: drawn as it is.
            assert_eq!(drawn(9), (wide, [r, g, b, y]));
        }
    }
}
