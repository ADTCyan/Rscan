use crate::export::{
    auto_crop_rect, auto_deskew, compose_id_card_a4, estimate_export_size_kb, export_rendered_pages,
};
use crate::i18n::{tr, Language};
use crate::models::{
    AppConfig, ColorMode, CropRect, FileFormat, PaperSize, PdfQuality, ScanProfile, ScanSource,
    ScannedPage, ScannerDevice, ThemePreference,
};
use crate::ocr;
use crate::theme::{apply_fluent_theme, install_windows_fonts, FluentPalette};
use crate::updater::{UpdateEvent, UpdateInfo, UpdaterClient};
use crate::wia::{
    copy_image_to_clipboard, copy_text_to_clipboard, is_windows_dark_mode,
    launch_silent_installer, open_file_in_windows, pick_folder_dialog, pick_image_files_dialog,
    reveal_in_explorer, save_file_dialog, set_window_dark_titlebar, ScannerBackend, WorkerEvent,
};
use eframe::egui::{
    self, Align, Align2, Color32, ColorImage, CornerRadius, CursorIcon, FontId, Frame, Id, Layout,
    Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Vec2,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Instant;

enum BgJobEvent {
    Progress { fraction: f32, status: String },
    ExportDone {
        saved_path: PathBuf,
        file_count: usize,
        page_count: usize,
    },
    OcrTextDone(String),
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CropDragHandle {
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
    MoveInside,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ManualUpdateStatus {
    Idle,
    Checking,
    UpToDate,
}

enum IdCardFlow {
    Inactive,
    WaitingForFront,
    WaitingForBack(image::DynamicImage),
}

struct ToastBanner {
    title: String,
    saved_path: Option<PathBuf>,
    created_at: Instant,
}

pub struct RscanApp {
    config: AppConfig,
    backend: ScannerBackend,
    devices: Vec<ScannerDevice>,
    selected_device_idx: usize,
    is_loading_devices: bool,

    // Active scan job state
    is_scanning: bool,
    scan_is_preview: bool,
    scan_progress: f32,
    scan_status: String,
    cancel_flag: Option<Arc<AtomicBool>>,

    // Scanned / previewed pages & texture caches
    pages: Vec<ScannedPage>,
    current_page_idx: usize,
    next_page_id: u64,
    cached_texture: Option<((u64, u32, u8, u8, bool), TextureHandle)>,
    thumb_cache: HashMap<(u64, u32, u8, u8, bool), TextureHandle>,

    // Interactive crop & zoom/pan state
    active_drag: Option<(CropDragHandle, Pos2, CropRect)>,
    zoom: f32,
    pan: Vec2,

    // Assisted ID card front+back mode
    id_card_flow: IdCardFlow,

    // Profile creation modal
    show_save_profile_popup: bool,
    new_profile_name: String,

    // GitHub updater
    updater: UpdaterClient,
    available_update: Option<UpdateInfo>,
    is_downloading_update: bool,
    update_banner_dismissed: bool,
    manual_update_status: ManualUpdateStatus,

    // Feedback & notifications
    error_banner: Option<String>,
    toast: Option<ToastBanner>,

    // Background export / OCR job state
    bg_job_rx: Option<mpsc::Receiver<BgJobEvent>>,
    bg_job_title: String,
    bg_job_status: String,
    bg_job_progress: f32,

    // Theme tracking
    system_dark_cached: bool,
    last_theme_poll: Instant,
    applied_dark: Option<bool>,
    titlebar_synced: bool,
    palette: FluentPalette,
}

impl RscanApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_windows_fonts(&cc.egui_ctx);

        let config = AppConfig::load();
        let system_dark = is_windows_dark_mode();
        let want_dark = match config.theme {
            ThemePreference::System => system_dark,
            ThemePreference::Light => false,
            ThemePreference::Dark => true,
        };
        let palette = apply_fluent_theme(&cc.egui_ctx, want_dark);

        let backend = ScannerBackend::spawn(cc.egui_ctx.clone());
        backend.refresh_devices();

        let updater = UpdaterClient::new(cc.egui_ctx.clone());
        if config.check_updates_on_startup {
            updater.check_for_updates();
        }

        Self {
            config,
            backend,
            devices: Vec::new(),
            selected_device_idx: 0,
            is_loading_devices: true,
            is_scanning: false,
            scan_is_preview: false,
            scan_progress: 0.0,
            scan_status: String::new(),
            cancel_flag: None,
            pages: Vec::new(),
            current_page_idx: 0,
            next_page_id: 1,
            cached_texture: None,
            thumb_cache: HashMap::new(),
            active_drag: None,
            zoom: 1.0,
            pan: Vec2::ZERO,
            id_card_flow: IdCardFlow::Inactive,
            show_save_profile_popup: false,
            new_profile_name: String::new(),
            updater,
            available_update: None,
            is_downloading_update: false,
            update_banner_dismissed: false,
            manual_update_status: ManualUpdateStatus::Idle,
            error_banner: None,
            toast: None,
            bg_job_rx: None,
            bg_job_title: String::new(),
            bg_job_status: String::new(),
            bg_job_progress: 0.0,
            system_dark_cached: system_dark,
            last_theme_poll: Instant::now(),
            applied_dark: Some(want_dark),
            titlebar_synced: false,
            palette,
        }
    }

    fn sync_theme(&mut self, ctx: &egui::Context) {
        if self.last_theme_poll.elapsed().as_secs_f32() > 2.0 {
            self.system_dark_cached = is_windows_dark_mode();
            self.last_theme_poll = Instant::now();
        }
        let want_dark = match self.config.theme {
            ThemePreference::System => self.system_dark_cached,
            ThemePreference::Light => false,
            ThemePreference::Dark => true,
        };
        if self.applied_dark != Some(want_dark) || !self.titlebar_synced {
            self.palette = apply_fluent_theme(ctx, want_dark);
            self.applied_dark = Some(want_dark);
            set_window_dark_titlebar("Scanner — Rscan", want_dark);
            self.titlebar_synced = true;
        }
    }

    fn is_busy(&self) -> bool {
        self.is_scanning || self.bg_job_rx.is_some()
    }

    fn evict_page_thumb(&mut self, page_id: u64) {
        self.thumb_cache.retain(|k, _| k.0 != page_id);
    }

    fn poll_backend_events(&mut self, ctx: &egui::Context) {
        while let Some(evt) = self.backend.try_recv() {
            match evt {
                WorkerEvent::DevicesLoaded(list) => {
                    self.is_loading_devices = false;
                    self.devices = list;

                    if let Some(last_id) = &self.config.last_device_id {
                        if let Some(pos) = self.devices.iter().position(|d| &d.id == last_id) {
                            self.selected_device_idx = pos;
                            continue;
                        }
                    }
                    if let Some(real_pos) = self.devices.iter().position(|d| !d.is_virtual) {
                        self.selected_device_idx = real_pos;
                    } else {
                        self.selected_device_idx = 0;
                    }
                }
                WorkerEvent::ScanProgress { fraction, status } => {
                    self.scan_progress = fraction;
                    self.scan_status = status;
                }
                WorkerEvent::ScanFinished { pages, is_preview } => {
                    self.is_scanning = false;
                    self.cancel_flag = None;
                    self.error_banner = None;

                    if pages.is_empty() {
                        continue;
                    }

                    // Handle assisted ID Card 2-step flow
                    if !is_preview {
                        match std::mem::replace(&mut self.id_card_flow, IdCardFlow::Inactive) {
                            IdCardFlow::WaitingForFront => {
                                let (front_img, _) = pages.into_iter().next().unwrap();
                                self.id_card_flow = IdCardFlow::WaitingForBack(front_img);
                                continue;
                            }
                            IdCardFlow::WaitingForBack(front_img) => {
                                let (back_img, _) = pages.into_iter().next().unwrap();
                                let combined = compose_id_card_a4(&front_img, &back_img);
                                let id = self.alloc_page_id();
                                let mut page = ScannedPage::new(id, combined, 300, false);
                                if self.config.whiten_enabled {
                                    page.whiten_level = self.config.whiten_strength;
                                }
                                self.pages.retain(|p| !p.is_preview_only);
                                self.pages.push(page);
                                self.current_page_idx = self.pages.len() - 1;
                                self.cached_texture = None;
                                self.reset_view();
                                continue;
                            }
                            IdCardFlow::Inactive => {}
                        }
                    }

                    let inherited_crop_and_rot = if !is_preview
                        && self.pages.len() == 1
                        && self.pages[0].is_preview_only
                    {
                        Some((self.pages[0].crop, self.pages[0].rotation_steps))
                    } else {
                        None
                    };

                    if is_preview {
                        self.pages.retain(|p| !p.is_preview_only);
                        let (img, dpi) = pages.into_iter().next().unwrap();
                        let id = self.alloc_page_id();
                        let mut page = ScannedPage::new(id, img, dpi, true);
                        if self.config.whiten_enabled {
                            page.whiten_level = self.config.whiten_strength;
                        }
                        self.pages.push(page);
                        self.current_page_idx = self.pages.len() - 1;
                        self.cached_texture = None;
                        self.reset_view();
                    } else {
                        self.pages.retain(|p| !p.is_preview_only);
                        if !self.config.append_pages_mode {
                            self.pages.clear();
                        }

                        for (idx, (img, dpi)) in pages.into_iter().enumerate() {
                            let id = self.alloc_page_id();
                            let mut page = ScannedPage::new(id, img, dpi, false);
                            if self.config.whiten_enabled {
                                page.whiten_level = self.config.whiten_strength;
                            }
                            if idx == 0 {
                                if let Some((crop, rot)) = inherited_crop_and_rot {
                                    page.crop = crop;
                                    page.rotation_steps = rot;
                                }
                            }
                            self.pages.push(page);
                        }
                        self.current_page_idx = self.pages.len().saturating_sub(1);
                        self.cached_texture = None;
                        self.reset_view();

                        if !self.config.append_pages_mode {
                            self.save_document_now(ctx);
                        }
                    }
                }
                WorkerEvent::ScanCancelled => {
                    self.is_scanning = false;
                    self.cancel_flag = None;
                }
                WorkerEvent::ScanError(msg) => {
                    self.is_scanning = false;
                    self.cancel_flag = None;
                    self.error_banner = Some(msg);
                }
            }
        }

        while let Some(uevt) = self.updater.try_recv() {
            match uevt {
                UpdateEvent::UpToDate => {
                    if self.manual_update_status == ManualUpdateStatus::Checking {
                        self.manual_update_status = ManualUpdateStatus::UpToDate;
                    }
                }
                UpdateEvent::Available(info) => {
                    self.available_update = Some(info);
                    self.update_banner_dismissed = false;
                    self.manual_update_status = ManualUpdateStatus::Idle;
                }
                UpdateEvent::CheckFailed(msg) => {
                    if self.manual_update_status == ManualUpdateStatus::Checking {
                        self.manual_update_status = ManualUpdateStatus::Idle;
                        self.error_banner = Some(msg);
                    }
                }
                UpdateEvent::DownloadFinished(installer_path) => {
                    self.is_downloading_update = false;
                    launch_silent_installer(&installer_path);
                    std::process::exit(0);
                }
                UpdateEvent::DownloadFailed(msg) => {
                    self.is_downloading_update = false;
                    self.error_banner = Some(msg);
                }
            }
        }

        // Poll async export / OCR worker
        let mut clear_job = false;
        let mut finished_toast: Option<ToastBanner> = None;
        let mut finished_error: Option<String> = None;
        let mut saved_parent: Option<PathBuf> = None;
        let t = tr(self.config.language);

        if let Some(rx) = &self.bg_job_rx {
            while let Ok(evt) = rx.try_recv() {
                match evt {
                    BgJobEvent::Progress { fraction, status } => {
                        self.bg_job_progress = fraction;
                        self.bg_job_status = status;
                    }
                    BgJobEvent::ExportDone {
                        saved_path,
                        file_count,
                        page_count,
                    } => {
                        clear_job = true;
                        saved_parent = saved_path.parent().map(|p| p.to_path_buf());
                        let file_name = saved_path
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| saved_path.display().to_string());
                        let title = if file_count > 1 {
                            format!("{file_count} files saved ({file_name}…)")
                        } else if page_count > 1 {
                            format!("PDF ({page_count} pages): {file_name}")
                        } else {
                            file_name
                        };
                        finished_toast = Some(ToastBanner {
                            title,
                            saved_path: Some(saved_path),
                            created_at: Instant::now(),
                        });
                    }
                    BgJobEvent::OcrTextDone(text) => {
                        clear_job = true;
                        if text.trim().is_empty() {
                            finished_toast = Some(ToastBanner {
                                title: t.ocr_empty_toast.to_string(),
                                saved_path: None,
                                created_at: Instant::now(),
                            });
                        } else {
                            match copy_text_to_clipboard(&text) {
                                Ok(()) => {
                                    finished_toast = Some(ToastBanner {
                                        title: t.ocr_copied_toast.to_string(),
                                        saved_path: None,
                                        created_at: Instant::now(),
                                    });
                                }
                                Err(e) => finished_error = Some(e),
                            }
                        }
                    }
                    BgJobEvent::Failed(err) => {
                        clear_job = true;
                        finished_error = Some(err);
                    }
                }
            }
        }
        if clear_job {
            self.bg_job_rx = None;
        }
        if let Some(parent) = saved_parent {
            self.config.push_recent_folder(parent);
            self.config.save();
        }
        if let Some(toast) = finished_toast {
            self.toast = Some(toast);
            self.error_banner = None;
        }
        if let Some(err) = finished_error {
            self.error_banner = Some(err);
        }
    }

    fn reset_view(&mut self) {
        self.zoom = 1.0;
        self.pan = Vec2::ZERO;
    }

    fn alloc_page_id(&mut self) -> u64 {
        let id = self.next_page_id;
        self.next_page_id += 1;
        id
    }

    fn import_image_paths(&mut self, paths: Vec<PathBuf>) {
        let mut imported_any = false;
        for path in paths {
            match image::open(&path) {
                Ok(img) => {
                    self.pages.retain(|p| !p.is_preview_only);
                    let id = self.alloc_page_id();
                    let mut page = ScannedPage::new(id, img, 300, false);
                    if self.config.whiten_enabled {
                        page.whiten_level = self.config.whiten_strength;
                    }
                    self.pages.push(page);
                    imported_any = true;
                }
                Err(e) => {
                    self.error_banner = Some(format!(
                        "Impossible d'importer {} : {e}",
                        path.file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| path.display().to_string())
                    ));
                }
            }
        }
        if imported_any {
            self.current_page_idx = self.pages.len().saturating_sub(1);
            self.cached_texture = None;
            self.reset_view();
        }
    }

    fn trigger_scan(&mut self, is_preview: bool) {
        if self.is_scanning {
            return;
        }
        let Some(device) = self.devices.get(self.selected_device_idx).cloned() else {
            self.error_banner = Some("Aucun scanner sélectionné.".to_string());
            return;
        };

        self.config.last_device_id = Some(device.id.clone());
        self.config.save();

        self.error_banner = None;
        self.is_scanning = true;
        self.scan_is_preview = is_preview;
        self.scan_progress = 0.04;
        let t = tr(self.config.language);
        self.scan_status = if is_preview {
            t.preview_in_progress.to_string()
        } else {
            t.scan_in_progress.to_string()
        };

        let mut settings = self.config.settings.clone();
        if !matches!(self.id_card_flow, IdCardFlow::Inactive) {
            settings.source = ScanSource::Flatbed;
        }

        let flag = self.backend.start_scan(&device, settings, is_preview);
        self.cancel_flag = Some(flag);
    }

    fn save_document_now(&mut self, ctx: &egui::Context) {
        if self.is_busy() {
            return;
        }
        let ready_count = self.pages.iter().filter(|p| !p.is_preview_only).count();
        if ready_count > 0 {
            self.pages.retain(|p| !p.is_preview_only);
            if self.current_page_idx >= self.pages.len() {
                self.current_page_idx = self.pages.len().saturating_sub(1);
            }
        }
        if self.pages.is_empty() {
            return;
        }

        let override_path = if self.config.ask_save_as {
            let Some(chosen) = save_file_dialog(
                &self.config.output_folder,
                &self.config.file_prefix,
                self.config.settings.file_format,
            ) else {
                return;
            };
            if let Some(parent) = chosen.parent() {
                self.config.output_folder = parent.to_path_buf();
                self.config.push_recent_folder(parent.to_path_buf());
                self.config.save();
            }
            Some(chosen)
        } else {
            None
        };

        let rendered: Vec<(image::DynamicImage, u32)> = self
            .pages
            .iter()
            .map(|p| (p.final_processed_image(), p.dpi.max(72)))
            .collect();
        let page_count = rendered.len();
        let folder = self.config.output_folder.clone();
        let prefix = self.config.file_prefix.clone();
        let format = self.config.settings.file_format;
        let pdf_quality = self.config.pdf_quality;
        let ocr_enabled = self.config.ocr_enabled;
        let t = tr(self.config.language);

        let (tx, rx) = mpsc::channel();
        self.bg_job_rx = Some(rx);
        self.bg_job_title = t.exporting_progress.to_string();
        self.bg_job_status = if ocr_enabled && format == FileFormat::Pdf {
            t.ocr_running_progress.to_string()
        } else {
            format!("Page 1 / {page_count}…")
        };
        self.bg_job_progress = 0.08;

        let repaint = ctx.clone();
        std::thread::Builder::new()
            .name("rscan-export-worker".to_string())
            .spawn(move || {
                let res = export_rendered_pages(
                    rendered,
                    &folder,
                    &prefix,
                    format,
                    pdf_quality,
                    ocr_enabled,
                    override_path,
                    |fraction, cur, tot| {
                        let status = if ocr_enabled && format == FileFormat::Pdf {
                            format!("OCR & PDF — Page {cur} / {tot}…")
                        } else {
                            format!("Page {cur} / {tot}…")
                        };
                        let _ = tx.send(BgJobEvent::Progress { fraction, status });
                        repaint.request_repaint();
                    },
                );
                match res {
                    Ok((saved_path, file_count)) => {
                        let _ = tx.send(BgJobEvent::ExportDone {
                            saved_path,
                            file_count,
                            page_count,
                        });
                    }
                    Err(e) => {
                        let _ = tx.send(BgJobEvent::Failed(e));
                    }
                }
                repaint.request_repaint();
            })
            .ok();
    }

    fn start_copy_ocr_text(&mut self, ctx: &egui::Context) {
        if self.is_busy() {
            return;
        }
        let Some(page) = self.pages.get(self.current_page_idx) else {
            return;
        };
        let img = page.final_processed_image();
        let t = tr(self.config.language);

        let (tx, rx) = mpsc::channel();
        self.bg_job_rx = Some(rx);
        self.bg_job_title = t.ocr_running_progress.to_string();
        self.bg_job_status = "Windows.Media.Ocr…".to_string();
        self.bg_job_progress = 0.35;

        let repaint = ctx.clone();
        std::thread::Builder::new()
            .name("rscan-ocr-copy".to_string())
            .spawn(move || {
                let text = ocr::recognize_plain_text(&img);
                let _ = tx.send(BgJobEvent::OcrTextDone(text));
                repaint.request_repaint();
            })
            .ok();
    }

    fn ensure_current_texture(&mut self, ctx: &egui::Context) -> Option<TextureHandle> {
        let page = self.pages.get(self.current_page_idx)?;
        let key = page.cache_key();
        if let Some((cached_key, handle)) = &self.cached_texture {
            if *cached_key == key {
                return Some(handle.clone());
            }
        }

        let mut img = page.rotated_image();
        if img.width() > 2200 || img.height() > 2200 {
            img = img.thumbnail(2200, 2200);
        }
        let rgba = img.to_rgba8();
        let size = [rgba.width() as usize, rgba.height() as usize];
        let color_img = ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
        let handle = ctx.load_texture(
            format!("scan_page_{}_{}_{}_{}_{}", key.0, key.1, key.2, key.3, key.4),
            color_img,
            TextureOptions::LINEAR,
        );
        self.cached_texture = Some((key, handle.clone()));
        Some(handle)
    }

    fn ensure_thumb_texture(
        thumb_cache: &mut HashMap<(u64, u32, u8, u8, bool), TextureHandle>,
        ctx: &egui::Context,
        page: &ScannedPage,
    ) -> TextureHandle {
        let key = page.cache_key();
        if let Some(handle) = thumb_cache.get(&key) {
            return handle.clone();
        }
        let thumb = page.rotated_image().thumbnail(140, 190).to_rgba8();
        let size = [thumb.width() as usize, thumb.height() as usize];
        let color_img = ColorImage::from_rgba_unmultiplied(size, thumb.as_raw());
        let handle = ctx.load_texture(
            format!("thumb_{}_{}_{}_{}_{}", key.0, key.1, key.2, key.3, key.4),
            color_img,
            TextureOptions::LINEAR,
        );
        thumb_cache.insert(key, handle.clone());
        handle
    }

    fn render_left_sidebar(&mut self, ctx: &egui::Context) {
        let pal = self.palette;
        let lang = self.config.language;
        let t = tr(lang);

        let win_w = ctx.screen_rect().width();
        let sidebar_w = (win_w * 0.28).clamp(260.0, 336.0);

        egui::SidePanel::left("windows_scan_sidebar")
            .resizable(true)
            .default_width(sidebar_w)
            .min_width(245.0)
            .max_width(380.0)
            .frame(
                Frame::NONE
                    .fill(pal.sidebar_bg)
                    .stroke(Stroke::new(1.0_f32, pal.divider)),
            )
            .show(ctx, |ui| {
                // Bottom pinned action bar ("Aperçu" + "Numériser" + ID Card + version/update footer)
                egui::TopBottomPanel::bottom("sidebar_bottom_actions")
                    .resizable(false)
                    .frame(
                        Frame::NONE
                            .fill(pal.sidebar_bg)
                            .inner_margin(Margin::symmetric(18, 12))
                            .stroke(Stroke::new(1.0_f32, pal.divider)),
                    )
                    .show_inside(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 8.0;

                        ui.add_enabled_ui(!self.is_scanning && !self.devices.is_empty(), |ui| {
                            let avail_w = ui.available_width();
                            let gap = 10.0;
                            let btn_w = ((avail_w - gap) * 0.5).max(110.0);
                            let btn_h = 38.0;

                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = gap;

                                let preview_btn = egui::Button::new(
                                    RichText::new(t.preview_btn)
                                        .size(13.5)
                                        .color(pal.text_primary),
                                )
                                .min_size(Vec2::new(btn_w, btn_h))
                                .fill(pal.input_bg)
                                .stroke(Stroke::new(1.0_f32, pal.border))
                                .corner_radius(CornerRadius::same(5));

                                if ui.add(preview_btn).clicked() {
                                    self.id_card_flow = IdCardFlow::Inactive;
                                    self.trigger_scan(true);
                                }

                                let scan_label = if self.config.append_pages_mode
                                    && self.pages.iter().any(|p| !p.is_preview_only)
                                {
                                    t.add_scan_btn
                                } else {
                                    t.scan_btn
                                };
                                let scan_btn = egui::Button::new(
                                    RichText::new(scan_label)
                                        .size(13.5)
                                        .strong()
                                        .color(pal.accent_text),
                                )
                                .min_size(Vec2::new(btn_w, btn_h))
                                .fill(pal.accent)
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(5));

                                if ui.add(scan_btn).clicked() {
                                    self.trigger_scan(false);
                                }
                            });

                            // Assisted ID Card (Front + Back on 1 A4) button
                            let id_active = !matches!(self.id_card_flow, IdCardFlow::Inactive);
                            let id_btn = egui::Button::new(
                                RichText::new(t.id_card_btn).size(12.5).color(if id_active {
                                    pal.accent_text
                                } else {
                                    pal.text_primary
                                }),
                            )
                            .min_size(Vec2::new(avail_w, 30.0))
                            .fill(if id_active { pal.accent } else { pal.input_bg })
                            .stroke(Stroke::new(1.0_f32, pal.border))
                            .corner_radius(CornerRadius::same(5));

                            if ui.add(id_btn).on_hover_text(t.id_card_tip).clicked() {
                                self.id_card_flow = if id_active {
                                    IdCardFlow::Inactive
                                } else {
                                    IdCardFlow::WaitingForFront
                                };
                            }
                        });

                        // Version & manual update check footer
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                                    .size(11.0)
                                    .color(pal.text_secondary),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let label = match self.manual_update_status {
                                    ManualUpdateStatus::Idle => t.check_updates_btn,
                                    ManualUpdateStatus::Checking => t.checking_updates,
                                    ManualUpdateStatus::UpToDate => t.up_to_date,
                                };
                                if ui
                                    .add_enabled(
                                        self.manual_update_status != ManualUpdateStatus::Checking,
                                        egui::Button::new(RichText::new(label).size(11.0))
                                            .frame(false),
                                    )
                                    .clicked()
                                {
                                    self.manual_update_status = ManualUpdateStatus::Checking;
                                    self.updater.check_for_updates();
                                }
                            });
                        });
                    });

                // Scrollable settings form inside Left Sidebar
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        Frame::NONE
                            .inner_margin(Margin::symmetric(18, 16))
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 9.0;

                                // Header
                                ui.horizontal(|ui| {
                                    draw_mini_scanner_badge(ui, pal);
                                    ui.add_space(4.0);
                                    ui.vertical(|ui| {
                                        ui.spacing_mut().item_spacing.y = 1.0;
                                        ui.label(
                                            RichText::new(t.app_header)
                                                .size(20.0)
                                                .strong()
                                                .color(pal.text_primary),
                                        );
                                        let real_count =
                                            self.devices.iter().filter(|d| !d.is_virtual).count();
                                        let sub = if self.is_loading_devices {
                                            t.searching_scanners.to_string()
                                        } else if real_count > 0 {
                                            format!("{real_count} {}", t.scanners_detected_suffix)
                                        } else {
                                            t.no_physical_scanner.to_string()
                                        };
                                        ui.label(
                                            RichText::new(sub)
                                                .size(11.5)
                                                .color(pal.text_secondary),
                                        );
                                    });

                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        let refresh_btn = egui::Button::new(
                                            RichText::new("⟳").size(15.0).color(pal.text_primary),
                                        )
                                        .min_size(Vec2::new(32.0, 32.0));
                                        if ui
                                            .add_enabled(!self.is_loading_devices, refresh_btn)
                                            .on_hover_text(t.refresh_scanners_tip)
                                            .clicked()
                                        {
                                            self.is_loading_devices = true;
                                            self.backend.refresh_devices();
                                        }
                                    });
                                });

                                // Scanner selector
                                let current_dev_name = self
                                    .devices
                                    .get(self.selected_device_idx)
                                    .map(|d| d.name.as_str())
                                    .unwrap_or(t.loading);

                                let full_w = ui.available_width();
                                egui::ComboBox::from_id_salt("scanner_device_combo")
                                    .width(full_w)
                                    .selected_text(RichText::new(current_dev_name).size(13.5))
                                    .show_ui(ui, |ui| {
                                        for (idx, dev) in self.devices.iter().enumerate() {
                                            if ui
                                                .selectable_label(
                                                    self.selected_device_idx == idx,
                                                    &dev.name,
                                                )
                                                .clicked()
                                            {
                                                self.selected_device_idx = idx;
                                                self.config.last_device_id = Some(dev.id.clone());
                                                self.config.save();
                                            }
                                        }
                                    });

                                // Quick Profiles
                                ui.horizontal(|ui| {
                                    field_label(ui, t.quick_profile, pal);
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if let Some(sel_idx) = self.config.selected_profile {
                                            if self.config.profiles.len() > 1
                                                && ui.small_button("🗑").clicked()
                                            {
                                                self.config.profiles.remove(sel_idx);
                                                self.config.selected_profile = None;
                                                self.config.save();
                                            }
                                        }
                                        if ui.small_button(t.save_profile_btn).clicked() {
                                            self.show_save_profile_popup =
                                                !self.show_save_profile_popup;
                                            if self.new_profile_name.is_empty() {
                                                self.new_profile_name = format!(
                                                    "{} ({} DPI)",
                                                    self.config.settings.file_format.label(),
                                                    self.config.settings.dpi
                                                );
                                            }
                                        }
                                    });
                                });

                                let selected_profile_title = self
                                    .config
                                    .selected_profile
                                    .and_then(|i| self.config.profiles.get(i))
                                    .map(|p| p.name.as_str())
                                    .unwrap_or(t.custom_profile);

                                let mut profile_to_apply: Option<usize> = None;
                                egui::ComboBox::from_id_salt("profile_combo")
                                    .width(full_w)
                                    .selected_text(
                                        RichText::new(selected_profile_title).size(13.0),
                                    )
                                    .show_ui(ui, |ui| {
                                        for (i, prof) in self.config.profiles.iter().enumerate() {
                                            if ui
                                                .selectable_label(
                                                    self.config.selected_profile == Some(i),
                                                    &prof.name,
                                                )
                                                .clicked()
                                            {
                                                profile_to_apply = Some(i);
                                            }
                                        }
                                    });

                                if let Some(idx) = profile_to_apply {
                                    if let Some(p) = self.config.profiles.get(idx) {
                                        self.config.settings = p.settings.clone();
                                        self.config.selected_profile = Some(idx);
                                        self.config.save();
                                    }
                                }

                                if self.show_save_profile_popup {
                                    Frame::NONE
                                        .fill(pal.card_bg)
                                        .stroke(Stroke::new(1.0_f32, pal.border))
                                        .corner_radius(CornerRadius::same(6))
                                        .inner_margin(Margin::same(10))
                                        .show(ui, |ui| {
                                            ui.label(
                                                RichText::new(t.new_profile_prompt)
                                                    .size(12.0)
                                                    .color(pal.text_secondary),
                                            );
                                            ui.add(
                                                egui::TextEdit::singleline(
                                                    &mut self.new_profile_name,
                                                )
                                                .desired_width(f32::INFINITY),
                                            );
                                            ui.horizontal(|ui| {
                                                if ui.button(t.create_btn).clicked() {
                                                    let trimmed =
                                                        self.new_profile_name.trim().to_string();
                                                    if !trimmed.is_empty() {
                                                        self.config.profiles.push(ScanProfile {
                                                            name: trimmed,
                                                            settings: self.config.settings.clone(),
                                                        });
                                                        self.config.selected_profile =
                                                            Some(self.config.profiles.len() - 1);
                                                        self.config.save();
                                                        self.new_profile_name.clear();
                                                        self.show_save_profile_popup = false;
                                                    }
                                                }
                                                if ui.button(t.cancel_btn).clicked() {
                                                    self.show_save_profile_popup = false;
                                                }
                                            });
                                        });
                                }

                                ui.separator();

                                let mut settings_changed = false;

                                // Source
                                field_label(ui, t.source_label, pal);
                                let (can_feeder, can_duplex) = self
                                    .devices
                                    .get(self.selected_device_idx)
                                    .map(|d| (d.supports_feeder, d.supports_duplex))
                                    .unwrap_or((true, true));
                                egui::ComboBox::from_id_salt("source_combo")
                                    .width(full_w)
                                    .selected_text(
                                        RichText::new(self.config.settings.source.label(lang))
                                            .size(13.5),
                                    )
                                    .show_ui(ui, |ui| {
                                        for src in ScanSource::ALL {
                                            let supported = match src {
                                                ScanSource::Flatbed => true,
                                                ScanSource::Feeder => can_feeder,
                                                ScanSource::Duplex => can_duplex,
                                            };
                                            if supported
                                                && ui
                                                    .selectable_value(
                                                        &mut self.config.settings.source,
                                                        src,
                                                        src.label(lang),
                                                    )
                                                    .changed()
                                            {
                                                settings_changed = true;
                                            }
                                        }
                                    });

                                // File Type
                                field_label(ui, t.file_type_label, pal);
                                egui::ComboBox::from_id_salt("filetype_combo")
                                    .width(full_w)
                                    .selected_text(
                                        RichText::new(self.config.settings.file_format.label())
                                            .size(13.5),
                                    )
                                    .show_ui(ui, |ui| {
                                        for fmt in FileFormat::ALL {
                                            if ui
                                                .selectable_value(
                                                    &mut self.config.settings.file_format,
                                                    fmt,
                                                    fmt.label(),
                                                )
                                                .changed()
                                            {
                                                settings_changed = true;
                                            }
                                        }
                                    });

                                // PDF Compression & OCR options when PDF is selected
                                if self.config.settings.file_format == FileFormat::Pdf {
                                    ui.horizontal(|ui| {
                                        field_label(ui, t.pdf_quality_label, pal);
                                        if !self.pages.is_empty() {
                                            let kb = estimate_export_size_kb(
                                                &self.pages,
                                                FileFormat::Pdf,
                                                self.config.pdf_quality,
                                            );
                                            let sz = if kb >= 1024 {
                                                format!("~{:.1} Mo", kb as f64 / 1024.0)
                                            } else {
                                                format!("~{kb} Ko")
                                            };
                                            ui.with_layout(
                                                Layout::right_to_left(Align::Center),
                                                |ui| {
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "{}: {sz}",
                                                            t.est_size_label
                                                        ))
                                                        .size(11.0)
                                                        .color(pal.text_secondary),
                                                    );
                                                },
                                            );
                                        }
                                    });
                                    egui::ComboBox::from_id_salt("pdf_quality_combo")
                                        .width(full_w)
                                        .selected_text(
                                            RichText::new(self.config.pdf_quality.label(lang))
                                                .size(13.0),
                                        )
                                        .show_ui(ui, |ui| {
                                            for q in PdfQuality::ALL {
                                                if ui
                                                    .selectable_value(
                                                        &mut self.config.pdf_quality,
                                                        q,
                                                        q.label(lang),
                                                    )
                                                    .changed()
                                                {
                                                    self.config.save();
                                                }
                                            }
                                        });

                                    let mut ocr = self.config.ocr_enabled;
                                    if ui
                                        .checkbox(
                                            &mut ocr,
                                            RichText::new(t.ocr_checkbox)
                                                .size(12.5)
                                                .color(pal.text_primary),
                                        )
                                        .on_hover_text(t.ocr_tip)
                                        .changed()
                                    {
                                        self.config.ocr_enabled = ocr;
                                        self.config.save();
                                    }
                                }

                                // Multi-page & Ask Save As toggles
                                let mut append_mode = self.config.append_pages_mode;
                                if ui
                                    .checkbox(
                                        &mut append_mode,
                                        RichText::new(t.append_pages_checkbox)
                                            .size(12.5)
                                            .color(pal.text_primary),
                                    )
                                    .changed()
                                {
                                    self.config.append_pages_mode = append_mode;
                                    self.config.save();
                                }

                                let mut ask_save = self.config.ask_save_as;
                                if ui
                                    .checkbox(
                                        &mut ask_save,
                                        RichText::new(t.ask_save_as_checkbox)
                                            .size(12.5)
                                            .color(pal.text_primary),
                                    )
                                    .changed()
                                {
                                    self.config.ask_save_as = ask_save;
                                    self.config.save();
                                }

                                // Color mode & DPI
                                field_label(ui, t.color_mode_label, pal);
                                egui::ComboBox::from_id_salt("colormode_combo")
                                    .width(full_w)
                                    .selected_text(
                                        RichText::new(self.config.settings.color_mode.label(lang))
                                            .size(13.5),
                                    )
                                    .show_ui(ui, |ui| {
                                        for cm in ColorMode::ALL {
                                            if ui
                                                .selectable_value(
                                                    &mut self.config.settings.color_mode,
                                                    cm,
                                                    cm.label(lang),
                                                )
                                                .changed()
                                            {
                                                settings_changed = true;
                                            }
                                        }
                                    });

                                field_label(ui, t.resolution_label, pal);
                                let default_dpis = [75u32, 100, 150, 200, 300, 600, 1200];
                                let dpis: &[u32] = self
                                    .devices
                                    .get(self.selected_device_idx)
                                    .map(|d| d.supported_dpis.as_slice())
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or(&default_dpis);
                                egui::ComboBox::from_id_salt("dpi_combo")
                                    .width(full_w)
                                    .selected_text(
                                        RichText::new(format!("{} DPI", self.config.settings.dpi))
                                            .size(13.5),
                                    )
                                    .show_ui(ui, |ui| {
                                        for &dpi in dpis {
                                            if ui
                                                .selectable_value(
                                                    &mut self.config.settings.dpi,
                                                    dpi,
                                                    format!("{dpi} DPI"),
                                                )
                                                .changed()
                                            {
                                                settings_changed = true;
                                            }
                                        }
                                    });

                                // Collapsible "Afficher plus"
                                ui.add_space(2.0);
                                let toggle_label = if self.config.show_more {
                                    t.show_less
                                } else {
                                    t.show_more
                                };
                                if ui
                                    .add(
                                        egui::Label::new(
                                            RichText::new(toggle_label)
                                                .size(13.0)
                                                .color(pal.accent),
                                        )
                                        .sense(Sense::click()),
                                    )
                                    .on_hover_cursor(CursorIcon::PointingHand)
                                    .clicked()
                                {
                                    self.config.show_more = !self.config.show_more;
                                    self.config.save();
                                }

                                if self.config.show_more {
                                    ui.add_space(2.0);

                                    field_label(ui, t.paper_size_label, pal);
                                    egui::ComboBox::from_id_salt("papersize_combo")
                                        .width(full_w)
                                        .selected_text(
                                            RichText::new(
                                                self.config.settings.paper_size.label(lang),
                                            )
                                            .size(13.0),
                                        )
                                        .show_ui(ui, |ui| {
                                            for ps in PaperSize::ALL {
                                                if ui
                                                    .selectable_value(
                                                        &mut self.config.settings.paper_size,
                                                        ps,
                                                        ps.label(lang),
                                                    )
                                                    .changed()
                                                {
                                                    settings_changed = true;
                                                }
                                            }
                                        });

                                    // Brightness
                                    ui.horizontal(|ui| {
                                        field_label(ui, t.brightness_label, pal);
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                if self.config.settings.brightness != 0
                                                    && ui.small_button("0").clicked()
                                                {
                                                    self.config.settings.brightness = 0;
                                                    settings_changed = true;
                                                }
                                                ui.label(
                                                    RichText::new(format!(
                                                        "{:+}",
                                                        self.config.settings.brightness
                                                    ))
                                                    .size(12.0)
                                                    .color(pal.text_secondary),
                                                );
                                            },
                                        );
                                    });
                                    if ui
                                        .add(
                                            egui::Slider::new(
                                                &mut self.config.settings.brightness,
                                                -100..=100,
                                            )
                                            .show_value(false),
                                        )
                                        .changed()
                                    {
                                        settings_changed = true;
                                    }

                                    // Contrast
                                    ui.horizontal(|ui| {
                                        field_label(ui, t.contrast_label, pal);
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                if self.config.settings.contrast != 0
                                                    && ui.small_button("0").clicked()
                                                {
                                                    self.config.settings.contrast = 0;
                                                    settings_changed = true;
                                                }
                                                ui.label(
                                                    RichText::new(format!(
                                                        "{:+}",
                                                        self.config.settings.contrast
                                                    ))
                                                    .size(12.0)
                                                    .color(pal.text_secondary),
                                                );
                                            },
                                        );
                                    });
                                    if ui
                                        .add(
                                            egui::Slider::new(
                                                &mut self.config.settings.contrast,
                                                -100..=100,
                                            )
                                            .show_value(false),
                                        )
                                        .changed()
                                    {
                                        settings_changed = true;
                                    }

                                    // File name prefix
                                    field_label(ui, t.file_prefix_label, pal);
                                    if ui
                                        .add(
                                            egui::TextEdit::singleline(
                                                &mut self.config.file_prefix,
                                            )
                                            .desired_width(full_w),
                                        )
                                        .changed()
                                    {
                                        self.config.save();
                                    }

                                    // Destination folder + recent 5 folders
                                    field_label(ui, t.save_folder_label, pal);
                                    let folder_display =
                                        self.config.output_folder.to_string_lossy().to_string();
                                    ui.label(
                                        RichText::new(&folder_display)
                                            .size(11.5)
                                            .color(pal.text_secondary),
                                    );
                                    ui.horizontal(|ui| {
                                        if ui.button(t.choose_folder_btn).clicked() {
                                            if let Some(chosen) =
                                                pick_folder_dialog(&self.config.output_folder)
                                            {
                                                self.config.output_folder = chosen.clone();
                                                self.config.push_recent_folder(chosen);
                                                self.config.save();
                                            }
                                        }
                                        if ui.button(t.open_folder_short).clicked() {
                                            let _ =
                                                std::fs::create_dir_all(&self.config.output_folder);
                                            open_file_in_windows(&self.config.output_folder);
                                        }
                                    });

                                    if !self.config.recent_folders.is_empty() {
                                        let mut picked_recent: Option<PathBuf> = None;
                                        egui::ComboBox::from_id_salt("recent_folders_combo")
                                            .width(full_w)
                                            .selected_text(
                                                RichText::new(t.recent_folders_label).size(12.0),
                                            )
                                            .show_ui(ui, |ui| {
                                                for rf in &self.config.recent_folders {
                                                    let lbl = rf.to_string_lossy().to_string();
                                                    if ui
                                                        .selectable_label(
                                                            rf == &self.config.output_folder,
                                                            lbl,
                                                        )
                                                        .clicked()
                                                    {
                                                        picked_recent = Some(rf.clone());
                                                    }
                                                }
                                            });
                                        if let Some(rf) = picked_recent {
                                            self.config.output_folder = rf;
                                            self.config.save();
                                        }
                                    }

                                    ui.separator();

                                    // Language selector (FR / EN / ES / DE)
                                    field_label(ui, t.language_label, pal);
                                    let mut chosen_lang = self.config.language;
                                    egui::ComboBox::from_id_salt("language_combo")
                                        .width(full_w)
                                        .selected_text(
                                            RichText::new(chosen_lang.native_name()).size(13.0),
                                        )
                                        .show_ui(ui, |ui| {
                                            for l in Language::ALL {
                                                ui.selectable_value(
                                                    &mut chosen_lang,
                                                    l,
                                                    l.native_name(),
                                                );
                                            }
                                        });
                                    if chosen_lang != self.config.language {
                                        self.config.language = chosen_lang;
                                        self.config.save();
                                    }

                                    // Startup update check & Auto-whiten toggles
                                    let mut auto_wh = self.config.whiten_enabled;
                                    if ui
                                        .checkbox(
                                            &mut auto_wh,
                                            RichText::new(t.auto_whiten_checkbox)
                                                .size(12.0)
                                                .color(pal.text_primary),
                                        )
                                        .changed()
                                    {
                                        self.config.whiten_enabled = auto_wh;
                                        self.config.save();
                                    }

                                    let mut chk_upd = self.config.check_updates_on_startup;
                                    if ui
                                        .checkbox(
                                            &mut chk_upd,
                                            RichText::new(t.check_updates_startup)
                                                .size(12.0)
                                                .color(pal.text_primary),
                                        )
                                        .changed()
                                    {
                                        self.config.check_updates_on_startup = chk_upd;
                                        self.config.save();
                                    }
                                }

                                if settings_changed {
                                    self.config.selected_profile = None;
                                    self.config.save();
                                }
                            });
                    });
            });
    }

    fn render_right_thumbnails_panel(&mut self, ctx: &egui::Context) {
        if self.pages.is_empty() {
            return;
        }
        let pal = self.palette;
        let t = tr(self.config.language);

        let win_w = ctx.screen_rect().width();
        let thumb_panel_w = if win_w < 920.0 { 116.0 } else { 142.0 };

        egui::SidePanel::right("pages_thumbnail_panel")
            .resizable(false)
            .exact_width(thumb_panel_w)
            .frame(
                Frame::NONE
                    .fill(pal.sidebar_bg)
                    .stroke(Stroke::new(1.0_f32, pal.divider)),
            )
            .show(ctx, |ui| {
                Frame::NONE
                    .inner_margin(Margin::symmetric(10, 10))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("{} ({})", t.pages_panel_title, self.pages.len()))
                                    .size(13.0)
                                    .strong()
                                    .color(pal.text_primary),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if self.pages.len() > 1
                                    && ui
                                        .small_button("🗑")
                                        .on_hover_text(t.clear_all)
                                        .clicked()
                                {
                                    self.pages.clear();
                                    self.current_page_idx = 0;
                                    self.cached_texture = None;
                                    self.thumb_cache.clear();
                                }
                            });
                        });
                        ui.separator();

                        let mut select_idx: Option<usize> = None;
                        let mut swap_indices: Option<(usize, usize)> = None;
                        let mut remove_idx: Option<usize> = None;
                        let total = self.pages.len();

                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 10.0;
                                for idx in 0..total {
                                    let is_selected = idx == self.current_page_idx;
                                    let thumb_tex = Self::ensure_thumb_texture(
                                        &mut self.thumb_cache,
                                        ctx,
                                        &self.pages[idx],
                                    );
                                    let (ow, oh) = self.pages[idx].oriented_dimensions();
                                    let aspect = (ow as f32 / oh.max(1) as f32).clamp(0.45, 1.8);
                                    let disp_w = (ui.available_width() - 14.0).clamp(74.0, 104.0);
                                    let disp_h = (disp_w / aspect).clamp(56.0, 138.0);

                                    let border_col = if is_selected { pal.accent } else { pal.border };
                                    let border_w = if is_selected { 2.0_f32 } else { 1.0_f32 };

                                    Frame::NONE
                                        .fill(pal.card_bg)
                                        .stroke(Stroke::new(border_w, border_col))
                                        .corner_radius(CornerRadius::same(6))
                                        .inner_margin(Margin::same(6))
                                        .show(ui, |ui| {
                                            ui.vertical_centered(|ui| {
                                                let img_resp = ui
                                                    .add(
                                                        egui::Image::new((
                                                            thumb_tex.id(),
                                                            Vec2::new(disp_w, disp_h),
                                                        ))
                                                        .sense(Sense::click()),
                                                    )
                                                    .on_hover_cursor(CursorIcon::PointingHand);
                                                if img_resp.clicked() {
                                                    select_idx = Some(idx);
                                                }

                                                ui.horizontal(|ui| {
                                                    ui.label(
                                                        RichText::new(format!("#{}", idx + 1))
                                                            .size(11.0)
                                                            .strong()
                                                            .color(if is_selected {
                                                                pal.accent
                                                            } else {
                                                                pal.text_secondary
                                                            }),
                                                    );
                                                    ui.with_layout(
                                                        Layout::right_to_left(Align::Center),
                                                        |ui| {
                                                            if ui.small_button(RichText::new("×").size(14.5).strong()).clicked() {
                                                                remove_idx = Some(idx);
                                                            }
                                                            if idx + 1 < total
                                                                && ui.small_button("▼").clicked()
                                                            {
                                                                swap_indices = Some((idx, idx + 1));
                                                            }
                                                            if idx > 0
                                                                && ui.small_button("▲").clicked()
                                                            {
                                                                swap_indices = Some((idx, idx - 1));
                                                            }
                                                        },
                                                    );
                                                });
                                            });
                                        });
                                }
                            });

                        if let Some(i) = select_idx {
                            self.current_page_idx = i;
                            self.reset_view();
                        }
                        if let Some((a, b)) = swap_indices {
                            self.pages.swap(a, b);
                            if self.current_page_idx == a {
                                self.current_page_idx = b;
                            } else if self.current_page_idx == b {
                                self.current_page_idx = a;
                            }
                        }
                        if let Some(i) = remove_idx {
                            let removed = self.pages.remove(i);
                            self.evict_page_thumb(removed.id);
                            if self.current_page_idx >= self.pages.len() {
                                self.current_page_idx = self.pages.len().saturating_sub(1);
                            }
                            self.cached_texture = None;
                        }
                    });
            });
    }

    fn render_right_workspace(&mut self, ctx: &egui::Context) {
        let pal = self.palette;
        let t = tr(self.config.language);

        // Accept drag & drop image files anywhere on the window
        let dropped_paths: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if !dropped_paths.is_empty() && !self.is_scanning {
            self.import_image_paths(dropped_paths);
        }

        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(pal.canvas_bg))
            .show(ctx, |ui| {
                // Responsive Flex Top Command Toolbar (with consolidated "Édition ▾" menu so buttons never clip)
                egui::TopBottomPanel::top("preview_top_toolbar")
                    .resizable(false)
                    .frame(
                        Frame::NONE
                            .fill(pal.toolbar_bg)
                            .inner_margin(Margin::symmetric(12, 8))
                            .stroke(Stroke::new(1.0_f32, pal.divider)),
                    )
                    .show_inside(ui, |ui| {
                        let has_page = !self.pages.is_empty();
                        let busy = self.is_busy();

                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);

                            // Consolidated "Édition ▾" dropdown menu for all PDF / Page editing tools
                            ui.add_enabled_ui(has_page && !busy, |ui| {
                                ui.menu_button(
                                    RichText::new(t.edit_menu)
                                        .size(13.0)
                                        .strong()
                                        .color(pal.text_primary),
                                    |ui| {
                                        ui.set_min_width(230.0);

                                        if ui.button(t.rotate_left).clicked() {
                                            let mut evict_id = None;
                                            if let Some(p) =
                                                self.pages.get_mut(self.current_page_idx)
                                            {
                                                p.rotation_steps = (p.rotation_steps + 3) % 4;
                                                evict_id = Some(p.id);
                                                self.cached_texture = None;
                                            }
                                            if let Some(id) = evict_id {
                                                self.evict_page_thumb(id);
                                            }
                                            ui.close_menu();
                                        }
                                        if ui.button(t.rotate_right).clicked() {
                                            let mut evict_id = None;
                                            if let Some(p) =
                                                self.pages.get_mut(self.current_page_idx)
                                            {
                                                p.rotation_steps = (p.rotation_steps + 1) % 4;
                                                evict_id = Some(p.id);
                                                self.cached_texture = None;
                                            }
                                            if let Some(id) = evict_id {
                                                self.evict_page_thumb(id);
                                            }
                                            ui.close_menu();
                                        }

                                        ui.separator();

                                        // Auto-Crop
                                        if ui.button(t.auto_crop).clicked() {
                                            if let Some(p) =
                                                self.pages.get_mut(self.current_page_idx)
                                            {
                                                let oriented = p.rotated_image();
                                                p.crop = auto_crop_rect(&oriented);
                                            }
                                            ui.close_menu();
                                        }

                                        // Auto-Deskew with visual feedback toast
                                        if ui.button(t.deskew).clicked() {
                                            let mut evict_id = None;
                                            let mut toast_msg = None;
                                            if let Some(p) =
                                                self.pages.get_mut(self.current_page_idx)
                                            {
                                                let (fixed, deg) = auto_deskew(&p.original);
                                                if deg.abs() >= 0.24 {
                                                    p.original = fixed;
                                                    p.revision = p.revision.wrapping_add(1);
                                                    evict_id = Some(p.id);
                                                    self.cached_texture = None;
                                                    toast_msg = Some(format!(
                                                        "{} {:+.2}°",
                                                        t.deskew_applied_prefix, deg
                                                    ));
                                                } else {
                                                    toast_msg =
                                                        Some(t.deskew_already_straight.to_string());
                                                }
                                            }
                                            if let Some(id) = evict_id {
                                                self.evict_page_thumb(id);
                                            }
                                            if let Some(msg) = toast_msg {
                                                self.toast = Some(ToastBanner {
                                                    title: msg,
                                                    saved_path: None,
                                                    created_at: Instant::now(),
                                                });
                                            }
                                            ui.close_menu();
                                        }

                                        // Reset Crop
                                        let has_custom_crop = self
                                            .pages
                                            .get(self.current_page_idx)
                                            .map(|p| !p.crop.is_full())
                                            .unwrap_or(false);
                                        if ui
                                            .add_enabled(
                                                has_custom_crop,
                                                egui::Button::new(t.full_page),
                                            )
                                            .clicked()
                                        {
                                            if let Some(p) =
                                                self.pages.get_mut(self.current_page_idx)
                                            {
                                                p.crop = CropRect::default();
                                            }
                                            ui.close_menu();
                                        }

                                        ui.separator();

                                        // Background Whitening toggle + live intensity slider inside menu
                                        let mut whiten_on = self
                                            .pages
                                            .get(self.current_page_idx)
                                            .map(|p| p.whiten_level > 0)
                                            .unwrap_or(false);
                                        let whiten_lbl = if whiten_on {
                                            t.whiten_on
                                        } else {
                                            t.whiten_off
                                        };
                                        if ui.checkbox(&mut whiten_on, whiten_lbl).changed() {
                                            let strength = self.config.whiten_strength.max(20);
                                            let mut evict_id = None;
                                            if let Some(p) =
                                                self.pages.get_mut(self.current_page_idx)
                                            {
                                                p.whiten_level =
                                                    if whiten_on { strength } else { 0 };
                                                evict_id = Some(p.id);
                                                self.cached_texture = None;
                                            }
                                            if let Some(id) = evict_id {
                                                self.evict_page_thumb(id);
                                            }
                                        }
                                        if whiten_on {
                                            let mut lvl = self
                                                .pages
                                                .get(self.current_page_idx)
                                                .map(|p| p.whiten_level)
                                                .unwrap_or(55);
                                            if ui
                                                .add(
                                                    egui::Slider::new(&mut lvl, 10..=100)
                                                        .suffix("%"),
                                                )
                                                .changed()
                                            {
                                                let mut evict_id = None;
                                                if let Some(p) =
                                                    self.pages.get_mut(self.current_page_idx)
                                                {
                                                    p.whiten_level = lvl;
                                                    evict_id = Some(p.id);
                                                    self.cached_texture = None;
                                                }
                                                if let Some(id) = evict_id {
                                                    self.evict_page_thumb(id);
                                                }
                                                self.config.whiten_strength = lvl;
                                            }
                                        }

                                        // Crisp Document Text mode
                                        let mut is_enhanced = self
                                            .pages
                                            .get(self.current_page_idx)
                                            .map(|p| p.enhance_text)
                                            .unwrap_or(false);
                                        if ui.checkbox(&mut is_enhanced, t.enhance_text).changed() {
                                            let mut evict_id = None;
                                            if let Some(p) =
                                                self.pages.get_mut(self.current_page_idx)
                                            {
                                                p.enhance_text = is_enhanced;
                                                evict_id = Some(p.id);
                                                self.cached_texture = None;
                                            }
                                            if let Some(id) = evict_id {
                                                self.evict_page_thumb(id);
                                            }
                                        }

                                        ui.separator();

                                        // Copy image to clipboard
                                        if ui.button(t.copy_clipboard).clicked() {
                                            if let Some(p) = self.pages.get(self.current_page_idx) {
                                                let final_img = p.final_processed_image();
                                                match copy_image_to_clipboard(&final_img) {
                                                    Ok(()) => {
                                                        self.toast = Some(ToastBanner {
                                                            title: t.copied_toast.to_string(),
                                                            saved_path: None,
                                                            created_at: Instant::now(),
                                                        });
                                                    }
                                                    Err(err) => {
                                                        self.error_banner = Some(err);
                                                    }
                                                }
                                            }
                                            ui.close_menu();
                                        }

                                        // Copy OCR text to clipboard (async)
                                        if ui
                                            .button(t.copy_ocr_btn)
                                            .on_hover_text(t.copy_ocr_tip)
                                            .clicked()
                                        {
                                            self.start_copy_ocr_text(ctx);
                                            ui.close_menu();
                                        }
                                    },
                                );
                            });

                            // Import existing images button
                            if ui
                                .add_enabled(!busy, egui::Button::new(t.import_btn))
                                .clicked()
                            {
                                let picked = pick_image_files_dialog(&self.config.output_folder);
                                if !picked.is_empty() {
                                    self.import_image_paths(picked);
                                }
                            }

                            // Compact Zoom controls when a page is loaded
                            if has_page {
                                if ui.small_button("−").clicked() {
                                    self.zoom = (self.zoom / 1.25).clamp(0.5, 4.0);
                                }
                                ui.label(
                                    RichText::new(format!("{:.0}%", self.zoom * 100.0))
                                        .size(12.0)
                                        .color(pal.text_secondary),
                                );
                                if ui.small_button("+").clicked() {
                                    self.zoom = (self.zoom * 1.25).clamp(0.5, 4.0);
                                }
                                if (self.zoom - 1.0).abs() > 0.02 || self.pan.length() > 1.0 {
                                    if ui.small_button(t.zoom_fit).clicked() {
                                        self.reset_view();
                                    }
                                }
                            }

                            // Primary Save button (flows cleanly with flex wrap so it is NEVER clipped!)
                            if has_page && !busy {
                                let save_label = format!(
                                    "{} {}",
                                    t.save_as_btn_prefix,
                                    self.config.settings.file_format.label()
                                );
                                let save_btn = egui::Button::new(
                                    RichText::new(save_label)
                                        .size(13.0)
                                        .strong()
                                        .color(pal.accent_text),
                                )
                                .fill(pal.accent)
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(5));

                                if ui.add(save_btn).clicked() {
                                    self.save_document_now(ctx);
                                }
                            }

                            // Theme toggle (stays accessible even at very small widths!)
                            let theme_icon = match self.config.theme {
                                ThemePreference::System => t.theme_system,
                                ThemePreference::Light => t.theme_light,
                                ThemePreference::Dark => t.theme_dark,
                            };
                            if ui.button(RichText::new(theme_icon).size(12.5)).clicked() {
                                self.config.theme = match self.config.theme {
                                    ThemePreference::System => ThemePreference::Light,
                                    ThemePreference::Light => ThemePreference::Dark,
                                    ThemePreference::Dark => ThemePreference::System,
                                };
                                self.config.save();
                            }
                        });
                    });

                // Assisted ID Card Mode Banner
                let mut trigger_id_back = false;
                let mut cancel_id_mode = false;
                if !matches!(self.id_card_flow, IdCardFlow::Inactive) {
                    Frame::NONE
                        .fill(if pal.is_dark {
                            Color32::from_rgb(35, 52, 42)
                        } else {
                            Color32::from_rgb(228, 247, 232)
                        })
                        .inner_margin(Margin::symmetric(16, 9))
                        .stroke(Stroke::new(1.0_f32, pal.accent))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                match &self.id_card_flow {
                                    IdCardFlow::WaitingForFront => {
                                        ui.label(
                                            RichText::new(t.id_card_step1_banner)
                                                .size(13.0)
                                                .strong()
                                                .color(pal.text_primary),
                                        );
                                    }
                                    IdCardFlow::WaitingForBack(_) => {
                                        ui.label(
                                            RichText::new(t.id_card_step2_banner)
                                                .size(13.0)
                                                .strong()
                                                .color(pal.text_primary),
                                        );
                                        if ui
                                            .add_enabled(
                                                !self.is_scanning,
                                                egui::Button::new(
                                                    RichText::new(t.id_card_scan_back_btn)
                                                        .strong()
                                                        .color(pal.accent_text),
                                                )
                                                .fill(pal.accent),
                                            )
                                            .clicked()
                                        {
                                            trigger_id_back = true;
                                        }
                                    }
                                    IdCardFlow::Inactive => {}
                                }
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui.small_button(t.cancel_btn).clicked() {
                                        cancel_id_mode = true;
                                    }
                                });
                            });
                        });
                }
                if cancel_id_mode {
                    self.id_card_flow = IdCardFlow::Inactive;
                }
                if trigger_id_back {
                    self.trigger_scan(false);
                }

                // GitHub Update Banner
                let mut start_update_dl: Option<UpdateInfo> = None;
                let mut open_update_url: Option<String> = None;
                let mut dismiss_update = false;
                if let Some(info) = &self.available_update {
                    if !self.update_banner_dismissed {
                        Frame::NONE
                            .fill(if pal.is_dark {
                                Color32::from_rgb(24, 52, 78)
                            } else {
                                Color32::from_rgb(227, 242, 253)
                            })
                            .inner_margin(Margin::symmetric(16, 9))
                            .stroke(Stroke::new(1.0_f32, pal.accent))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!(
                                            "🚀 {} {}",
                                            t.update_available, info.tag_name
                                        ))
                                        .size(13.0)
                                        .strong()
                                        .color(pal.text_primary),
                                    );
                                    if self.is_downloading_update {
                                        ui.label(
                                            RichText::new(t.downloading_update)
                                                .size(12.5)
                                                .color(pal.text_secondary),
                                        );
                                    } else if info.installer_url.is_some() {
                                        let dl_btn = egui::Button::new(
                                            RichText::new(t.update_now_btn)
                                                .size(12.5)
                                                .strong()
                                                .color(pal.accent_text),
                                        )
                                        .fill(pal.accent)
                                        .stroke(Stroke::NONE)
                                        .corner_radius(CornerRadius::same(4));
                                        if ui.add(dl_btn).clicked() {
                                            start_update_dl = Some(info.clone());
                                        }
                                    }
                                    if ui.button(t.view_github_btn).clicked() {
                                        open_update_url = Some(info.html_url.clone());
                                    }
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui.small_button(RichText::new("×").size(14.5).strong()).clicked() {
                                            dismiss_update = true;
                                        }
                                    });
                                });
                            });
                    }
                }
                if let Some(info) = start_update_dl {
                    self.is_downloading_update = true;
                    self.updater.download_installer(info);
                }
                if let Some(url) = open_update_url {
                    open_file_in_windows(std::path::Path::new(&url));
                }
                if dismiss_update {
                    self.update_banner_dismissed = true;
                }

                // Error banner
                let mut dismiss_error = false;
                if let Some(err) = &self.error_banner {
                    Frame::NONE
                        .fill(if pal.is_dark {
                            Color32::from_rgb(68, 30, 32)
                        } else {
                            Color32::from_rgb(253, 231, 233)
                        })
                        .inner_margin(Margin::symmetric(16, 10))
                        .stroke(Stroke::new(1.0_f32, pal.danger))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("⚠").size(15.0).color(pal.danger));
                                ui.label(RichText::new(err).size(13.0).color(pal.text_primary));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui.small_button(RichText::new("×").size(14.5).strong()).clicked() {
                                        dismiss_error = true;
                                    }
                                });
                            });
                        });
                }
                if dismiss_error {
                    self.error_banner = None;
                }

                // Main canvas
                let canvas_rect = ui.available_rect_before_wrap();
                if self.pages.is_empty() {
                    self.draw_empty_state(ui, canvas_rect);
                } else {
                    self.draw_page_and_crop_canvas(ctx, ui, canvas_rect);
                }

                if self.is_busy() {
                    self.draw_scanning_overlay(ui, canvas_rect);
                }

                self.draw_saved_toast(ui, canvas_rect);
            });
    }

    fn draw_empty_state(&self, ui: &mut egui::Ui, rect: Rect) {
        let pal = self.palette;
        let t = tr(self.config.language);
        let painter = ui.painter_at(rect);
        let center = rect.center() - Vec2::new(0.0, 26.0);

        let icon_rect =
            Rect::from_center_size(center - Vec2::new(0.0, 38.0), Vec2::new(112.0, 88.0));
        let stroke_col = if pal.is_dark {
            Color32::from_rgb(105, 112, 122)
        } else {
            Color32::from_rgb(168, 176, 186)
        };
        let fill_col = if pal.is_dark {
            Color32::from_rgb(35, 37, 40)
        } else {
            Color32::from_rgb(238, 242, 246)
        };

        let base_rect = Rect::from_min_max(
            Pos2::new(icon_rect.left(), icon_rect.center().y - 4.0),
            Pos2::new(icon_rect.right(), icon_rect.bottom()),
        );
        painter.rect(
            base_rect,
            CornerRadius::same(8),
            fill_col,
            Stroke::new(2.0_f32, stroke_col),
            StrokeKind::Inside,
        );

        let sheet_rect = Rect::from_center_size(
            Pos2::new(icon_rect.center().x, icon_rect.center().y - 12.0),
            Vec2::new(56.0, 66.0),
        );
        painter.rect(
            sheet_rect,
            CornerRadius::same(4),
            pal.card_bg,
            Stroke::new(2.0_f32, pal.accent),
            StrokeKind::Inside,
        );

        for i in 0..4 {
            let y = sheet_rect.top() + 15.0 + i as f32 * 11.0;
            let w = if i == 3 { 24.0 } else { 36.0 };
            painter.line_segment(
                [
                    Pos2::new(sheet_rect.left() + 10.0, y),
                    Pos2::new(sheet_rect.left() + 10.0 + w, y),
                ],
                Stroke::new(2.0_f32, stroke_col),
            );
        }

        let beam_y = sheet_rect.center().y + 3.0;
        painter.line_segment(
            [
                Pos2::new(base_rect.left() + 10.0, beam_y),
                Pos2::new(base_rect.right() - 10.0, beam_y),
            ],
            Stroke::new(2.5_f32, pal.accent),
        );

        painter.text(
            center + Vec2::new(0.0, 32.0),
            Align2::CENTER_TOP,
            t.empty_title,
            FontId::proportional(18.0),
            pal.text_primary,
        );
        painter.text(
            center + Vec2::new(0.0, 60.0),
            Align2::CENTER_TOP,
            t.empty_subtitle,
            FontId::proportional(13.5),
            pal.text_secondary,
        );
        painter.text(
            center + Vec2::new(0.0, 84.0),
            Align2::CENTER_TOP,
            t.empty_drop_hint,
            FontId::proportional(12.0),
            pal.text_secondary,
        );
    }

    fn draw_page_and_crop_canvas(&mut self, ctx: &egui::Context, ui: &mut egui::Ui, area: Rect) {
        let Some(tex) = self.ensure_current_texture(ctx) else {
            return;
        };
        let Some(page) = self.pages.get(self.current_page_idx) else {
            return;
        };

        let pal = self.palette;
        let t = tr(self.config.language);
        let (img_w, img_h) = page.oriented_dimensions();
        let current_crop = page.crop;
        let (mm_w, mm_h) = page.cropped_physical_mm();
        let dpi = page.dpi;
        let is_preview_only = page.is_preview_only;

        let response = ui.allocate_rect(area, Sense::click_and_drag());

        // Ctrl + Mouse Wheel zoom
        if response.hovered() {
            let (ctrl, scroll_y) = ctx.input(|i| (i.modifiers.ctrl, i.smooth_scroll_delta.y));
            if ctrl && scroll_y.abs() > 0.1 {
                let factor = (1.0 + scroll_y * 0.0025).clamp(0.75, 1.35);
                self.zoom = (self.zoom * factor).clamp(0.5, 4.0);
            }
            // Middle or right mouse drag to pan
            let (pan_btn, delta) = ctx.input(|i| {
                (
                    i.pointer.middle_down() || i.pointer.secondary_down(),
                    i.pointer.delta(),
                )
            });
            if pan_btn {
                self.pan += delta;
            }
        }

        let pad = 34.0;
        let avail_w = (area.width() - pad * 2.0).max(80.0);
        let avail_h = (area.height() - pad * 2.0 - 24.0).max(80.0);
        let base_scale = (avail_w / img_w as f32).min(avail_h / img_h as f32);
        let scale = base_scale * self.zoom;
        let disp_size = Vec2::new(img_w as f32 * scale, img_h as f32 * scale);

        // Clamp pan so the document can never drift completely off-screen
        let max_pan_x = (disp_size.x * 0.45).max(80.0);
        let max_pan_y = (disp_size.y * 0.45).max(80.0);
        self.pan.x = self.pan.x.clamp(-max_pan_x, max_pan_x);
        self.pan.y = self.pan.y.clamp(-max_pan_y, max_pan_y);

        let img_rect =
            Rect::from_center_size(area.center() - Vec2::new(0.0, 8.0) + self.pan, disp_size);

        let painter = ui.painter_at(area);

        // Drop shadow
        let shadow_rect = img_rect.translate(Vec2::new(0.0, 4.0)).expand(2.0);
        painter.rect_filled(
            shadow_rect,
            CornerRadius::same(3),
            Color32::from_black_alpha(if pal.is_dark { 100 } else { 32 }),
        );

        painter.image(
            tex.id(),
            img_rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
        painter.rect_stroke(
            img_rect,
            CornerRadius::ZERO,
            Stroke::new(1.0_f32, pal.border),
            StrokeKind::Outside,
        );

        // Crop overlay
        let crop_screen = Rect::from_min_max(
            Pos2::new(
                img_rect.left() + current_crop.left * img_rect.width(),
                img_rect.top() + current_crop.top * img_rect.height(),
            ),
            Pos2::new(
                img_rect.left() + current_crop.right * img_rect.width(),
                img_rect.top() + current_crop.bottom * img_rect.height(),
            ),
        );

        let mask_color = Color32::from_black_alpha(if pal.is_dark { 145 } else { 105 });
        if crop_screen.top() > img_rect.top() {
            painter.rect_filled(
                Rect::from_min_max(img_rect.min, Pos2::new(img_rect.right(), crop_screen.top())),
                CornerRadius::ZERO,
                mask_color,
            );
        }
        if crop_screen.bottom() < img_rect.bottom() {
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(img_rect.left(), crop_screen.bottom()),
                    img_rect.max,
                ),
                CornerRadius::ZERO,
                mask_color,
            );
        }
        if crop_screen.left() > img_rect.left() {
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(img_rect.left(), crop_screen.top()),
                    Pos2::new(crop_screen.left(), crop_screen.bottom()),
                ),
                CornerRadius::ZERO,
                mask_color,
            );
        }
        if crop_screen.right() < img_rect.right() {
            painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(crop_screen.right(), crop_screen.top()),
                    Pos2::new(img_rect.right(), crop_screen.bottom()),
                ),
                CornerRadius::ZERO,
                mask_color,
            );
        }

        if self.active_drag.is_some() || !current_crop.is_full() {
            let guide_stroke = Stroke::new(1.0_f32, Color32::from_white_alpha(110));
            for step in [1.0 / 3.0, 2.0 / 3.0] {
                let gx = crop_screen.left() + crop_screen.width() * step;
                let gy = crop_screen.top() + crop_screen.height() * step;
                painter.line_segment(
                    [
                        Pos2::new(gx, crop_screen.top()),
                        Pos2::new(gx, crop_screen.bottom()),
                    ],
                    guide_stroke,
                );
                painter.line_segment(
                    [
                        Pos2::new(crop_screen.left(), gy),
                        Pos2::new(crop_screen.right(), gy),
                    ],
                    guide_stroke,
                );
            }
        }

        painter.rect_stroke(
            crop_screen,
            CornerRadius::ZERO,
            Stroke::new(2.0_f32, pal.accent),
            StrokeKind::Inside,
        );

        let handles: [(CropDragHandle, Pos2, CursorIcon); 8] = [
            (
                CropDragHandle::TopLeft,
                crop_screen.left_top(),
                CursorIcon::ResizeNwSe,
            ),
            (
                CropDragHandle::Top,
                Pos2::new(crop_screen.center().x, crop_screen.top()),
                CursorIcon::ResizeVertical,
            ),
            (
                CropDragHandle::TopRight,
                crop_screen.right_top(),
                CursorIcon::ResizeNeSw,
            ),
            (
                CropDragHandle::Right,
                Pos2::new(crop_screen.right(), crop_screen.center().y),
                CursorIcon::ResizeHorizontal,
            ),
            (
                CropDragHandle::BottomRight,
                crop_screen.right_bottom(),
                CursorIcon::ResizeNwSe,
            ),
            (
                CropDragHandle::Bottom,
                Pos2::new(crop_screen.center().x, crop_screen.bottom()),
                CursorIcon::ResizeVertical,
            ),
            (
                CropDragHandle::BottomLeft,
                crop_screen.left_bottom(),
                CursorIcon::ResizeNeSw,
            ),
            (
                CropDragHandle::Left,
                Pos2::new(crop_screen.left(), crop_screen.center().y),
                CursorIcon::ResizeHorizontal,
            ),
        ];

        for (_, pos, _) in &handles {
            painter.circle(*pos, 6.5, Color32::WHITE, Stroke::new(2.2_f32, pal.accent));
        }

        let pointer_pos = response.hover_pos().or_else(|| ctx.pointer_interact_pos());
        let hit_radius = 13.0;

        if !self.is_scanning {
            if let Some(pos) = pointer_pos {
                if let Some((drag_kind, _, _)) = &self.active_drag {
                    ctx.set_cursor_icon(cursor_for_handle(*drag_kind));
                } else if let Some((_, _, cursor)) =
                    handles.iter().find(|(_, hp, _)| hp.distance(pos) <= hit_radius)
                {
                    ctx.set_cursor_icon(*cursor);
                } else if crop_screen.contains(pos) && !current_crop.is_full() {
                    ctx.set_cursor_icon(CursorIcon::Grab);
                }
            }

            if response.drag_started_by(egui::PointerButton::Primary) {
                if let Some(pos) = ctx.pointer_interact_pos() {
                    if let Some((h_kind, _, _)) =
                        handles.iter().find(|(_, hp, _)| hp.distance(pos) <= hit_radius)
                    {
                        self.active_drag = Some((*h_kind, pos, current_crop));
                    } else if crop_screen.contains(pos) && !current_crop.is_full() {
                        self.active_drag = Some((CropDragHandle::MoveInside, pos, current_crop));
                    }
                }
            }

            if response.dragged_by(egui::PointerButton::Primary) {
                if let (Some((kind, start_pos, start_crop)), Some(curr_pos)) =
                    (self.active_drag, ctx.pointer_interact_pos())
                {
                    let dx = (curr_pos.x - start_pos.x) / img_rect.width().max(1.0);
                    let dy = (curr_pos.y - start_pos.y) / img_rect.height().max(1.0);
                    let mut next = start_crop;

                    match kind {
                        CropDragHandle::TopLeft => {
                            next.left = (start_crop.left + dx).min(start_crop.right - 0.04);
                            next.top = (start_crop.top + dy).min(start_crop.bottom - 0.04);
                        }
                        CropDragHandle::Top => {
                            next.top = (start_crop.top + dy).min(start_crop.bottom - 0.04);
                        }
                        CropDragHandle::TopRight => {
                            next.right = (start_crop.right + dx).max(start_crop.left + 0.04);
                            next.top = (start_crop.top + dy).min(start_crop.bottom - 0.04);
                        }
                        CropDragHandle::Right => {
                            next.right = (start_crop.right + dx).max(start_crop.left + 0.04);
                        }
                        CropDragHandle::BottomRight => {
                            next.right = (start_crop.right + dx).max(start_crop.left + 0.04);
                            next.bottom = (start_crop.bottom + dy).max(start_crop.top + 0.04);
                        }
                        CropDragHandle::Bottom => {
                            next.bottom = (start_crop.bottom + dy).max(start_crop.top + 0.04);
                        }
                        CropDragHandle::BottomLeft => {
                            next.left = (start_crop.left + dx).min(start_crop.right - 0.04);
                            next.bottom = (start_crop.bottom + dy).max(start_crop.top + 0.04);
                        }
                        CropDragHandle::Left => {
                            next.left = (start_crop.left + dx).min(start_crop.right - 0.04);
                        }
                        CropDragHandle::MoveInside => {
                            let w = start_crop.width_norm();
                            let h = start_crop.height_norm();
                            let nl = (start_crop.left + dx).clamp(0.0, 1.0 - w);
                            let nt = (start_crop.top + dy).clamp(0.0, 1.0 - h);
                            next = CropRect {
                                left: nl,
                                top: nt,
                                right: nl + w,
                                bottom: nt + h,
                            };
                        }
                    }

                    if let Some(p) = self.pages.get_mut(self.current_page_idx) {
                        p.crop = next.clamped();
                    }
                }
            }

            if response.drag_stopped() {
                self.active_drag = None;
            }
        }

        let status_prefix = if is_preview_only {
            format!("{} • ", t.preview_mode_hint)
        } else {
            String::new()
        };
        let info_text = format!(
            "{status_prefix}{:.0} × {:.0} mm  •  {} × {} px  •  {} DPI  ({})",
            mm_w,
            mm_h,
            (img_w as f32 * current_crop.width_norm()).round() as u32,
            (img_h as f32 * current_crop.height_norm()).round() as u32,
            dpi,
            t.crop_hint
        );
        painter.text(
            Pos2::new(area.center().x, area.bottom() - 10.0),
            Align2::CENTER_BOTTOM,
            info_text,
            FontId::proportional(11.5),
            pal.text_secondary,
        );
    }

    fn draw_scanning_overlay(&mut self, ui: &mut egui::Ui, area: Rect) {
        let pal = self.palette;
        let t = tr(self.config.language);
        let painter = ui.painter_at(area);
        painter.rect_filled(
            area,
            CornerRadius::ZERO,
            Color32::from_black_alpha(if pal.is_dark { 135 } else { 85 }),
        );

        let card_rect = Rect::from_center_size(area.center(), Vec2::new(340.0, 136.0));
        egui::Area::new(Id::new("scanning_modal_card"))
            .fixed_pos(card_rect.min)
            .show(ui.ctx(), |ui| {
                Frame::NONE
                    .fill(pal.card_bg)
                    .stroke(Stroke::new(1.0_f32, pal.border))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(22, 18))
                    .show(ui, |ui| {
                        ui.set_width(296.0);
                        ui.vertical_centered(|ui| {
                            let (title, status, progress, show_cancel) = if self.is_scanning {
                                (
                                    if self.scan_is_preview {
                                        t.preview_in_progress.to_string()
                                    } else {
                                        t.scan_in_progress.to_string()
                                    },
                                    self.scan_status.clone(),
                                    self.scan_progress,
                                    true,
                                )
                            } else {
                                (
                                    self.bg_job_title.clone(),
                                    self.bg_job_status.clone(),
                                    self.bg_job_progress,
                                    false,
                                )
                            };

                            ui.label(
                                RichText::new(title)
                                    .size(16.0)
                                    .strong()
                                    .color(pal.text_primary),
                            );
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(status)
                                    .size(12.5)
                                    .color(pal.text_secondary),
                            );
                            ui.add_space(10.0);
                            ui.add(
                                egui::ProgressBar::new(progress.clamp(0.02, 1.0))
                                    .animate(true)
                                    .desired_height(6.0),
                            );
                            if show_cancel {
                                ui.add_space(10.0);
                                if ui.button(t.cancel_btn).clicked() {
                                    if let Some(flag) = &self.cancel_flag {
                                        flag.store(true, Ordering::Relaxed);
                                    }
                                }
                            }
                        });
                    });
            });
    }

    fn draw_saved_toast(&mut self, ui: &mut egui::Ui, area: Rect) {
        let mut close_toast = false;
        let pal = self.palette;
        let t = tr(self.config.language);

        if let Some(toast) = &self.toast {
            let max_age = if toast.saved_path.is_some() { 14 } else { 4 };
            if toast.created_at.elapsed().as_secs() > max_age {
                close_toast = true;
            } else {
                let height_off = if toast.saved_path.is_some() { 92.0 } else { 58.0 };
                let pos = Pos2::new(
                    (area.right() - 365.0).max(area.left() + 12.0),
                    area.bottom() - height_off,
                );
                let saved_path = toast.saved_path.clone();
                let title = toast.title.clone();

                egui::Area::new(Id::new("scan_saved_toast"))
                    .fixed_pos(pos)
                    .show(ui.ctx(), |ui| {
                        Frame::NONE
                            .fill(pal.card_bg)
                            .stroke(Stroke::new(1.2_f32, pal.accent))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(Margin::symmetric(14, 10))
                            .show(ui, |ui| {
                                ui.set_width(335.0);
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new("✔")
                                            .size(15.0)
                                            .strong()
                                            .color(pal.accent),
                                    );
                                    ui.label(
                                        RichText::new(&title)
                                            .size(13.0)
                                            .strong()
                                            .color(pal.text_primary),
                                    );
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui.small_button(RichText::new("×").size(14.5).strong()).clicked() {
                                            close_toast = true;
                                        }
                                    });
                                });
                                if let Some(path) = saved_path {
                                    ui.add_space(4.0);
                                    ui.horizontal(|ui| {
                                        if ui.button(t.open_file_btn).clicked() {
                                            open_file_in_windows(&path);
                                        }
                                        if ui.button(t.reveal_folder_btn).clicked() {
                                            reveal_in_explorer(&path);
                                        }
                                    });
                                }
                            });
                    });
            }
        }

        if close_toast {
            self.toast = None;
        }
    }
}

