use crate::i18n::{tr, Language};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PdfQuality {
    Max,
    Balanced,
    Lightweight,
}

impl Default for PdfQuality {
    fn default() -> Self {
        PdfQuality::Balanced
    }
}

impl PdfQuality {
    pub const ALL: [PdfQuality; 3] = [
        PdfQuality::Max,
        PdfQuality::Balanced,
        PdfQuality::Lightweight,
    ];

    pub fn label(self, lang: Language) -> &'static str {
        let t = tr(lang);
        match self {
            PdfQuality::Max => t.pdf_q_max,
            PdfQuality::Balanced => t.pdf_q_balanced,
            PdfQuality::Lightweight => t.pdf_q_light,
        }
    }

    pub fn jpeg_quality(self) -> u8 {
        match self {
            PdfQuality::Max => 94,
            PdfQuality::Balanced => 82,
            PdfQuality::Lightweight => 60,
        }
    }

    pub fn max_dpi(self) -> Option<u32> {
        match self {
            PdfQuality::Max => None,
            PdfQuality::Balanced => None,
            PdfQuality::Lightweight => Some(180),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScanSource {
    Flatbed,
    Feeder,
    Duplex,
}

impl ScanSource {
    pub const ALL: [ScanSource; 3] = [
        ScanSource::Flatbed,
        ScanSource::Feeder,
        ScanSource::Duplex,
    ];

    pub fn label(self, lang: Language) -> &'static str {
        let t = tr(lang);
        match self {
            ScanSource::Flatbed => t.flatbed,
            ScanSource::Feeder => t.feeder,
            ScanSource::Duplex => t.duplex,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileFormat {
    Pdf,
    Jpeg,
    Png,
    Tiff,
}

impl FileFormat {
    pub const ALL: [FileFormat; 4] = [
        FileFormat::Pdf,
        FileFormat::Jpeg,
        FileFormat::Png,
        FileFormat::Tiff,
    ];

    pub fn label(self) -> &'static str {
        match self {
            FileFormat::Pdf => "PDF",
            FileFormat::Jpeg => "JPEG",
            FileFormat::Png => "PNG",
            FileFormat::Tiff => "TIFF",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            FileFormat::Pdf => "pdf",
            FileFormat::Jpeg => "jpg",
            FileFormat::Png => "png",
            FileFormat::Tiff => "tiff",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ColorMode {
    Color,
    Grayscale,
    BlackAndWhite,
}

impl ColorMode {
    pub const ALL: [ColorMode; 3] = [
        ColorMode::Color,
        ColorMode::Grayscale,
        ColorMode::BlackAndWhite,
    ];

    pub fn label(self, lang: Language) -> &'static str {
        let t = tr(lang);
        match self {
            ColorMode::Color => t.color_color,
            ColorMode::Grayscale => t.color_gray,
            ColorMode::BlackAndWhite => t.color_bw,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PaperSize {
    Default,
    A4,
    Letter,
    A5,
    Legal,
}

impl PaperSize {
    pub const ALL: [PaperSize; 5] = [
        PaperSize::Default,
        PaperSize::A4,
        PaperSize::Letter,
        PaperSize::A5,
        PaperSize::Legal,
    ];

    pub fn label(self, lang: Language) -> &'static str {
        let t = tr(lang);
        match self {
            PaperSize::Default => t.paper_default,
            PaperSize::A4 => "A4 (210 × 297 mm)",
            PaperSize::Letter => "Letter US (216 × 279 mm)",
            PaperSize::A5 => "A5 (148 × 210 mm)",
            PaperSize::Legal => "Legal US (216 × 356 mm)",
        }
    }

    /// Dimensions in thousandths of an inch (WIA standard unit) if fixed size.
    pub fn size_thousandths_inch(self) -> Option<(i32, i32)> {
        match self {
            PaperSize::Default => None,
            PaperSize::A4 => Some((8268, 11693)),
            PaperSize::Letter => Some((8500, 11000)),
            PaperSize::A5 => Some((5827, 8268)),
            PaperSize::Legal => Some((8500, 14000)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemePreference {
    System,
    Light,
    Dark,
}

/// Normalized crop rectangle in [0.0, 1.0] relative to the currently oriented image.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CropRect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Default for CropRect {
    fn default() -> Self {
        Self {
            left: 0.0,
            top: 0.0,
            right: 1.0,
            bottom: 1.0,
        }
    }
}

impl CropRect {
    pub fn is_full(&self) -> bool {
        (self.left - 0.0).abs() < 0.002
            && (self.top - 0.0).abs() < 0.002
            && (self.right - 1.0).abs() < 0.002
            && (self.bottom - 1.0).abs() < 0.002
    }

    pub fn clamped(self) -> Self {
        let min_span = 0.04_f32;
        let left = self.left.clamp(0.0, 1.0 - min_span);
        let top = self.top.clamp(0.0, 1.0 - min_span);
        let right = self.right.clamp(left + min_span, 1.0);
        let bottom = self.bottom.clamp(top + min_span, 1.0);
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub fn width_norm(&self) -> f32 {
        (self.right - self.left).max(0.01)
    }

    pub fn height_norm(&self) -> f32 {
        (self.bottom - self.top).max(0.01)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanSettings {
    pub source: ScanSource,
    pub file_format: FileFormat,
    pub color_mode: ColorMode,
    pub dpi: u32,
    pub paper_size: PaperSize,
    pub brightness: i32, // -100..=100
    pub contrast: i32,   // -100..=100
}

impl Default for ScanSettings {
    fn default() -> Self {
        Self {
            source: ScanSource::Flatbed,
            file_format: FileFormat::Pdf,
            color_mode: ColorMode::Color,
            dpi: 300,
            paper_size: PaperSize::A4,
            brightness: 0,
            contrast: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanProfile {
    pub name: String,
    pub settings: ScanSettings,
}

impl ScanProfile {
    pub fn default_profiles() -> Vec<Self> {
        vec![
            Self {
                name: "Document PDF (300 PPP)".to_string(),
                settings: ScanSettings {
                    source: ScanSource::Flatbed,
                    file_format: FileFormat::Pdf,
                    color_mode: ColorMode::Color,
                    dpi: 300,
                    paper_size: PaperSize::A4,
                    brightness: 0,
                    contrast: 0,
                },
            },
            Self {
                name: "Photo haute qualité (600 PPP)".to_string(),
                settings: ScanSettings {
                    source: ScanSource::Flatbed,
                    file_format: FileFormat::Png,
                    color_mode: ColorMode::Color,
                    dpi: 600,
                    paper_size: PaperSize::Default,
                    brightness: 0,
                    contrast: 0,
                },
            },
            Self {
                name: "Archive rapide N&B (150 PPP)".to_string(),
                settings: ScanSettings {
                    source: ScanSource::Feeder,
                    file_format: FileFormat::Pdf,
                    color_mode: ColorMode::Grayscale,
                    dpi: 150,
                    paper_size: PaperSize::A4,
                    brightness: 0,
                    contrast: 10,
                },
            },
        ]
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub last_device_id: Option<String>,
    pub settings: ScanSettings,
    pub profiles: Vec<ScanProfile>,
    pub selected_profile: Option<usize>,
    pub output_folder: PathBuf,
    pub file_prefix: String,
    pub show_more: bool,
    pub theme: ThemePreference,
    pub append_pages_mode: bool,
    #[serde(default)]
    pub whiten_enabled: bool,
    #[serde(default = "default_whiten_strength")]
    pub whiten_strength: u8,
    #[serde(default = "default_true")]
    pub check_updates_on_startup: bool,
    #[serde(default = "Language::detect_initial")]
    pub language: Language,
    #[serde(default)]
    pub ask_save_as: bool,
    #[serde(default)]
    pub recent_folders: Vec<PathBuf>,
    #[serde(default)]
    pub pdf_quality: PdfQuality,
    #[serde(default)]
    pub ocr_enabled: bool,
}

fn default_whiten_strength() -> u8 {
    55
}

fn default_true() -> bool {
    true
}

impl Default for AppConfig {
    fn default() -> Self {
        let output_folder = default_scans_folder();
        Self {
            last_device_id: None,
            settings: ScanSettings::default(),
            profiles: ScanProfile::default_profiles(),
            selected_profile: Some(0),
            output_folder,
            file_prefix: "Numérisation".to_string(),
            show_more: false,
            theme: ThemePreference::System,
            append_pages_mode: true,
            whiten_enabled: false,
            whiten_strength: default_whiten_strength(),
            check_updates_on_startup: true,
            language: Language::detect_initial(),
            ask_save_as: false,
            recent_folders: Vec::new(),
            pdf_quality: PdfQuality::Balanced,
            ocr_enabled: false,
        }
    }
}

impl AppConfig {
    pub fn push_recent_folder(&mut self, folder: PathBuf) {
        self.recent_folders.retain(|f| f != &folder);
        self.recent_folders.insert(0, folder);
        self.recent_folders.truncate(5);
    }
    pub fn config_path() -> PathBuf {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("Rscan").join("config.json")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(mut cfg) = serde_json::from_str::<Self>(&text) {
                if cfg.profiles.is_empty() {
                    cfg.profiles = ScanProfile::default_profiles();
                }
                // If the user reinstalled / upgraded and picked a language in Inno Setup, apply it once!
                if let Some(inst_lang) = Language::take_installer_language() {
                    cfg.language = inst_lang;
                    cfg.save();
                }
                return cfg;
            }
        }
        Self::default()
    }

    pub fn save(&self) {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, json);
        }
    }
}

pub fn default_scans_folder() -> PathBuf {
    let user_profile = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));

    let pictures_fr = user_profile.join("Pictures");
    let base = if pictures_fr.exists() {
        pictures_fr
    } else {
        user_profile
    };
    base.join("Numérisations")
}

#[derive(Debug, Clone)]
pub struct ScannerDevice {
    pub id: String,
    pub name: String,
    pub supports_feeder: bool,
    pub supports_duplex: bool,
    pub supported_dpis: Vec<u32>,
    pub is_virtual: bool,
}

impl ScannerDevice {
    pub fn virtual_demo() -> Self {
        Self {
            id: "virtual://demo-scanner".to_string(),
            name: "Scanner virtuel Rscan (Mode test)".to_string(),
            supports_feeder: true,
            supports_duplex: true,
            supported_dpis: vec![75, 100, 150, 200, 300, 600, 1200],
            is_virtual: true,
        }
    }
}

pub struct ScannedPage {
    pub id: u64,
    pub original: image::DynamicImage,
    pub dpi: u32,
    pub rotation_steps: u8, // 0, 1 (90° CW), 2 (180°), 3 (270° CW)
    pub crop: CropRect,
    pub is_preview_only: bool,
    pub whiten_level: u8, // 0 = off, 1..=100 = strength
    pub enhance_text: bool,
    pub revision: u32, // incremented when original is modified (e.g. deskew)
}

impl ScannedPage {
    pub fn new(id: u64, image: image::DynamicImage, dpi: u32, is_preview_only: bool) -> Self {
        Self {
            id,
            original: image,
            dpi: dpi.max(72),
            rotation_steps: 0,
            crop: CropRect::default(),
            is_preview_only,
            whiten_level: 0,
            enhance_text: false,
            revision: 0,
        }
    }

    pub fn cache_key(&self) -> (u64, u32, u8, u8, bool) {
        (
            self.id,
            self.revision,
            self.rotation_steps,
            self.whiten_level,
            self.enhance_text,
        )
    }

    pub fn rotated_image(&self) -> image::DynamicImage {
        let mut img = match self.rotation_steps % 4 {
            0 => self.original.clone(),
            1 => self.original.rotate90(),
            2 => self.original.rotate180(),
            _ => self.original.rotate270(),
        };
        if self.whiten_level > 0 {
            img = crate::export::whiten_background(&img, self.whiten_level);
        }
        if self.enhance_text {
            img = crate::export::enhance_document_text(&img);
        }
        img
    }

    pub fn oriented_dimensions(&self) -> (u32, u32) {
        let w = self.original.width();
        let h = self.original.height();
        if self.rotation_steps % 2 == 1 {
            (h, w)
        } else {
            (w, h)
        }
    }

    pub fn cropped_physical_mm(&self) -> (f32, f32) {
        let (w, h) = self.oriented_dimensions();
        let cw = w as f32 * self.crop.width_norm();
        let ch = h as f32 * self.crop.height_norm();
        let dpi = self.dpi.max(72) as f32;
        ((cw / dpi) * 25.4, (ch / dpi) * 25.4)
    }

    pub fn final_processed_image(&self) -> image::DynamicImage {
        let rotated = self.rotated_image();
        let (w, h) = (rotated.width(), rotated.height());
        if self.crop.is_full() {
            return rotated;
        }
        let c = self.crop.clamped();
        let x = ((c.left * w as f32).round() as u32).min(w.saturating_sub(1));
        let y = ((c.top * h as f32).round() as u32).min(h.saturating_sub(1));
        let cw = (((c.right - c.left) * w as f32).round() as u32)
            .max(1)
            .min(w - x);
        let ch = (((c.bottom - c.top) * h as f32).round() as u32)
            .max(1)
            .min(h - y);
        rotated.crop_imm(x, y, cw, ch)
    }
}
