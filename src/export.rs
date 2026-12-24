use crate::models::{ColorMode, CropRect, FileFormat, PdfQuality, ScannedPage};
use crate::ocr::{self, OcrWordBox};
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, GenericImageView, ImageFormat, Rgb, RgbImage};
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Whitens light/grayish/yellowish scanned paper backgrounds while keeping dark text and vivid colors intact.
/// `strength` ranges from 1 (subtle) to 100 (strong).
pub fn whiten_background(img: &DynamicImage, strength: u8) -> DynamicImage {
    let s = strength.clamp(1, 100) as f32;
    let white_point = (250.0 - s * 0.92).max(145.0);
    let black_point = (s * 0.22).min(28.0);
    let span = (white_point - black_point).max(1.0);

    match img {
        DynamicImage::ImageLuma8(gray) => {
            let mut out = gray.clone();
            for p in out.pixels_mut() {
                let v = p.0[0] as f32;
                let nv = if v >= white_point {
                    255.0
                } else {
                    (((v - black_point) / span) * 255.0).clamp(0.0, 255.0)
                };
                p.0[0] = nv.round() as u8;
            }
            DynamicImage::ImageLuma8(out)
        }
        _ => {
            let mut rgb = img.to_rgb8();
            for p in rgb.pixels_mut() {
                let r = p.0[0] as f32;
                let g = p.0[1] as f32;
                let b = p.0[2] as f32;
                let max_c = r.max(g).max(b);
                let min_c = r.min(g).min(b);
                let sat = max_c - min_c;
                let lum = 0.299 * r + 0.587 * g + 0.114 * b;

                if lum >= white_point && sat < 48.0 {
                    p.0 = [255, 255, 255];
                } else if sat < 65.0 {
                    let blend = 1.0 - (sat / 65.0) * 0.5;
                    let nr = (((r - black_point) / span) * 255.0).clamp(0.0, 255.0);
                    let ng = (((g - black_point) / span) * 255.0).clamp(0.0, 255.0);
                    let nb = (((b - black_point) / span) * 255.0).clamp(0.0, 255.0);
                    p.0[0] = (r + (nr - r) * blend).round().clamp(0.0, 255.0) as u8;
                    p.0[1] = (g + (ng - g) * blend).round().clamp(0.0, 255.0) as u8;
                    p.0[2] = (b + (nb - b) * blend).round().clamp(0.0, 255.0) as u8;
                }
            }
            DynamicImage::ImageRgb8(rgb)
        }
    }
}

/// Crisp text enhancement ("Mode Document net"): mild unsharp mask + contrast boost for readable text.
pub fn enhance_document_text(img: &DynamicImage) -> DynamicImage {
    let sharpened = img.unsharpen(1.1, 4);
    sharpened.adjust_contrast(14.0)
}

/// Detects the document/card bounding box against the scanner bed border and returns a normalized `CropRect`.
pub fn auto_crop_rect(img: &DynamicImage) -> CropRect {
    let thumb = img.thumbnail(480, 480).to_luma8();
    let (w, h) = (thumb.width(), thumb.height());
    if w < 24 || h < 24 {
        return CropRect::default();
    }

    // Sample the outer 3px border median/mean luminance to estimate the scanner lid background color
    let mut border_sum = 0u64;
    let mut border_cnt = 0u64;
    for x in 0..w {
        for y in [0, 1, h - 2, h - 1] {
            border_sum += thumb.get_pixel(x, y).0[0] as u64;
            border_cnt += 1;
        }
    }
    for y in 0..h {
        for x in [0, 1, w - 2, w - 1] {
            border_sum += thumb.get_pixel(x, y).0[0] as u64;
            border_cnt += 1;
        }
    }
    let bg_luma = (border_sum / border_cnt.max(1)) as i32;

    // A pixel belongs to foreground/document if it differs significantly from the lid background
    let diff_thresh = 24i32;
    let row_hits: Vec<u32> = (0..h)
        .map(|y| {
            (0..w)
                .filter(|&x| (thumb.get_pixel(x, y).0[0] as i32 - bg_luma).abs() > diff_thresh)
                .count() as u32
        })
        .collect();
    let col_hits: Vec<u32> = (0..w)
        .map(|x| {
            (0..h)
                .filter(|&y| (thumb.get_pixel(x, y).0[0] as i32 - bg_luma).abs() > diff_thresh)
                .count() as u32
        })
        .collect();

    let min_row_px = (w / 45).max(3);
    let min_col_px = (h / 45).max(3);

    let top = row_hits.iter().position(|&c| c >= min_row_px).unwrap_or(0);
    let bottom = row_hits
        .iter()
        .rposition(|&c| c >= min_row_px)
        .unwrap_or((h - 1) as usize);
    let left = col_hits.iter().position(|&c| c >= min_col_px).unwrap_or(0);
    let right = col_hits
        .iter()
        .rposition(|&c| c >= min_col_px)
        .unwrap_or((w - 1) as usize);

    if right <= left + 10 || bottom <= top + 10 {
        return CropRect::default();
    }

    // Add a clean 1.5% margin around detected content
    let pad = 0.015_f32;
    CropRect {
        left: (left as f32 / w as f32 - pad).clamp(0.0, 0.9),
        top: (top as f32 / h as f32 - pad).clamp(0.0, 0.9),
        right: ((right + 1) as f32 / w as f32 + pad).clamp(0.1, 1.0),
        bottom: ((bottom + 1) as f32 / h as f32 + pad).clamp(0.1, 1.0),
    }
    .clamped()
}

