use std::io::Cursor;
use std::num::NonZeroUsize;
use std::sync::Mutex;

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder};
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{DynamicImage, ExtendedColorType, ImageDecoder, ImageEncoder, ImageFormat, ImageReader, Limits};
use lru::LruCache;
use nuvio_core::AppError;

pub const MAX_PALETTE_PIXELS: usize = 112 * 112;
pub const PALETTE_CACHE_CAPACITY: usize = 256;
pub const MAX_DECODE_DIMENSION: u32 = 8192;
pub const MAX_DECODE_ALLOC_BYTES: u64 = 64 * 1024 * 1024;
pub const MIN_RESIZE_WIDTH: u32 = 64;
pub const MAX_RESIZE_WIDTH: u32 = 1920;
pub const MAX_RESIZE_DECODE_ALLOC_BYTES: u64 = 160 * 1024 * 1024;
const MEDIAN_CUT_BUCKETS: usize = 16;

/// Strictly sniffs binary magic bytes and accepts ONLY safe raster image types
/// (`image/png`, `image/jpeg`, `image/webp`, `image/gif`). Explicitly rejects
/// SVG, HTML, XML, and unknown payloads.
pub fn sniff_safe_image_mime(bytes: &[u8]) -> Result<&'static str, AppError> {
    if bytes.len() >= 8 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Ok("image/png");
    }
    if bytes.len() >= 3 && bytes[0..3] == [0xFF, 0xD8, 0xFF] {
        return Ok("image/jpeg");
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Ok("image/webp");
    }
    if bytes.len() >= 6 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return Ok("image/gif");
    }

    let preview = std::str::from_utf8(&bytes[..bytes.len().min(64)])
        .unwrap_or("")
        .trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '\u{feff}')
        .to_ascii_lowercase();
    if preview.starts_with("<svg") || preview.starts_with("<?xml") {
        return Err(AppError::InvalidArgument(
            "rejected unsafe image payload: image/svg+xml is disallowed".into(),
        ));
    }
    if preview.starts_with("<!doctype html")
        || preview.starts_with("<html")
        || preview.starts_with("<script")
    {
        return Err(AppError::InvalidArgument(
            "rejected unsafe image payload: text/html is disallowed".into(),
        ));
    }

    Err(AppError::InvalidArgument(
        "rejected unsupported or unrecognized image format".into(),
    ))
}

fn mime_to_format(mime: &str) -> ImageFormat {
    match mime {
        "image/png" => ImageFormat::Png,
        "image/jpeg" => ImageFormat::Jpeg,
        "image/webp" => ImageFormat::WebP,
        "image/gif" => ImageFormat::Gif,
        _ => unreachable!("sniff_safe_image_mime only returns allowed formats"),
    }
}

fn bucket_channel_range(pixels: &[[u8; 3]]) -> (usize, u8) {
    let mut mins = [255u8; 3];
    let mut maxs = [0u8; 3];
    for p in pixels {
        for c in 0..3 {
            mins[c] = mins[c].min(p[c]);
            maxs[c] = maxs[c].max(p[c]);
        }
    }
    let mut best_ch = 0;
    let mut best_range = maxs[0] - mins[0];
    for c in 1..3 {
        let range = maxs[c] - mins[c];
        if range > best_range {
            best_range = range;
            best_ch = c;
        }
    }
    (best_ch, best_range)
}

