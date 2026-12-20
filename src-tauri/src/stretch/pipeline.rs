//! Raw telescope frames and FITS stacks, stretched for viewing.

use std::io::Cursor;

use image::codecs::jpeg::JpegEncoder;
use processinator::{
    process, read_fits, white_balance_from_stars, Image, PipelineConfig, ShadowRule,
    StretchAlgorithm, WhiteBalanceParams,
};

/// Parameters for the stretch pipeline.
pub struct StretchParams {
    /// Target background level of the stretched image (0 to 1).
    pub bg_percent: f64,
    /// How many sigmas below the background the shadows are clipped.
    pub sigma: f64,
    pub gradient_removal: bool,
    /// Detect dark stacking edges and keep them out of the statistics.
    pub autocrop: bool,
}

impl Default for StretchParams {
    fn default() -> Self {
        Self {
            bg_percent: 0.15,
            sigma: 3.0,
            gradient_removal: true,
            autocrop: true,
        }
    }
}

/// Red and blue gains for a raw Seestar frame in which no stars can be
/// measured. Read off one S30 frame of M 31, not a calibration.
const SEESTAR_FALLBACK_GAINS: (f64, f64) = (1.3, 2.2);

/// A frame from the telescope's imaging port, as linear planes.
pub struct RawFrame {
    /// One plane (mono) or three (R, G, B), each sample 0 to 1 by the bit
    /// depth alone: nothing is stretched or subtracted.
    pub image: Image,
    /// Straight off the sensor (a Bayer mosaic): the telescope has not
    /// colour-balanced it, so green dominates until it is balanced here.
    pub raw_sensor: bool,
}

/// Read a raw frame. The format is told from the length of the data:
/// - `w*h*6` → uint16 LE interleaved RGB
/// - `w*h*2` → uint16 LE Bayer GRBG, each 2×2 cell becoming one pixel (half
///   the width and height)
/// - `w*h*3` or more → uint8 interleaved RGB
/// - anything shorter → uint8 mono, padded with black
pub fn decode_raw_frame(data: &[u8], width: u32, height: u32) -> Result<RawFrame, String> {
    let w = width as usize;
    let h = height as usize;
    let pixels = w * h;
    if pixels == 0 {
        return Err(format!("A {width}x{height} frame has no pixels"));
    }
    let u16_at = |i: usize| u16::from_le_bytes([data[i], data[i + 1]]) as f64;

    let (image, raw_sensor) = match data.len() {
        n if n == pixels * 6 => {
            let mut r = Vec::with_capacity(pixels);
            let mut g = Vec::with_capacity(pixels);
            let mut b = Vec::with_capacity(pixels);
            for i in 0..pixels {
                let base = i * 6;
                r.push(u16_at(base) / 65535.0);
                g.push(u16_at(base + 2) / 65535.0);
                b.push(u16_at(base + 4) / 65535.0);
            }
            (Image::new_rgb(w, h, [r, g, b]), false)
        }
        n if n == pixels * 2 => {
            // Pattern: (even row, even col)=G  (even row, odd col)=R
            //          (odd  row, even col)=B  (odd  row, odd col)=G
            let ow = w / 2;
            let oh = h / 2;
            if ow == 0 || oh == 0 {
                return Err(format!("A {width}x{height} Bayer frame is too small"));
            }
            let mut r = Vec::with_capacity(ow * oh);
            let mut g = Vec::with_capacity(ow * oh);
            let mut b = Vec::with_capacity(ow * oh);
            for row in 0..oh {
                for col in 0..ow {
                    let sr = row * 2;
                    let sc = col * 2;
                    let g0 = u16_at((sr * w + sc) * 2);
                    let rv = u16_at((sr * w + sc + 1) * 2);
                    let bv = u16_at(((sr + 1) * w + sc) * 2);
                    let g1 = u16_at(((sr + 1) * w + sc + 1) * 2);
                    r.push(rv / 65535.0);
                    g.push((g0 + g1) / 2.0 / 65535.0);
                    b.push(bv / 65535.0);
                }
            }
            (Image::new_rgb(ow, oh, [r, g, b]), true)
        }
        n if n >= pixels * 3 => {
            let mut r = Vec::with_capacity(pixels);
            let mut g = Vec::with_capacity(pixels);
            let mut b = Vec::with_capacity(pixels);
            for i in 0..pixels {
                r.push(data[i * 3] as f64 / 255.0);
                g.push(data[i * 3 + 1] as f64 / 255.0);
                b.push(data[i * 3 + 2] as f64 / 255.0);
            }
            (Image::new_rgb(w, h, [r, g, b]), false)
        }
        n => {
            let mut plane: Vec<f64> = data[..pixels.min(n)]
                .iter()
                .map(|&v| v as f64 / 255.0)
                .collect();
            plane.resize(pixels, 0.0);
            (Image::new_mono(w, h, plane), false)
        }
    };
    Ok(RawFrame { image, raw_sensor })
}