/// Estimates small page skew angle (-5.0° to +5.0°) via horizontal projection profile variance
/// and rotates the image cleanly with bilinear interpolation and white border fill.
pub fn auto_deskew(img: &DynamicImage) -> (DynamicImage, f32) {
    let thumb = img.thumbnail(420, 420).to_luma8();
    let (tw, th) = (thumb.width() as i32, thumb.height() as i32);
    if tw < 40 || th < 40 {
        return (img.clone(), 0.0);
    }

    // Collect dark text/edge pixel coordinates relative to center
    let cx = tw as f32 * 0.5;
    let cy = th as f32 * 0.5;
    let mut dark_pts = Vec::with_capacity(8000);
    for y in (2..th - 2).step_by(2) {
        for x in (2..tw - 2).step_by(2) {
            if thumb.get_pixel(x as u32, y as u32).0[0] < 165 {
                dark_pts.push((x as f32 - cx, y as f32 - cy));
            }
        }
    }
    if dark_pts.len() < 80 {
        return (img.clone(), 0.0);
    }

    let mut best_angle = 0.0_f32;
    let mut best_score = -1.0_f64;
    let bins_len = (th as usize) + 64;
    let mut bins = vec![0u32; bins_len];

    // Coarse-to-fine search: -5.0° to +5.0° in 0.25° steps
    for step in -20..=20 {
        let deg = step as f32 * 0.25;
        let rad = deg.to_radians();
        let sin_a = rad.sin();
        let cos_a = rad.cos();

        bins.fill(0);
        for &(dx, dy) in &dark_pts {
            let ry = (dx * sin_a + dy * cos_a + cy + 32.0).round() as isize;
            if ry >= 0 && (ry as usize) < bins_len {
                bins[ry as usize] += 1;
            }
        }

        // Sharp horizontal text lines maximize sum of squared row densities
        let score: f64 = bins.iter().map(|&c| (c as f64) * (c as f64)).sum();
        if score > best_score {
            best_score = score;
            best_angle = deg;
        }
    }

    if best_angle.abs() < 0.24 {
        return (img.clone(), 0.0);
    }

    let rotated = rotate_rgb_bilinear(img, best_angle);
    (rotated, best_angle)
}

fn rotate_rgb_bilinear(img: &DynamicImage, angle_deg: f32) -> DynamicImage {
    let src = img.to_rgb8();
    let (w, h) = (src.width(), src.height());
    let mut dst = RgbImage::from_pixel(w, h, Rgb([255, 255, 255]));

    let rad = (-angle_deg).to_radians();
    let cos_a = rad.cos();
    let sin_a = rad.sin();
    let cx = w as f32 * 0.5;
    let cy = h as f32 * 0.5;

    for y in 0..h {
        let dy = y as f32 - cy;
        for x in 0..w {
            let dx = x as f32 - cx;
            let sx = dx * cos_a - dy * sin_a + cx;
            let sy = dx * sin_a + dy * cos_a + cy;

            if sx >= 0.0 && sy >= 0.0 && sx < (w - 1) as f32 && sy < (h - 1) as f32 {
                let x0 = sx.floor() as u32;
                let y0 = sy.floor() as u32;
                let fx = sx - x0 as f32;
                let fy = sy - y0 as f32;

                let p00 = src.get_pixel(x0, y0).0;
                let p10 = src.get_pixel(x0 + 1, y0).0;
                let p01 = src.get_pixel(x0, y0 + 1).0;
                let p11 = src.get_pixel(x0 + 1, y0 + 1).0;

                let mut out_px = [255u8; 3];
                for c in 0..3 {
                    let top = p00[c] as f32 * (1.0 - fx) + p10[c] as f32 * fx;
                    let bot = p01[c] as f32 * (1.0 - fx) + p11[c] as f32 * fx;
                    out_px[c] = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8;
                }
                dst.put_pixel(x, y, Rgb(out_px));
            }
        }
    }

    DynamicImage::ImageRgb8(dst)
}