impl eframe::App for RscanApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.sync_theme(ctx);
        self.poll_backend_events(ctx);

        if !self.is_busy() {
            let (ctrl_s, ctrl_enter, ctrl_c) = ctx.input(|i| {
                (
                    i.modifiers.ctrl && i.key_pressed(egui::Key::S),
                    i.modifiers.ctrl && i.key_pressed(egui::Key::Enter),
                    i.modifiers.ctrl && i.key_pressed(egui::Key::C),
                )
            });
            if ctrl_s && !self.pages.is_empty() {
                self.save_document_now(ctx);
            } else if ctrl_enter {
                self.trigger_scan(false);
            } else if ctrl_c && !self.pages.is_empty() {
                if let Some(p) = self.pages.get(self.current_page_idx) {
                    if copy_image_to_clipboard(&p.final_processed_image()).is_ok() {
                        let t = tr(self.config.language);
                        self.toast = Some(ToastBanner {
                            title: t.copied_toast.to_string(),
                            saved_path: None,
                            created_at: Instant::now(),
                        });
                    }
                }
            }
        }

        self.render_left_sidebar(ctx);
        self.render_right_thumbnails_panel(ctx);
        self.render_right_workspace(ctx);
    }
}

fn field_label(ui: &mut egui::Ui, text: &str, pal: FluentPalette) {
    ui.label(RichText::new(text).size(13.0).color(pal.text_primary));
}