/// How an image is processed for viewing: no denoising and no colour
/// cosmetics, one MTF curve for all channels.
fn view_config(params: &StretchParams, raw_sensor: bool) -> PipelineConfig {
    PipelineConfig {
        autocrop: params.autocrop,
        gradient_removal: params.gradient_removal,
        gradient_order: 2,
        stretch: StretchAlgorithm::Mtf {
            bg_percent: params.bg_percent,
            sigma: params.sigma,
            linked: true,
        },
        // A raw sensor frame has been colour-balanced just before this, and
        // must keep that balance: one range for all three channels, and the
        // noisiest channel (not green, the mean of two photosites) decides
        // where the shadows are clipped. Clipping a noisy channel closer to
        // its median than the others would tint the background.
        linked_normalization: raw_sensor,
        shadow_rule: if raw_sensor {
            ShadowRule::Noisiest
        } else {
            ShadowRule::Quietest
        },
        denoise: false,
        // A frame the telescope balanced still has a sky that is not quite
        // grey. Levelling the three backgrounds (by an offset, which leaves
        // the colour of the stars alone) makes it so. A raw sensor frame was
        // levelled by the white balance.
        color_calibration: !raw_sensor,
        contrast: 1.0,
        star_reduction: false,
        green_removal: 0.0,
        saturation: 1.0,
        ..Default::default()
    }
}

/// A stretched image as 8-bit interleaved RGB; mono is repeated in all three.
fn to_rgb8(image: &Image) -> Vec<u8> {
    let n = image.pixels_per_channel();
    let to_u8 = |v: f64| (v * 255.0).clamp(0.0, 255.0) as u8;
    let (r, g, b) = if image.is_color() {
        (image.channel(0), image.channel(1), image.channel(2))
    } else {
        (image.channel(0), image.channel(0), image.channel(0))
    };
    let mut rgb = Vec::with_capacity(n * 3);
    for i in 0..n {
        rgb.extend_from_slice(&[to_u8(r[i]), to_u8(g[i]), to_u8(b[i])]);
    }
    rgb
}

/// Stretch raw frame data (any format [`decode_raw_frame`] reads) and
/// encode it as a JPEG.
pub fn stretch_raw_frame(
    data: &[u8],
    width: u32,
    height: u32,
    _is_color: bool,
    params: &StretchParams,
) -> Result<Vec<u8>, String> {
    let (out_w, out_h, rgb) = stretch_raw_frame_rgb(data, width, height, params)?;
    let img =
        image::RgbImage::from_raw(out_w, out_h, rgb).ok_or("Failed to create image buffer")?;

    let mut jpeg_buf = Cursor::new(Vec::new());
    let encoder = JpegEncoder::new_with_quality(&mut jpeg_buf, 85);
    img.write_with_encoder(encoder)
        .map_err(|e| format!("Failed to encode JPEG: {e}"))?;

    Ok(jpeg_buf.into_inner())
}

/// Stretch raw frame data to 8-bit interleaved RGB. Returns
/// `(width, height, rgb)`; a Bayer frame comes out at half resolution.
pub fn stretch_raw_frame_rgb(
    data: &[u8],
    width: u32,
    height: u32,
    params: &StretchParams,
) -> Result<(u32, u32, Vec<u8>), String> {
    let RawFrame {
        mut image,
        raw_sensor,
    } = decode_raw_frame(data, width, height)?;

    if raw_sensor {
        white_balance_from_stars(
            &mut image,
            &WhiteBalanceParams {
                fallback_gains: SEESTAR_FALLBACK_GAINS,
                ..Default::default()
            },
        );
    }

    let stretched = process(image, &view_config(params, raw_sensor));
    Ok((
        stretched.width() as u32,
        stretched.height() as u32,
        to_rgb8(&stretched),
    ))
}