/// Composes front & back scans of an ID card neatly centered (top & bottom) onto a single 300 DPI A4 sheet.
pub fn compose_id_card_a4(front: &DynamicImage, back: &DynamicImage) -> DynamicImage {
    let a4_w = 2480u32;
    let a4_h = 3508u32;
    let mut canvas = RgbImage::from_pixel(a4_w, a4_h, Rgb([255, 255, 255]));

    let place_card = |canvas: &mut RgbImage, src: &DynamicImage, center_y: u32| {
        let crop = auto_crop_rect(src);
        let (sw, sh) = src.dimensions();
        let cropped = if !crop.is_full() {
            let x = ((crop.left * sw as f32).round() as u32).min(sw.saturating_sub(1));
            let y = ((crop.top * sh as f32).round() as u32).min(sh.saturating_sub(1));
            let cw = (((crop.right - crop.left) * sw as f32).round() as u32)
                .max(1)
                .min(sw - x);
            let ch = (((crop.bottom - crop.top) * sh as f32).round() as u32)
                .max(1)
                .min(sh - y);
            src.crop_imm(x, y, cw, ch)
        } else {
            src.clone()
        };

        // Target max bounding box ~1500x1050 px (roughly 125x88mm or crisp ID card scale)
        let fitted = cropped.thumbnail(1550, 1150).to_rgb8();
        let fw = fitted.width();
        let fh = fitted.height();
        let ox = (a4_w.saturating_sub(fw)) / 2;
        let oy = center_y.saturating_sub(fh / 2);

        for y in 0..fh {
            let dy = oy + y;
            if dy >= a4_h {
                continue;
            }
            for x in 0..fw {
                let dx = ox + x;
                if dx < a4_w {
                    canvas.put_pixel(dx, dy, *fitted.get_pixel(x, y));
                }
            }
        }
    };

    place_card(&mut canvas, front, a4_h / 3);
    place_card(&mut canvas, back, (a4_h * 2) / 3);

    DynamicImage::ImageRgb8(canvas)
}

/// Estimates output size in KB for quick display in the sidebar.
pub fn estimate_export_size_kb(
    pages: &[ScannedPage],
    format: FileFormat,
    pdf_quality: PdfQuality,
) -> u64 {
    if pages.is_empty() {
        return 0;
    }
    let mut total_kb = 0u64;
    for p in pages {
        let (w, h) = p.oriented_dimensions();
        let cw = (w as f32 * p.crop.width_norm()) as f64;
        let ch = (h as f32 * p.crop.height_norm()) as f64;
        let megapixels = (cw * ch) / 1_000_000.0;

        let kb = match format {
            FileFormat::Pdf => {
                let factor = match pdf_quality {
                    PdfQuality::Max => 240.0,
                    PdfQuality::Balanced => 115.0,
                    PdfQuality::Lightweight => 48.0,
                };
                (megapixels * factor).max(18.0) as u64
            }
            FileFormat::Jpeg => (megapixels * 170.0).max(20.0) as u64,
            FileFormat::Png => (megapixels * 580.0).max(40.0) as u64,
            FileFormat::Tiff => (megapixels * 1400.0).max(80.0) as u64,
        };
        total_kb += kb;
    }
    total_kb
}