fn dominant_median_cut_rgb(pixels: Vec<[u8; 3]>) -> [u8; 3] {
    let mut buckets: Vec<Vec<[u8; 3]>> = vec![pixels];

    while buckets.len() < MEDIAN_CUT_BUCKETS {
        let mut best_idx = None;
        let mut best_ch = 0;
        let mut best_range = 0u8;
        let mut best_len = 0usize;

        for (idx, bucket) in buckets.iter().enumerate() {
            if bucket.len() < 2 {
                continue;
            }
            let (ch, range) = bucket_channel_range(bucket);
            if range == 0 {
                continue;
            }
            if range > best_range || (range == best_range && bucket.len() > best_len) {
                best_idx = Some(idx);
                best_ch = ch;
                best_range = range;
                best_len = bucket.len();
            }
        }

        let Some(idx) = best_idx else {
            break;
        };
        let mut bucket = buckets.swap_remove(idx);
        bucket.sort_unstable_by_key(|p| (p[best_ch], p[0], p[1], p[2]));
        let mid = bucket.len() / 2;
        let right = bucket.split_off(mid);
        buckets.push(bucket);
        buckets.push(right);
    }

    let dominant = buckets
        .iter()
        .max_by(|a, b| a.len().cmp(&b.len()).then_with(|| b[0].cmp(&a[0])))
        .expect("at least one non-empty bucket");

    let count = dominant.len() as u64;
    let (mut sr, mut sg, mut sb) = (0u64, 0u64, 0u64);
    for p in dominant {
        sr += u64::from(p[0]);
        sg += u64::from(p[1]);
        sb += u64::from(p[2]);
    }
    [
        ((sr + count / 2) / count) as u8,
        ((sg + count / 2) / count) as u8,
        ((sb + count / 2) / count) as u8,
    ]
}

/// Sniffs magic bytes, downscales to `<= max_width` (capped to `[MIN_RESIZE_WIDTH, MAX_RESIZE_WIDTH]`,
/// max height `2 * max_width`), and optionally applies fast Gaussian blur + 1.12x Rec.709 saturation
/// boost encoded as lossless PNG to avoid chroma-subsampled gradient banding when scaled up.
pub fn downscale_image_for_width(
    bytes: &[u8],
    max_width: u32,
    blur_sigma: Option<f32>,
) -> Result<(Vec<u8>, &'static str), AppError> {
    let mime = sniff_safe_image_mime(bytes)?;
    if mime == "image/gif" && blur_sigma.is_none() {
        return Ok((bytes.to_vec(), mime));
    }

    let max_w = max_width.clamp(MIN_RESIZE_WIDTH, MAX_RESIZE_WIDTH);
    let max_h = max_w.saturating_mul(2);

    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DECODE_DIMENSION);
    limits.max_image_height = Some(MAX_DECODE_DIMENSION);
    limits.max_alloc = Some(MAX_RESIZE_DECODE_ALLOC_BYTES);

    let mut reader = ImageReader::with_format(Cursor::new(bytes), mime_to_format(mime));
    reader.limits(limits);
    let mut decoder = reader
        .into_decoder()
        .map_err(|e| AppError::InvalidArgument(format!("failed to decode {mime}: {e}")))?;

    let (src_w, src_h) = decoder.dimensions();
    if src_w == 0 || src_h == 0 {
        return Err(AppError::InvalidArgument("image has zero area".into()));
    }
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    if blur_sigma.is_none()
        && orientation == Orientation::NoTransforms
        && src_w <= max_w
        && src_h <= max_h
    {
        return Ok((bytes.to_vec(), mime));
    }

    let mut img = DynamicImage::from_decoder(decoder)
        .map_err(|e| AppError::InvalidArgument(format!("failed to decode {mime}: {e}")))?;
    img.apply_orientation(orientation);
    let has_transparency = match &img {
        DynamicImage::ImageRgba8(buf) => buf.pixels().any(|p| p[3] < 255),
        DynamicImage::ImageLumaA8(buf) => buf.pixels().any(|p| p[1] < 255),
        DynamicImage::ImageRgba16(buf) => buf.pixels().any(|p| p[3] < u16::MAX),
        DynamicImage::ImageLumaA16(buf) => buf.pixels().any(|p| p[1] < u16::MAX),
        DynamicImage::ImageRgba32F(buf) => buf.pixels().any(|p| p[3] < 1.0),
        _ => false,
    };
    if img.width() > max_w || img.height() > max_h {
        if blur_sigma.is_some() || has_transparency {
            img = img.resize(max_w, max_h, FilterType::Triangle);
        } else {
            img = DynamicImage::ImageRgb8(img.into_rgb8()).resize(
                max_w,
                max_h,
                FilterType::CatmullRom,
            );
        }
    }

    if let Some(sigma) = blur_sigma {
        let rgb = img.to_rgb8();
        let mut blurred = image::imageops::fast_blur(&rgb, sigma.clamp(0.5, 24.0));
        for p in blurred.pixels_mut() {
            let (r, g, b) = (f32::from(p[0]), f32::from(p[1]), f32::from(p[2]));
            let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            p[0] = (y + (r - y) * 1.12).round().clamp(0.0, 255.0) as u8;
            p[1] = (y + (g - y) * 1.12).round().clamp(0.0, 255.0) as u8;
            p[2] = (y + (b - y) * 1.12).round().clamp(0.0, 255.0) as u8;
        }
        let mut out = Vec::new();
        PngEncoder::new_with_quality(&mut out, CompressionType::Fast, PngFilterType::Adaptive)
            .write_image(
                blurred.as_raw(),
                blurred.width(),
                blurred.height(),
                ExtendedColorType::Rgb8,
            )
            .map_err(|e| AppError::InvalidArgument(format!("failed to encode blurred PNG: {e}")))?;
        return Ok((out, "image/png"));
    }

    if mime == "image/jpeg" || !has_transparency {
        let rgb = img.to_rgb8();
        let mut out = Vec::new();
        JpegEncoder::new_with_quality(&mut out, 92)
            .encode_image(&rgb)
            .map_err(|e| AppError::InvalidArgument(format!("failed to encode JPEG: {e}")))?;
        return Ok((out, "image/jpeg"));
    }

    let rgba = img.to_rgba8();
    let mut out = Vec::new();
    PngEncoder::new_with_quality(&mut out, CompressionType::Fast, PngFilterType::Adaptive)
        .write_image(
            rgba.as_raw(),
            rgba.width(),
            rgba.height(),
            ExtendedColorType::Rgba8,
        )
        .map_err(|e| AppError::InvalidArgument(format!("failed to encode PNG: {e}")))?;
    Ok((out, "image/png"))
}

