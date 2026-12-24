use image::DynamicImage;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

#[derive(Debug, Clone)]
pub struct OcrWordBox {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub h: f32,
}

/// Runs native offline Windows.Media.Ocr on `img` and returns plain multi-line text.
pub fn recognize_plain_text(img: &DynamicImage) -> String {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let Ok(engine) = OcrEngine::TryCreateFromUserProfileLanguages() else {
        return String::new();
    };
    let work_img = if img.width() > 2400 || img.height() > 2400 {
        img.thumbnail(2400, 2400)
    } else {
        img.clone()
    };
    let rgba = work_img.to_rgba8();
    let Ok(writer) = DataWriter::new() else {
        return String::new();
    };
    if writer.WriteBytes(rgba.as_raw()).is_err() {
        return String::new();
    }
    let Ok(ibuf) = writer.DetachBuffer() else {
        return String::new();
    };
    let Ok(bitmap) = SoftwareBitmap::CreateCopyFromBuffer(
        &ibuf,
        BitmapPixelFormat::Rgba8,
        rgba.width() as i32,
        rgba.height() as i32,
    ) else {
        return String::new();
    };
    let Ok(op) = engine.RecognizeAsync(&bitmap) else {
        return String::new();
    };
    let Ok(result) = op.get() else {
        return String::new();
    };
    let Ok(lines) = result.Lines() else {
        return String::new();
    };

    let mut out = Vec::new();
    let count = lines.Size().unwrap_or(0);
    for i in 0..count {
        if let Ok(line) = lines.GetAt(i) {
            if let Ok(txt) = line.Text() {
                let s = txt.to_string();
                if !s.trim().is_empty() {
                    out.push(s);
                }
            }
        }
    }
    out.join("\r\n")
}

/// Runs native offline Windows.Media.Ocr on `img` and returns recognized words with pixel bounding boxes.
/// Gracefully returns an empty vector if no OCR language pack is installed on the system.
pub fn recognize_words(img: &DynamicImage) -> Vec<OcrWordBox> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let Ok(engine) = OcrEngine::TryCreateFromUserProfileLanguages() else {
        return Vec::new();
    };

    // Windows.Media.Ocr has a max image dimension (typically ~2600px on older builds, ~4096px on Win11).
    // Downscale slightly if huge, then scale coordinates back to original pixel space.
    let orig_w = img.width().max(1);
    let orig_h = img.height().max(1);
    let max_dim = 2400u32;
    let (work_img, scale_x, scale_y) = if orig_w > max_dim || orig_h > max_dim {
        let thumb = img.thumbnail(max_dim, max_dim);
        let sx = orig_w as f32 / thumb.width().max(1) as f32;
        let sy = orig_h as f32 / thumb.height().max(1) as f32;
        (thumb, sx, sy)
    } else {
        (img.clone(), 1.0_f32, 1.0_f32)
    };

    let rgba = work_img.to_rgba8();
    let w = rgba.width() as i32;
    let h = rgba.height() as i32;

    let Ok(writer) = DataWriter::new() else {
        return Vec::new();
    };
    if writer.WriteBytes(rgba.as_raw()).is_err() {
        return Vec::new();
    }
    let Ok(ibuf) = writer.DetachBuffer() else {
        return Vec::new();
    };

    let Ok(bitmap) =
        SoftwareBitmap::CreateCopyFromBuffer(&ibuf, BitmapPixelFormat::Rgba8, w, h)
    else {
        return Vec::new();
    };

    let Ok(op) = engine.RecognizeAsync(&bitmap) else {
        return Vec::new();
    };
    let Ok(result) = op.get() else {
        return Vec::new();
    };
    let Ok(lines) = result.Lines() else {
        return Vec::new();
    };

    let mut words_out = Vec::new();
    let line_count = lines.Size().unwrap_or(0);
    for li in 0..line_count {
        let Ok(line) = lines.GetAt(li) else {
            continue;
        };
        let Ok(words) = line.Words() else {
            continue;
        };
        let word_count = words.Size().unwrap_or(0);
        for wi in 0..word_count {
            let Ok(word) = words.GetAt(wi) else {
                continue;
            };
            let Ok(text_h) = word.Text() else {
                continue;
            };
            let Ok(rect) = word.BoundingRect() else {
                continue;
            };
            let text = text_h.to_string();
            if text.trim().is_empty() {
                continue;
            }
            words_out.push(OcrWordBox {
                text,
                x: rect.X * scale_x,
                y: rect.Y * scale_y,
                h: (rect.Height * scale_y).max(1.0),
            });
        }
    }

    words_out
}