/// Apply brightness (-100..=100), contrast (-100..=100), and color mode adjustments in software
/// whenever the hardware driver did not already apply them (or for virtual/post-processed scans).
pub fn apply_adjustments(
    img: DynamicImage,
    color_mode: ColorMode,
    brightness: i32,
    contrast: i32,
) -> DynamicImage {
    let mut work = img;

    if brightness != 0 {
        work = work.brighten((brightness * 12) / 10);
    }
    if contrast != 0 {
        work = work.adjust_contrast(contrast as f32 * 0.65);
    }

    match color_mode {
        ColorMode::Color => work,
        ColorMode::Grayscale => DynamicImage::ImageLuma8(work.to_luma8()),
        ColorMode::BlackAndWhite => {
            let mut gray = work.to_luma8();
            for p in gray.pixels_mut() {
                p.0[0] = if p.0[0] > 142 { 255 } else { 0 };
            }
            DynamicImage::ImageLuma8(gray)
        }
    }
}

/// Generates a unique timestamped output file path inside `folder`, e.g. `Numérisation_20261222_140512.pdf`.
pub fn next_output_path(folder: &Path, prefix: &str, format: FileFormat) -> Result<PathBuf, String> {
    fs::create_dir_all(folder)
        .map_err(|e| format!("Impossible de créer le dossier de destination : {e}"))?;

    let clean_prefix = prefix
        .trim()
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            _ => c,
        })
        .collect::<String>();
    let base_prefix = if clean_prefix.is_empty() {
        "Numérisation"
    } else {
        &clean_prefix
    };

    let stamp = local_timestamp_string();
    let ext = format.extension();

    let candidate = folder.join(format!("{base_prefix}_{stamp}.{ext}"));
    if !candidate.exists() {
        return Ok(candidate);
    }

    for idx in 2..1000 {
        let next = folder.join(format!("{base_prefix}_{stamp}_{idx}.{ext}"));
        if !next.exists() {
            return Ok(next);
        }
    }

    Err("Impossible de trouver un nom de fichier libre.".to_string())
}

/// Exports pre-rendered `(DynamicImage, dpi)` pages with an optional per-page progress callback.
/// Designed to run cleanly on a background thread without blocking the UI.
pub fn export_rendered_pages<F>(
    rendered_inputs: Vec<(DynamicImage, u32)>,
    folder: &Path,
    prefix: &str,
    format: FileFormat,
    pdf_quality: PdfQuality,
    ocr_enabled: bool,
    override_path: Option<PathBuf>,
    mut on_progress: F,
) -> Result<(PathBuf, usize), String>
where
    F: FnMut(f32, usize, usize),
{
    let total = rendered_inputs.len();
    if total == 0 {
        return Err("No pages to save.".to_string());
    }

    match format {
        FileFormat::Pdf => {
            let out_path = match override_path {
                Some(p) => {
                    if let Some(parent) = p.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    p
                }
                None => next_output_path(folder, prefix, FileFormat::Pdf)?,
            };

            let mut rendered = Vec::with_capacity(total);
            for (idx, (mut img, mut dpi)) in rendered_inputs.into_iter().enumerate() {
                on_progress((idx as f32) / (total as f32 + 0.5), idx + 1, total);
                dpi = dpi.max(72);

                if let Some(max_dpi) = pdf_quality.max_dpi() {
                    if dpi > max_dpi {
                        let ratio = max_dpi as f32 / dpi as f32;
                        let nw = ((img.width() as f32 * ratio).round() as u32).max(100);
                        let nh = ((img.height() as f32 * ratio).round() as u32).max(100);
                        img = img.thumbnail(nw, nh);
                        dpi = max_dpi;
                    }
                }

                let ocr_words = if ocr_enabled {
                    ocr::recognize_words(&img)
                } else {
                    Vec::new()
                };

                rendered.push((img, dpi, ocr_words));
            }

            on_progress(0.95, total, total);
            write_multipage_pdf(&out_path, &rendered, pdf_quality.jpeg_quality())?;
            Ok((out_path, 1))
        }
        FileFormat::Jpeg | FileFormat::Png | FileFormat::Tiff => {
            if total == 1 {
                let out_path = match override_path {
                    Some(p) => {
                        if let Some(parent) = p.parent() {
                            let _ = fs::create_dir_all(parent);
                        }
                        p
                    }
                    None => next_output_path(folder, prefix, format)?,
                };
                on_progress(0.5, 1, 1);
                save_single_image(&rendered_inputs[0].0, &out_path, format)?;
                Ok((out_path, 1))
            } else {
                let (base_dir, stem) = match override_path {
                    Some(p) => {
                        let dir = p.parent().unwrap_or(folder).to_path_buf();
                        let s = p
                            .file_stem()
                            .map(|st| st.to_string_lossy().to_string())
                            .unwrap_or_else(|| prefix.to_string());
                        (dir, s)
                    }
                    None => (
                        folder.to_path_buf(),
                        format!("{prefix}_{}", local_timestamp_string()),
                    ),
                };
                fs::create_dir_all(&base_dir)
                    .map_err(|e| format!("Cannot create folder: {e}"))?;
                let ext = format.extension();
                let mut first_path = None;
                for (i, (img, _)) in rendered_inputs.iter().enumerate() {
                    on_progress((i as f32) / total as f32, i + 1, total);
                    let path = base_dir.join(format!("{stem}_p{:02}.{ext}", i + 1));
                    save_single_image(img, &path, format)?;
                    if first_path.is_none() {
                        first_path = Some(path);
                    }
                }
                Ok((first_path.unwrap(), total))
            }
        }
    }
}