/// Sniffs magic bytes, downscales to `<= 12,544 px²` (`~112×112`), and extracts the
/// dominant `#RRGGBB` swatch via deterministic median-cut quantization.
pub fn extract_dominant_rgb(bytes: &[u8]) -> Result<String, AppError> {
    let mime = sniff_safe_image_mime(bytes)?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DECODE_DIMENSION);
    limits.max_image_height = Some(MAX_DECODE_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);

    let mut reader = ImageReader::with_format(Cursor::new(bytes), mime_to_format(mime));
    reader.limits(limits);
    let img = reader
        .decode()
        .map_err(|e| AppError::InvalidArgument(format!("failed to decode {mime}: {e}")))?;

    let w = img.width();
    let h = img.height();
    let area = u64::from(w) * u64::from(h);
    if area == 0 {
        return Err(AppError::InvalidArgument("image has zero area".into()));
    }

    let sampled = if area > MAX_PALETTE_PIXELS as u64 {
        let scale = (MAX_PALETTE_PIXELS as f64 / area as f64).sqrt();
        let nw = ((f64::from(w) * scale).floor() as u32).max(1);
        let nh = ((f64::from(h) * scale).floor() as u32).max(1);
        img.resize_exact(nw, nh, FilterType::Triangle).to_rgba8()
    } else {
        img.to_rgba8()
    };

    let mut opaque = Vec::with_capacity((sampled.width() * sampled.height()) as usize);
    let mut all = Vec::with_capacity((sampled.width() * sampled.height()) as usize);
    for px in sampled.pixels() {
        let rgb = [px[0], px[1], px[2]];
        if px[3] >= 128 {
            opaque.push(rgb);
        }
        all.push(rgb);
    }

    let pixels = if opaque.is_empty() { all } else { opaque };
    let [r, g, b] = dominant_median_cut_rgb(pixels);
    Ok(format!("#{r:02X}{g:02X}{b:02X}"))
}