/// Process a FITS file: read → stretch → save as PNG, or as JPEG for any
/// other extension. Returns the output path on success.
pub fn process_fits_file(
    fits_path: &std::path::Path,
    output_path: &std::path::Path,
    params: &StretchParams,
) -> Result<String, String> {
    let image = read_fits(fits_path).map_err(|e| format!("Failed to read FITS: {e}"))?;
    let stretched = process(image, &view_config(params, false));
    let img = image::RgbImage::from_raw(
        stretched.width() as u32,
        stretched.height() as u32,
        to_rgb8(&stretched),
    )
    .ok_or("Failed to create image buffer")?;

    let ext = output_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("jpg")
        .to_lowercase();

    match ext.as_str() {
        "png" => {
            img.save(output_path)
                .map_err(|e| format!("Failed to save PNG: {e}"))?;
        }
        _ => {
            let file = std::fs::File::create(output_path)
                .map_err(|e| format!("Failed to create output file: {e}"))?;
            let mut writer = std::io::BufWriter::new(file);
            let encoder = JpegEncoder::new_with_quality(&mut writer, 90);
            img.write_with_encoder(encoder)
                .map_err(|e| format!("Failed to encode JPEG: {e}"))?;
        }
    }

    Ok(output_path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: usize = 64;
    const H: usize = 48;

    /// A deterministic noisy sky with a few bright stars, as 16-bit samples:
    /// `sample(x, y, channel)`.
    fn sky(x: usize, y: usize, c: usize) -> u16 {
        // a cheap hash for noise, the same on every run
        let mut s = (x as u32).wrapping_mul(73856093)
            ^ (y as u32).wrapping_mul(19349663)
            ^ (c as u32).wrapping_mul(83492791);
        s ^= s >> 13;
        s = s.wrapping_mul(0x5bd1e995);
        s ^= s >> 15;
        let noise = (s % 400) as u16;
        let star = [(10, 10), (40, 30), (55, 8), (20, 40)]
            .iter()
            .any(|&(sx, sy)| x.abs_diff(sx) <= 1 && y.abs_diff(sy) <= 1);
        2000 + noise + if star { 40000 } else { 0 }
    }

    /// The same sky in eight bits: the noise spans 32 levels.
    fn sky8(x: usize, y: usize, c: usize) -> u8 {
        let v = sky(x, y, c);
        if v > 30000 {
            230
        } else {
            (20 + (v - 2000) / 13) as u8
        }
    }

    fn rgb16() -> Vec<u8> {
        let mut data = Vec::new();
        for y in 0..H {
            for x in 0..W {
                for c in 0..3 {
                    data.extend_from_slice(&sky(x, y, c).to_le_bytes());
                }
            }
        }
        data
    }

    /// A GRBG mosaic of the same sky, red and blue less sensitive than green.
    fn bayer16() -> Vec<u8> {
        let mut data = Vec::new();
        for y in 0..H {
            for x in 0..W {
                let v = match (y % 2, x % 2) {
                    (0, 0) | (1, 1) => sky(x / 2, y / 2, 1) as f64,
                    (0, 1) => sky(x / 2, y / 2, 0) as f64 / 1.3,
                    _ => sky(x / 2, y / 2, 2) as f64 / 2.2,
                };
                data.extend_from_slice(&(v as u16).to_le_bytes());
            }
        }
        data
    }

    fn live() -> StretchParams {
        StretchParams {
            gradient_removal: false,
            autocrop: false,
            ..Default::default()
        }
    }

    #[test]
    fn each_raw_format_is_told_from_its_length() {
        let (w, h) = (W as u32, H as u32);

        let frame = decode_raw_frame(&rgb16(), w, h).unwrap();
        assert_eq!((frame.image.width(), frame.image.height()), (W, H));
        assert_eq!(frame.image.num_channels(), 3);
        assert!(!frame.raw_sensor);

        let frame = decode_raw_frame(&bayer16(), w, h).unwrap();
        assert_eq!((frame.image.width(), frame.image.height()), (W / 2, H / 2));
        assert_eq!(frame.image.num_channels(), 3);
        assert!(frame.raw_sensor);

        let frame = decode_raw_frame(&vec![7u8; W * H * 3], w, h).unwrap();
        assert_eq!(frame.image.num_channels(), 3);
        assert!(!frame.raw_sensor);

        let frame = decode_raw_frame(&vec![7u8; W * H], w, h).unwrap();
        assert_eq!(frame.image.num_channels(), 1);
        // a short mono frame is padded with black, not refused
        let frame = decode_raw_frame(&vec![255u8; W * H - 10], w, h).unwrap();
        assert_eq!(frame.image.channel(0)[W * H - 11], 1.0);
        assert_eq!(frame.image.channel(0)[W * H - 1], 0.0);

        assert!(decode_raw_frame(&[], 0, 10).is_err());
    }

    #[test]
    fn decoding_is_linear_in_the_sample_and_nothing_more() {
        let mut data = vec![0u8; 2 * 2 * 6];
        // pixel (1, 0): R = 65535, G = 32768, B = 0
        data[6..12].copy_from_slice(&[0xff, 0xff, 0x00, 0x80, 0x00, 0x00]);
        let frame = decode_raw_frame(&data, 2, 2).unwrap();
        assert_eq!(frame.image.get(1, 0, 0), 1.0);
        assert!((frame.image.get(1, 0, 1) - 32768.0 / 65535.0).abs() < 1e-12);
        assert_eq!(frame.image.get(1, 0, 2), 0.0);
        assert_eq!(frame.image.get(0, 0, 0), 0.0);

        // 8-bit: 51 is a fifth
        let frame = decode_raw_frame(&[51u8, 102, 255, 0, 0, 0], 2, 1).unwrap();
        assert!((frame.image.get(0, 0, 0) - 0.2).abs() < 1e-12);
        assert!((frame.image.get(0, 0, 1) - 0.4).abs() < 1e-12);
        assert_eq!(frame.image.get(0, 0, 2), 1.0);
    }

    #[test]
    fn a_bayer_cell_becomes_one_pixel_with_its_greens_averaged() {
        // one 2x2 cell: G R / B G
        let mut data = Vec::new();
        for v in [1000u16, 3000, 500, 2000] {
            data.extend_from_slice(&v.to_le_bytes());
        }
        let frame = decode_raw_frame(&data, 2, 2).unwrap();
        assert_eq!((frame.image.width(), frame.image.height()), (1, 1));
        assert!((frame.image.get(0, 0, 0) - 3000.0 / 65535.0).abs() < 1e-12);
        assert!((frame.image.get(0, 0, 1) - 1500.0 / 65535.0).abs() < 1e-12);
        assert!((frame.image.get(0, 0, 2) - 500.0 / 65535.0).abs() < 1e-12);
    }

    /// The mean of each channel over the frame, 0 to 255.
    fn means(rgb: &[u8]) -> [f64; 3] {
        let n = (rgb.len() / 3) as f64;
        let mut sums = [0.0; 3];
        for px in rgb.as_chunks::<3>().0 {
            for c in 0..3 {
                sums[c] += px[c] as f64;
            }
        }
        sums.map(|s| s / n)
    }

    #[test]
    fn each_raw_format_stretches_to_a_dark_sky_with_bright_stars() {
        let (w, h) = (W as u32, H as u32);
        let rgb8: Vec<u8> = (0..W * H * 3)
            .map(|i| sky8(i / 3 % W, i / 3 / W, i % 3))
            .collect();
        let mono8: Vec<u8> = (0..W * H).map(|i| sky8(i % W, i / W, 1)).collect();

        for (name, data, out) in [
            ("rgb16", rgb16(), (w, h)),
            ("bayer16", bayer16(), (w / 2, h / 2)),
            ("rgb8", rgb8, (w, h)),
            ("mono8", mono8, (w, h)),
        ] {
            let (ow, oh, rgb) = stretch_raw_frame_rgb(&data, w, h, &live()).unwrap();
            assert_eq!((ow, oh), out, "{name}");
            assert_eq!(rgb.len(), (ow * oh * 3) as usize, "{name}");

            // The sky is dark and not black, and something is bright
            let m = means(&rgb);
            for (c, mean) in m.iter().enumerate() {
                assert!(
                    (5.0..120.0).contains(mean),
                    "{name} channel {c} mean {mean}"
                );
            }
            assert!(rgb.iter().any(|&v| v > 220), "{name}: nothing bright");

            // and it encodes
            let jpeg = stretch_raw_frame(&data, w, h, true, &live()).unwrap();
            assert_eq!(&jpeg[..2], &[0xff, 0xd8], "{name}");
        }
    }

    #[test]
    fn a_raw_sensor_frame_comes_out_without_a_green_cast() {
        let (w, h) = (W as u32, H as u32);
        let (_, _, rgb) = stretch_raw_frame_rgb(&bayer16(), w, h, &live()).unwrap();
        let m = means(&rgb);
        // The mosaic was made with red at 1/1.3 and blue at 1/2.2 of green.
        // Unbalanced, green's mean would be far above the others.
        let spread =
            m.iter().cloned().fold(0.0, f64::max) - m.iter().cloned().fold(255.0, f64::min);
        assert!(spread < 12.0, "channel means {m:?}");
    }

    #[test]
    fn the_sky_comes_out_at_the_level_asked_for() {
        // bg_percent is where the background lands: 15% of 255 is 38
        let (_, _, rgb) = stretch_raw_frame_rgb(&rgb16(), W as u32, H as u32, &live()).unwrap();
        for c in 0..3 {
            let mut channel: Vec<u8> = rgb.as_chunks::<3>().0.iter().map(|p| p[c]).collect();
            channel.sort_unstable();
            let median = channel[channel.len() / 2];
            assert!((30..=46).contains(&median), "channel {c} median {median}");
        }
    }

    #[test]
    fn a_mono_frame_is_grey() {
        let mono8: Vec<u8> = (0..W * H).map(|i| sky8(i % W, i / W, 1)).collect();
        let (_, _, rgb) = stretch_raw_frame_rgb(&mono8, W as u32, H as u32, &live()).unwrap();
        assert!(rgb
            .as_chunks::<3>()
            .0
            .iter()
            .all(|p| p[0] == p[1] && p[1] == p[2]));
    }
}