/// Exports one or more scanned pages to disk in the requested format.
/// Returns the primary saved file path (and total number of files written).
#[allow(dead_code)]
pub fn export_pages(
    pages: &[ScannedPage],
    folder: &Path,
    prefix: &str,
    format: FileFormat,
    pdf_quality: PdfQuality,
    ocr_enabled: bool,
    override_path: Option<PathBuf>,
) -> Result<(PathBuf, usize), String> {
    let rendered: Vec<(DynamicImage, u32)> = pages
        .iter()
        .map(|p| (p.final_processed_image(), p.dpi.max(72)))
        .collect();
    export_rendered_pages(
        rendered,
        folder,
        prefix,
        format,
        pdf_quality,
        ocr_enabled,
        override_path,
        |_, _, _| {},
    )
}

fn save_single_image(img: &DynamicImage, path: &Path, format: FileFormat) -> Result<(), String> {
    let file =
        File::create(path).map_err(|e| format!("Impossible de créer {} : {e}", path.display()))?;
    let mut writer = BufWriter::new(file);

    match format {
        FileFormat::Jpeg => {
            let rgb = img.to_rgb8();
            let mut encoder = JpegEncoder::new_with_quality(&mut writer, 92);
            encoder
                .encode_image(&rgb)
                .map_err(|e| format!("Erreur d'encodage JPEG : {e}"))?;
        }
        FileFormat::Png => {
            img.write_to(&mut writer, ImageFormat::Png)
                .map_err(|e| format!("Erreur d'encodage PNG : {e}"))?;
        }
        FileFormat::Tiff => {
            img.write_to(&mut writer, ImageFormat::Tiff)
                .map_err(|e| format!("Erreur d'encodage TIFF : {e}"))?;
        }
        FileFormat::Pdf => unreachable!(),
    }

    writer
        .flush()
        .map_err(|e| format!("Erreur d'écriture disque : {e}"))?;
    Ok(())
}