/// Thread-safe 256-entry LRU cache mapping artwork URL/key to dominant `#RRGGBB`.
pub struct PaletteCache {
    inner: Mutex<LruCache<String, String>>,
}

impl Default for PaletteCache {
    fn default() -> Self {
        Self::new(PALETTE_CACHE_CAPACITY)
    }
}

impl PaletteCache {
    pub fn new(capacity: usize) -> Self {
        let cap = NonZeroUsize::new(capacity.max(1)).expect("capacity >= 1");
        Self {
            inner: Mutex::new(LruCache::new(cap)),
        }
    }

    pub fn get(&self, key: &str) -> Option<String> {
        self.inner
            .lock()
            .ok()
            .and_then(|mut cache| cache.get(key).cloned())
    }

    pub fn insert(&self, key: impl Into<String>, hex: impl Into<String>) {
        if let Ok(mut cache) = self.inner.lock() {
            cache.put(key.into(), hex.into());
        }
    }

    pub fn get_or_extract(&self, key: &str, bytes: &[u8]) -> Result<String, AppError> {
        if let Some(hit) = self.get(key) {
            return Ok(hit);
        }
        let hex = extract_dominant_rgb(bytes)?;
        self.insert(key, hex.clone());
        Ok(hex)
    }

    pub fn len(&self) -> usize {
        self.inner.lock().map(|c| c.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn clear(&self) {
        if let Ok(mut cache) = self.inner.lock() {
            cache.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn encode_png(img: &image::RgbaImage) -> Vec<u8> {
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, ImageFormat::Png).unwrap();
        buf.into_inner()
    }

    #[test]
    fn sniffer_accepts_safe_rasters_and_rejects_svg_html_unknown() {
        let png = encode_png(&image::RgbaImage::from_pixel(1, 1, image::Rgba([1, 2, 3, 255])));
        assert_eq!(sniff_safe_image_mime(&png).unwrap(), "image/png");
        assert_eq!(sniff_safe_image_mime(&[0xFF, 0xD8, 0xFF, 0xE0]).unwrap(), "image/jpeg");
        assert_eq!(
            sniff_safe_image_mime(b"RIFF\x24\x00\x00\x00WEBP").unwrap(),
            "image/webp"
        );
        assert_eq!(sniff_safe_image_mime(b"GIF89a\x01\x00").unwrap(), "image/gif");

        let svg_err = sniff_safe_image_mime(b"  <svg xmlns='http://www.w3.org/2000/svg'></svg>")
            .unwrap_err();
        assert!(svg_err.to_string().contains("svg"));

        let html_err = sniff_safe_image_mime(b"<!DOCTYPE html><html></html>").unwrap_err();
        assert!(html_err.to_string().contains("html"));

        assert!(sniff_safe_image_mime(b"\x00\x01\x02\x03").is_err());
        assert!(extract_dominant_rgb(b"<svg></svg>").is_err());
    }

    #[test]
    fn median_cut_picks_dominant_color_and_downscales_large_images() {
        let mut img = image::RgbaImage::new(200, 200);
        for (x, _y, px) in img.enumerate_pixels_mut() {
            if x < 160 {
                *px = image::Rgba([0x20, 0x80, 0xE0, 255]); // 80% blue
            } else {
                *px = image::Rgba([0xE0, 0x30, 0x20, 255]); // 20% red
            }
        }
        let bytes = encode_png(&img);
        let hex = extract_dominant_rgb(&bytes).unwrap();
        assert_eq!(hex, "#2080E0");
    }

    #[test]
    fn lru_cache_evicts_past_256_entries() {
        let cache = PaletteCache::default();
        for i in 0..256 {
            cache.insert(format!("k{i}"), format!("#{:06X}", i));
        }
        assert_eq!(cache.len(), 256);
        // Touch k0 so k1 becomes least recently used.
        assert_eq!(cache.get("k0").as_deref(), Some("#000000"));
        cache.insert("k256", "#FFFFFF");
        assert_eq!(cache.len(), 256);
        assert!(cache.get("k1").is_none());
        assert_eq!(cache.get("k0").as_deref(), Some("#000000"));
        assert_eq!(cache.get("k256").as_deref(), Some("#FFFFFF"));
    }

    #[test]
    fn rejects_png_exceeding_decode_dimension_limits() {
        // Minimal PNG signature + IHDR claiming 10000x10000 RGBA (rejected by Limits).
        let mut fake = Vec::new();
        fake.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        fake.extend_from_slice(&13u32.to_be_bytes());
        fake.extend_from_slice(b"IHDR");
        fake.extend_from_slice(&10_000u32.to_be_bytes());
        fake.extend_from_slice(&10_000u32.to_be_bytes());
        fake.extend_from_slice(&[8, 6, 0, 0, 0]);
        fake.extend_from_slice(&[0u8; 4]);
        let err = extract_dominant_rgb(&fake).unwrap_err();
        assert!(err.to_string().contains("failed to decode image/png"));
    }

    #[test]
    fn downscale_passthrough_resize_alpha_blur_and_gif() {
        // Small PNG passes through byte-identical without re-encoding.
        let small = encode_png(&image::RgbaImage::from_pixel(120, 80, image::Rgba([40, 80, 120, 255])));
        let (out_small, mime_small) = downscale_image_for_width(&small, 360, None).unwrap();
        assert_eq!(mime_small, "image/png");
        assert_eq!(out_small, small);

        // Large opaque PNG downscales to JPEG at target width.
        let large_opaque = encode_png(&image::RgbaImage::from_pixel(2000, 1000, image::Rgba([10, 120, 200, 255])));
        let (out_jpeg, mime_jpeg) = downscale_image_for_width(&large_opaque, 640, None).unwrap();
        assert_eq!(mime_jpeg, "image/jpeg");
        let decoded_jpeg = image::load_from_memory(&out_jpeg).unwrap();
        assert_eq!((decoded_jpeg.width(), decoded_jpeg.height()), (640, 320));

        // Large transparent RGBA PNG stays PNG and preserves alpha=0.
        let mut alpha_img = image::RgbaImage::from_pixel(1000, 500, image::Rgba([255, 255, 255, 255]));
        for y in 0..500 {
            for x in 0..500 {
                alpha_img.put_pixel(x, y, image::Rgba([0, 0, 0, 0]));
            }
        }
        let alpha_png = encode_png(&alpha_img);
        let (out_alpha, mime_alpha) = downscale_image_for_width(&alpha_png, 360, None).unwrap();
        assert_eq!(mime_alpha, "image/png");
        let decoded_alpha = image::load_from_memory(&out_alpha).unwrap().to_rgba8();
        assert_eq!((decoded_alpha.width(), decoded_alpha.height()), (360, 180));
        assert_eq!(decoded_alpha.get_pixel(10, 10)[3], 0);

        // Pre-blurred output encodes as lossless PNG <= 160px wide.
        let (out_blur, mime_blur) = downscale_image_for_width(&large_opaque, 160, Some(6.0)).unwrap();
        assert_eq!(mime_blur, "image/png");
        let decoded_blur = image::load_from_memory(&out_blur).unwrap();
        assert!(decoded_blur.width() <= 160);

        // Unblurred GIF passes through untouched.
        let gif_bytes = b"GIF89a\x01\x00\x01\x00\x00\x00\x00;".to_vec();
        let (out_gif, mime_gif) = downscale_image_for_width(&gif_bytes, 160, None).unwrap();
        assert_eq!(mime_gif, "image/gif");
        assert_eq!(out_gif, gif_bytes);

        // Retina 1920 hero tier downscales 2400x1350 -> 1920x1080 JPEG.
        let retina = encode_png(&image::RgbaImage::from_pixel(2400, 1350, image::Rgba([20, 60, 100, 255])));
        let (out_1920, mime_1920) = downscale_image_for_width(&retina, 1920, None).unwrap();
        assert_eq!(mime_1920, "image/jpeg");
        let decoded_1920 = image::load_from_memory(&out_1920).unwrap();
        assert_eq!((decoded_1920.width(), decoded_1920.height()), (1920, 1080));

        // TMDB w500 poster passes through byte-identical without re-encoding at max_width=500.
        let poster_500 = encode_png(&image::RgbaImage::from_pixel(500, 750, image::Rgba([30, 90, 150, 255])));
        let (out_500, mime_500) = downscale_image_for_width(&poster_500, 500, None).unwrap();
        assert_eq!(mime_500, "image/png");
        assert_eq!(out_500, poster_500);

        // Hero tier cap clamps requests above MAX_RESIZE_WIDTH (e.g. 2880) down to 1920x1080 JPEG.
        let retina_hi = encode_png(&image::RgbaImage::from_pixel(3200, 1800, image::Rgba([40, 80, 140, 255])));
        let (out_capped, mime_capped) = downscale_image_for_width(&retina_hi, 2880, None).unwrap();
        assert_eq!(mime_capped, "image/jpeg");
        let decoded_capped = image::load_from_memory(&out_capped).unwrap();
        assert_eq!((decoded_capped.width(), decoded_capped.height()), (1920, 1080));

        // Zero-dimension and over-limit PNGs (valid IEEE CRC-32 + IEND) are rejected cleanly.
        let png_crc = |chunk_type: &[u8; 4], data: &[u8]| -> u32 {
            let mut crc = 0xFFFF_FFFFu32;
            for &b in chunk_type.iter().chain(data.iter()) {
                crc ^= u32::from(b);
                for _ in 0..8 {
                    crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
                }
            }
            !crc
        };
        let build_hdr_png = |w: u32, h: u32| -> Vec<u8> {
            let mut ihdr = Vec::with_capacity(13);
            ihdr.extend_from_slice(&w.to_be_bytes());
            ihdr.extend_from_slice(&h.to_be_bytes());
            ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
            let mut out = Vec::new();
            out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
            out.extend_from_slice(&(ihdr.len() as u32).to_be_bytes());
            out.extend_from_slice(b"IHDR");
            out.extend_from_slice(&ihdr);
            out.extend_from_slice(&png_crc(b"IHDR", &ihdr).to_be_bytes());
            out.extend_from_slice(&0u32.to_be_bytes());
            out.extend_from_slice(b"IEND");
            out.extend_from_slice(&png_crc(b"IEND", &[]).to_be_bytes());
            out
        };
        let zero_err = downscale_image_for_width(&build_hdr_png(0, 1), 360, None).unwrap_err();
        let zero_msg = zero_err.to_string().to_lowercase();
        assert!(
            zero_msg.contains("invalid image dimensions"),
            "unexpected zero-width error: {zero_msg}"
        );
        let over_err = downscale_image_for_width(&build_hdr_png(10_000, 10_000), 360, None).unwrap_err();
        assert!(over_err.to_string().contains("failed to decode image/png"));

        // Malformed eXIf chunk falls back to Orientation::NoTransforms without aborting decode.
        let exif_data = b"not-exif";
        let chunk_type = b"eXIf";
        let crc = png_crc(chunk_type, exif_data);
        let mut with_bad_exif = Vec::with_capacity(small.len() + 20);
        with_bad_exif.extend_from_slice(&small[..33]); // sig + IHDR
        with_bad_exif.extend_from_slice(&(exif_data.len() as u32).to_be_bytes());
        with_bad_exif.extend_from_slice(chunk_type);
        with_bad_exif.extend_from_slice(exif_data);
        with_bad_exif.extend_from_slice(&crc.to_be_bytes());
        with_bad_exif.extend_from_slice(&small[33..]);
        let (out_exif, mime_exif) = downscale_image_for_width(&with_bad_exif, 360, None).unwrap();
        assert_eq!(mime_exif, "image/png");
        assert_eq!(out_exif, with_bad_exif);
    }
}