fn cursor_for_handle(h: CropDragHandle) -> CursorIcon {
    match h {
        CropDragHandle::TopLeft | CropDragHandle::BottomRight => CursorIcon::ResizeNwSe,
        CropDragHandle::TopRight | CropDragHandle::BottomLeft => CursorIcon::ResizeNeSw,
        CropDragHandle::Top | CropDragHandle::Bottom => CursorIcon::ResizeVertical,
        CropDragHandle::Left | CropDragHandle::Right => CursorIcon::ResizeHorizontal,
        CropDragHandle::MoveInside => CursorIcon::Grabbing,
    }
}

fn draw_mini_scanner_badge(ui: &mut egui::Ui, pal: FluentPalette) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(34.0, 34.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(7), pal.accent);

    let sheet = Rect::from_center_size(rect.center() - Vec2::new(0.0, 1.0), Vec2::new(16.0, 20.0));
    painter.rect_filled(sheet, CornerRadius::same(2), Color32::WHITE);

    let beam_y = rect.center().y;
    painter.line_segment(
        [
            Pos2::new(rect.left() + 4.0, beam_y),
            Pos2::new(rect.right() - 4.0, beam_y),
        ],
        Stroke::new(2.2_f32, Color32::from_rgb(76, 212, 255)),
    );
}