/// Pure-Rust PDF 1.4 writer that embeds each scanned page as a DCTDecode (JPEG) XObject
/// at its exact physical dimensions in points (72 pt/inch), plus an optional invisible OCR text layer.
fn write_multipage_pdf(
    path: &Path,
    pages: &[(DynamicImage, u32, Vec<OcrWordBox>)],
    jpeg_quality: u8,
) -> Result<(), String> {
    struct EncodedPage {
        jpeg_bytes: Vec<u8>,
        width_px: u32,
        height_px: u32,
        width_pt: f32,
        height_pt: f32,
        is_gray: bool,
        ocr_words: Vec<OcrWordBox>,
    }

    let mut encoded_pages = Vec::with_capacity(pages.len());
    for (img, dpi, words) in pages {
        let is_gray = matches!(img, DynamicImage::ImageLuma8(_) | DynamicImage::ImageLuma16(_));
        let mut jpeg_bytes = Vec::new();
        {
            let mut enc = JpegEncoder::new_with_quality(&mut jpeg_bytes, jpeg_quality);
            if is_gray {
                let gray = img.to_luma8();
                enc.encode_image(&gray)
                    .map_err(|e| format!("Erreur JPEG PDF : {e}"))?;
            } else {
                let rgb = img.to_rgb8();
                enc.encode_image(&rgb)
                    .map_err(|e| format!("Erreur JPEG PDF : {e}"))?;
            }
        }
        let width_px = img.width().max(1);
        let height_px = img.height().max(1);
        let dpi_f = (*dpi).max(72) as f32;
        let width_pt = (width_px as f32 * 72.0) / dpi_f;
        let height_pt = (height_px as f32 * 72.0) / dpi_f;

        encoded_pages.push(EncodedPage {
            jpeg_bytes,
            width_px,
            height_px,
            width_pt,
            height_pt,
            is_gray,
            ocr_words: words.clone(),
        });
    }

    // Object numbering:
    // 1: Catalog
    // 2: Pages root
    // 3: Standard Type1 Helvetica font with WinAnsiEncoding (for invisible OCR layer)
    // For page i (0..N):
    //   page_obj = 4 + i * 3
    //   content_obj = 5 + i * 3
    //   image_obj = 6 + i * 3
    let total_objs = 3 + encoded_pages.len() * 3;
    let mut buf: Vec<u8> = Vec::with_capacity(64 * 1024);
    let mut offsets: Vec<usize> = vec![0; total_objs + 1];

    buf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    // 1: Catalog
    offsets[1] = buf.len();
    buf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    // 2: Pages
    offsets[2] = buf.len();
    let kids: String = (0..encoded_pages.len())
        .map(|i| format!("{} 0 R", 4 + i * 3))
        .collect::<Vec<_>>()
        .join(" ");
    write!(
        &mut buf,
        "2 0 obj\n<< /Type /Pages /Kids [ {kids} ] /Count {} >>\nendobj\n",
        encoded_pages.len()
    )
    .unwrap();

    // 3: Helvetica font for searchable OCR layer
    offsets[3] = buf.len();
    buf.extend_from_slice(
        b"3 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>\nendobj\n",
    );

    for (i, ep) in encoded_pages.iter().enumerate() {
        let page_id = 4 + i * 3;
        let content_id = 5 + i * 3;
        let img_id = 6 + i * 3;

        let mut content_stream = format!(
            "q\n{:.3} 0 0 {:.3} 0 0 cm\n/Im0 Do\nQ\n",
            ep.width_pt, ep.height_pt
        );

        // Append invisible selectable OCR text layer (3 Tr = neither fill nor stroke)
        if !ep.ocr_words.is_empty() {
            let sx = ep.width_pt / ep.width_px as f32;
            let sy = ep.height_pt / ep.height_px as f32;
            content_stream.push_str("BT\n3 Tr\n");
            for word in &ep.ocr_words {
                let font_size = (word.h * sy * 0.88).clamp(4.0, 96.0);
                let tx = (word.x * sx).clamp(0.0, ep.width_pt);
                let ty = (ep.height_pt - (word.y + word.h * 0.85) * sy).clamp(0.0, ep.height_pt);
                let escaped = encode_pdf_winansi(&word.text);
                if !escaped.is_empty() {
                    let _ = std::fmt::Write::write_fmt(
                        &mut content_stream,
                        format_args!(
                            "/F1 {:.2} Tf\n1 0 0 1 {:.2} {:.2} Tm\n({escaped} ) Tj\n",
                            font_size, tx, ty
                        ),
                    );
                }
            }
            content_stream.push_str("ET\n");
        }

        // Page object
        offsets[page_id] = buf.len();
        write!(
            &mut buf,
            "{page_id} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {:.3} {:.3}] /Resources << /XObject << /Im0 {img_id} 0 R >> /Font << /F1 3 0 R >> >> /Contents {content_id} 0 R >>\nendobj\n",
            ep.width_pt, ep.height_pt
        )
        .unwrap();

        // Content stream object
        offsets[content_id] = buf.len();
        write!(
            &mut buf,
            "{content_id} 0 obj\n<< /Length {} >>\nstream\n",
            content_stream.len()
        )
        .unwrap();
        buf.extend_from_slice(content_stream.as_bytes());
        buf.extend_from_slice(b"\nendstream\nendobj\n");

        // Image XObject
        offsets[img_id] = buf.len();
        let color_space = if ep.is_gray {
            "/DeviceGray"
        } else {
            "/DeviceRGB"
        };
        write!(
            &mut buf,
            "{img_id} 0 obj\n<< /Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace {color_space} /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
            ep.width_px,
            ep.height_px,
            ep.jpeg_bytes.len()
        )
        .unwrap();
        buf.extend_from_slice(&ep.jpeg_bytes);
        buf.extend_from_slice(b"\nendstream\nendobj\n");
    }

    let xref_offset = buf.len();
    write!(&mut buf, "xref\n0 {}\n", total_objs + 1).unwrap();
    buf.extend_from_slice(b"0000000000 65535 f \n");
    for off in offsets.iter().skip(1) {
        write!(&mut buf, "{:010} 00000 n \n", off).unwrap();
    }

    write!(
        &mut buf,
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
        total_objs + 1
    )
    .unwrap();

    fs::write(path, buf).map_err(|e| format!("Erreur d'écriture du fichier PDF : {e}"))
}

