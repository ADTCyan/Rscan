use crate::models::{ColorMode, FileFormat, ScannedPage};
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ImageFormat};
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

                // Pure white clip for light paper pixels (neutral or slightly yellowish)
                if lum >= white_point && sat < 48.0 {
                    p.0 = [255, 255, 255];
                } else if sat < 65.0 {
                    // Gentle levels stretch on neutral tones so shadows fade to white while text stays sharp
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
        // Scale -100..100 to -120..120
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

/// Exports one or more scanned pages to disk in the requested format.
/// Returns the primary saved file path (and total number of files written).
pub fn export_pages(
    pages: &[ScannedPage],
    folder: &Path,
    prefix: &str,
    format: FileFormat,
) -> Result<(PathBuf, usize), String> {
    if pages.is_empty() {
        return Err("Aucune page à enregistrer.".to_string());
    }

    match format {
        FileFormat::Pdf => {
            let out_path = next_output_path(folder, prefix, FileFormat::Pdf)?;
            let rendered: Vec<(DynamicImage, u32)> = pages
                .iter()
                .map(|p| (p.final_processed_image(), p.dpi.max(72)))
                .collect();
            write_multipage_pdf(&out_path, &rendered)?;
            Ok((out_path, 1))
        }
        FileFormat::Jpeg | FileFormat::Png | FileFormat::Tiff => {
            if pages.len() == 1 {
                let out_path = next_output_path(folder, prefix, format)?;
                save_single_image(&pages[0].final_processed_image(), &out_path, format)?;
                Ok((out_path, 1))
            } else {
                fs::create_dir_all(folder)
                    .map_err(|e| format!("Impossible de créer le dossier : {e}"))?;
                let stamp = local_timestamp_string();
                let ext = format.extension();
                let mut first_path = None;
                for (i, page) in pages.iter().enumerate() {
                    let path = folder.join(format!("{prefix}_{stamp}_p{:02}.{ext}", i + 1));
                    save_single_image(&page.final_processed_image(), &path, format)?;
                    if first_path.is_none() {
                        first_path = Some(path);
                    }
                }
                Ok((first_path.unwrap(), pages.len()))
            }
        }
    }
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
/// at its exact physical dimensions in points (72 pt/inch).
fn write_multipage_pdf(path: &Path, pages: &[(DynamicImage, u32)]) -> Result<(), String> {
    struct EncodedPage {
        jpeg_bytes: Vec<u8>,
        width_px: u32,
        height_px: u32,
        width_pt: f32,
        height_pt: f32,
        is_gray: bool,
    }

    let mut encoded_pages = Vec::with_capacity(pages.len());
    for (img, dpi) in pages {
        let is_gray = matches!(img, DynamicImage::ImageLuma8(_) | DynamicImage::ImageLuma16(_));
        let mut jpeg_bytes = Vec::new();
        {
            let mut enc = JpegEncoder::new_with_quality(&mut jpeg_bytes, 90);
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
        });
    }

    // Object numbering:
    // 1: Catalog
    // 2: Pages root
    // For page i (0..N):
    //   page_obj = 3 + i * 3
    //   content_obj = 4 + i * 3
    //   image_obj = 5 + i * 3
    let total_objs = 2 + encoded_pages.len() * 3;
    let mut buf: Vec<u8> = Vec::with_capacity(64 * 1024);
    let mut offsets: Vec<usize> = vec![0; total_objs + 1];

    buf.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");

    // 1: Catalog
    offsets[1] = buf.len();
    buf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    // 2: Pages
    offsets[2] = buf.len();
    let kids: String = (0..encoded_pages.len())
        .map(|i| format!("{} 0 R", 3 + i * 3))
        .collect::<Vec<_>>()
        .join(" ");
    write!(
        &mut buf,
        "2 0 obj\n<< /Type /Pages /Kids [ {kids} ] /Count {} >>\nendobj\n",
        encoded_pages.len()
    )
    .unwrap();

    for (i, ep) in encoded_pages.iter().enumerate() {
        let page_id = 3 + i * 3;
        let content_id = 4 + i * 3;
        let img_id = 5 + i * 3;

        let content_stream = format!(
            "q\n{:.3} 0 0 {:.3} 0 0 cm\n/Im0 Do\nQ\n",
            ep.width_pt, ep.height_pt
        );

        // Page object
        offsets[page_id] = buf.len();
        write!(
            &mut buf,
            "{page_id} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {:.3} {:.3}] /Resources << /XObject << /Im0 {img_id} 0 R >> >> /Contents {content_id} 0 R >>\nendobj\n",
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

fn local_timestamp_string() -> String {
    // Use Windows GetLocalTime via simple FFI so timestamps match the user's exact local clock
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