/// Encodes a Unicode word into a PDF literal string using WinAnsiEncoding (supports French/Spanish/German accents).
fn encode_pdf_winansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for ch in s.chars() {
        let code = ch as u32;
        if code == 0x20AC {
            out.push_str("\\200"); // Euro sign in WinAnsi
        } else if (0x20..=0x7E).contains(&code) {
            match ch {
                '\\' => out.push_str("\\\\"),
                '(' => out.push_str("\\("),
                ')' => out.push_str("\\)"),
                _ => out.push(ch),
            }
        } else if (0xA0..=0xFF).contains(&code) {
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("\\{:03o}", code));
        }
    }
    out
}

fn local_timestamp_string() -> String {
    #[repr(C)]
    struct SystemTimeWin {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    unsafe extern "system" {
        fn GetLocalTime(lp_system_time: *mut SystemTimeWin);
    }

    let mut st = SystemTimeWin {
        year: 0,
        month: 0,
        day_of_week: 0,
        day: 0,
        hour: 0,
        minute: 0,
        second: 0,
        milliseconds: 0,
    };
    unsafe {
        GetLocalTime(&mut st);
    }
    if st.year >= 2000 {
        format!(
            "{:04}-{:02}-{:02}_{:02}{:02}{:02}",
            st.year, st.month, st.day, st.hour, st.minute, st.second
        )
    } else {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        format!("{secs}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whiten_background_cleans_light_gray_and_keeps_black() {
        let mut img = RgbImage::from_pixel(20, 20, Rgb([218, 215, 208]));
        img.put_pixel(10, 10, Rgb([15, 15, 15]));
        let res = whiten_background(&DynamicImage::ImageRgb8(img), 60).to_rgb8();
        assert_eq!(res.get_pixel(0, 0).0, [255, 255, 255]);
        assert!(res.get_pixel(10, 10).0[0] < 30);
    }

    #[test]
    fn auto_crop_finds_centered_document() {
        let mut img = RgbImage::from_pixel(200, 200, Rgb([240, 240, 240]));
        for y in 40..160 {
            for x in 50..150 {
                img.put_pixel(x, y, Rgb([40, 40, 40]));
            }
        }
        let crop = auto_crop_rect(&DynamicImage::ImageRgb8(img));
        assert!(crop.left > 0.15 && crop.left < 0.30);
        assert!(crop.right > 0.70 && crop.right < 0.85);
        assert!(crop.top > 0.12 && crop.top < 0.28);
        assert!(crop.bottom > 0.72 && crop.bottom < 0.88);
    }

    #[test]
    fn multipage_pdf_with_ocr_layer_is_valid() {
        let img = DynamicImage::ImageRgb8(RgbImage::from_pixel(200, 300, Rgb([250, 250, 250])));
        let words = vec![OcrWordBox {
            text: "Facture€".to_string(),
            x: 20.0,
            y: 30.0,
            h: 18.0,
        }];
        let out = std::env::temp_dir().join("rscan_unit_test.pdf");
        write_multipage_pdf(&out, &[(img, 150, words)], 82).expect("PDF write failed");
        let bytes = fs::read(&out).expect("PDF read failed");
        let _ = fs::remove_file(&out);
        assert!(bytes.starts_with(b"%PDF-1.4"));
        let text = String::from_utf8_lossy(&bytes);
        assert!(text.contains("/Filter /DCTDecode"));
        assert!(text.contains("3 Tr"));
        assert!(text.contains("(Facture\\200 ) Tj"));
        assert!(text.trim_end().ends_with("%%EOF"));
    }
}
