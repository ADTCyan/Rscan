use crate::export::export_pages;
use crate::models::{
    AppConfig, ColorMode, CropRect, FileFormat, PaperSize, ScanProfile, ScanSource, ScannedPage,
    ScannerDevice, ThemePreference,
};
use crate::theme::{apply_fluent_theme, install_windows_fonts, FluentPalette};
use crate::updater::{UpdateEvent, UpdateInfo, UpdaterClient};
use crate::wia::{
    is_windows_dark_mode, open_file_in_windows, pick_folder_dialog, reveal_in_explorer,
    ScannerBackend, WorkerEvent,
};
use eframe::egui::{
    self, Align, Align2, Color32, ColorImage, CornerRadius, CursorIcon, FontId, Frame, Id, Layout,
    Margin, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, TextureHandle, TextureOptions, Vec2,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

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

struct ToastBanner {
    title: String,
    saved_path: PathBuf,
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

    // Scanned / previewed pages & texture cache
    pages: Vec<ScannedPage>,
    current_page_idx: usize,
    next_page_id: u64,
    cached_texture: Option<(u64, u8, u8, TextureHandle)>, // (page_id, rotation_steps, whiten_level, texture)

    // Interactive crop dragging state
    active_drag: Option<(CropDragHandle, Pos2, CropRect)>,

    // Profile creation modal
    show_save_profile_popup: bool,
    new_profile_name: String,

    // GitHub updater
    updater: UpdaterClient,
    available_update: Option<UpdateInfo>,
    is_downloading_update: bool,
    update_banner_dismissed: bool,

    // Feedback & notifications
    error_banner: Option<String>,
    toast: Option<ToastBanner>,

    // Theme tracking
    system_dark_cached: bool,
    last_theme_poll: Instant,
    applied_dark: Option<bool>,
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
            active_drag: None,
            show_save_profile_popup: false,
            new_profile_name: String::new(),
            updater,
            available_update: None,
            is_downloading_update: false,
            update_banner_dismissed: false,
            error_banner: None,
            toast: None,
            system_dark_cached: system_dark,
            last_theme_poll: Instant::now(),
            applied_dark: Some(want_dark),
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
        if self.applied_dark != Some(want_dark) {
            self.palette = apply_fluent_theme(ctx, want_dark);
            self.applied_dark = Some(want_dark);
        }
    }

    fn poll_backend_events(&mut self) {
        while let Some(evt) = self.backend.try_recv() {
            match evt {
                WorkerEvent::DevicesLoaded(list) => {
                    self.is_loading_devices = false;
                    self.devices = list;

                    // Restore previously used scanner if present, otherwise prefer first real physical scanner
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

                    // Remember crop region from an active preview so scanning immediately applies the user's preview crop!
                    let inherited_crop_and_rot = if !is_preview
                        && self.pages.len() == 1
                        && self.pages[0].is_preview_only
                    {
                        Some((self.pages[0].crop, self.pages[0].rotation_steps))
                    } else {
                        None
                    };

                    if is_preview {
                        // Replace preview or single preview page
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
                    } else {
                        // Remove temporary preview page before adding final scan(s)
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

                        // If single-page mode (or non-PDF single scan when append mode is off), auto-save right away like Windows Scan!
                        if !self.config.append_pages_mode {
                            self.save_document_now();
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
                UpdateEvent::UpToDate => {}
                UpdateEvent::Available(info) => {
                    self.available_update = Some(info);
                    self.update_banner_dismissed = false;
                }
                UpdateEvent::CheckFailed(_) => {}
                UpdateEvent::DownloadFinished(installer_path) => {
                    self.is_downloading_update = false;
                    open_file_in_windows(&installer_path);
                    std::process::exit(0);
                }
                UpdateEvent::DownloadFailed(msg) => {
                    self.is_downloading_update = false;
                    self.error_banner = Some(msg);
                }
            }
        }
    }

    fn alloc_page_id(&mut self) -> u64 {
        let id = self.next_page_id;
        self.next_page_id += 1;
        id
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
        self.scan_status = if is_preview {
            "Préparation de l'aperçu…".to_string()
        } else {
            "Préparation de la numérisation…".to_string()
        };

        let flag = self
            .backend
            .start_scan(&device, self.config.settings.clone(), is_preview);
        self.cancel_flag = Some(flag);
    }

    fn save_document_now(&mut self) {
        let ready_pages: Vec<&ScannedPage> =
            self.pages.iter().filter(|p| !p.is_preview_only).collect();

        // Allow exporting even from preview if user explicitly clicks "Enregistrer maintenant", otherwise export scanned pages
        let target_slice: &[ScannedPage] = if ready_pages.is_empty() && !self.pages.is_empty() {
            &self.pages
        } else {
            // Ensure preview-only pages are cleared if we have real pages
            self.pages.retain(|p| !p.is_preview_only);
            if self.current_page_idx >= self.pages.len() {
                self.current_page_idx = self.pages.len().saturating_sub(1);
            }
            &self.pages
        };

        if target_slice.is_empty() {
            return;
        }

        match export_pages(
            target_slice,
            &self.config.output_folder,
            &self.config.file_prefix,
            self.config.settings.file_format,
        ) {
            Ok((saved_path, file_count)) => {
                let file_name = saved_path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| saved_path.display().to_string());
                let title = if file_count > 1 {
                    format!("{file_count} fichiers enregistrés ({file_name}…)")
                } else if target_slice.len() > 1 {
                    format!(
                        "PDF de {} pages enregistré : {file_name}",
                        target_slice.len()
                    )
                } else {
                    format!("Enregistré sous {file_name}")
                };

                self.toast = Some(ToastBanner {
                    title,
                    saved_path,
                    created_at: Instant::now(),
                });
                self.error_banner = None;
            }
            Err(err) => {
                self.error_banner = Some(err);
            }
        }
    }

    fn ensure_current_texture(&mut self, ctx: &egui::Context) -> Option<TextureHandle> {
        let page = self.pages.get(self.current_page_idx)?;
        if let Some((cached_id, cached_rot, cached_whiten, handle)) = &self.cached_texture {
            if *cached_id == page.id
                && *cached_rot == page.rotation_steps
                && *cached_whiten == page.whiten_level
            {
                return Some(handle.clone());
            }
        }

        let mut img = page.rotated_image();
        // Downscale GPU preview texture if larger than 2200px so rendering stays 120 FPS & low VRAM
        // (full resolution original image is preserved intact in `page.original` for export!)
        if img.width() > 2200 || img.height() > 2200 {
            img = img.thumbnail(2200, 2200);
        }
        let rgba = img.to_rgba8();
        let size = [rgba.width() as usize, rgba.height() as usize];
        let color_img = ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
        let handle = ctx.load_texture(
            format!(
                "scan_page_{}_{}_{}",
                page.id, page.rotation_steps, page.whiten_level
            ),
            color_img,
            TextureOptions::LINEAR,
        );
        self.cached_texture = Some((page.id, page.rotation_steps, page.whiten_level, handle.clone()));
        Some(handle)
    }

    fn render_left_sidebar(&mut self, ctx: &egui::Context) {
        let pal = self.palette;

        egui::SidePanel::left("windows_scan_sidebar")
            .resizable(false)
            .exact_width(332.0)
            .frame(
                Frame::NONE
                    .fill(pal.sidebar_bg)
                    .stroke(Stroke::new(1.0_f32, pal.divider)),
            )
            .show(ctx, |ui| {
                // Bottom pinned action bar ("Aperçu" + "Numériser") matching Windows Scan
                egui::TopBottomPanel::bottom("sidebar_bottom_actions")
                    .resizable(false)
                    .frame(
                        Frame::NONE
                            .fill(pal.sidebar_bg)
                            .inner_margin(Margin::symmetric(20, 16))
                            .stroke(Stroke::new(1.0_f32, pal.divider)),
                    )
                    .show_inside(ui, |ui| {
                        ui.add_enabled_ui(!self.is_scanning && !self.devices.is_empty(), |ui| {
                            let avail_w = ui.available_width();
                            let gap = 10.0;
                            let btn_w = ((avail_w - gap) * 0.5).max(110.0);
                            let btn_h = 40.0;

                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = gap;

                                // "Aperçu" secondary Fluent button
                                let preview_btn = egui::Button::new(
                                    RichText::new("🔍  Aperçu")
                                        .size(14.0)
                                        .color(pal.text_primary),
                                )
                                .min_size(Vec2::new(btn_w, btn_h))
                                .fill(pal.input_bg)
                                .stroke(Stroke::new(1.0_f32, pal.border))
                                .corner_radius(CornerRadius::same(5));

                                if ui
                                    .add(preview_btn)
                                    .on_hover_text(
                                        "Effectuer un aperçu rapide pour vérifier et recadrer la zone à numériser",
                                    )
                                    .clicked()
                                {
                                    self.trigger_scan(true);
                                }

                                // "Numériser" primary Windows Accent button
                                let scan_label = if self.config.append_pages_mode
                                    && self.pages.iter().any(|p| !p.is_preview_only)
                                {
                                    "📄+ Numériser"
                                } else {
                                    "📠  Numériser"
                                };
                                let scan_btn = egui::Button::new(
                                    RichText::new(scan_label)
                                        .size(14.0)
                                        .strong()
                                        .color(pal.accent_text),
                                )
                                .min_size(Vec2::new(btn_w, btn_h))
                                .fill(pal.accent)
                                .stroke(Stroke::NONE)
                                .corner_radius(CornerRadius::same(5));

                                if ui
                                    .add(scan_btn)
                                    .on_hover_text("Lancer la numérisation haute qualité")
                                    .clicked()
                                {
                                    self.trigger_scan(false);
                                }
                            });
                        });
                    });

                // Scrollable settings form inside Left Sidebar
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        Frame::NONE
                            .inner_margin(Margin::symmetric(20, 18))
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 10.0;

                                // App / Scanner Header
                                ui.horizontal(|ui| {
                                    draw_mini_scanner_badge(ui, pal);
                                    ui.add_space(4.0);
                                    ui.vertical(|ui| {
                                        ui.spacing_mut().item_spacing.y = 1.0;
                                        ui.label(
                                            RichText::new("Scanner")
                                                .size(20.0)
                                                .strong()
                                                .color(pal.text_primary),
                                        );
                                        let real_count =
                                            self.devices.iter().filter(|d| !d.is_virtual).count();
                                        let sub = if self.is_loading_devices {
                                            "Recherche d'imprimantes…".to_string()
                                        } else if real_count > 0 {
                                            format!("{real_count} scanner(s) détecté(s)")
                                        } else {
                                            "Aucun scanner physique détecté".to_string()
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
                                            .on_hover_text("Actualiser la liste des imprimantes et scanners")
                                            .clicked()
                                        {
                                            self.is_loading_devices = true;
                                            self.backend.refresh_devices();
                                        }
                                    });
                                });

                                // Scanner selection dropdown
                                let current_dev_name = self
                                    .devices
                                    .get(self.selected_device_idx)
                                    .map(|d| d.name.as_str())
                                    .unwrap_or("Chargement…");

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

                                ui.add_space(4.0);

                                // Quick Profiles section
                                ui.horizontal(|ui| {
                                    field_label(ui, "Profil rapide", pal);
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if let Some(sel_idx) = self.config.selected_profile {
                                            if self.config.profiles.len() > 1
                                                && ui
                                                    .small_button("🗑")
                                                    .on_hover_text("Supprimer ce profil")
                                                    .clicked()
                                            {
                                                self.config.profiles.remove(sel_idx);
                                                self.config.selected_profile = None;
                                                self.config.save();
                                            }
                                        }
                                        if ui
                                            .small_button("+ Enregistrer")
                                            .on_hover_text(
                                                "Enregistrer les réglages actuels comme nouveau profil rapide",
                                            )
                                            .clicked()
                                        {
                                            self.show_save_profile_popup =
                                                !self.show_save_profile_popup;
                                            if self.new_profile_name.is_empty() {
                                                self.new_profile_name = format!(
                                                    "{} ({} PPP)",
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
                                    .unwrap_or("Personnalisé");

                                let mut profile_to_apply: Option<usize> = None;
                                egui::ComboBox::from_id_salt("profile_combo")
                                    .width(full_w)
                                    .selected_text(
                                        RichText::new(selected_profile_title).size(13.5),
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
                                                RichText::new("Nom du nouveau profil :")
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
                                                if ui.button("Créer").clicked() {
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
                                                if ui.button("Annuler").clicked() {
                                                    self.show_save_profile_popup = false;
                                                }
                                            });
                                        });
                                }

                                ui.separator();

                                // Core Windows Scan fields: Source & Type de fichier
                                let mut settings_changed = false;

                                field_label(ui, "Source", pal);
                                let (can_feeder, can_duplex) = self
                                    .devices
                                    .get(self.selected_device_idx)
                                    .map(|d| (d.supports_feeder, d.supports_duplex))
                                    .unwrap_or((true, true));
                                egui::ComboBox::from_id_salt("source_combo")
                                    .width(full_w)
                                    .selected_text(
                                        RichText::new(self.config.settings.source.label())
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
                                                        src.label(),
                                                    )
                                                    .changed()
                                            {
                                                settings_changed = true;
                                            }
                                        }
                                    });

                                field_label(ui, "Type de fichier", pal);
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

                                // Multi-page workflow toggle (super convenient for multi-page PDF assembly from flatbed!)
                                let mut append_mode = self.config.append_pages_mode;
                                if ui
                                    .checkbox(
                                        &mut append_mode,
                                        RichText::new("Assembler plusieurs pages avant d'enregistrer")
                                            .size(12.5)
                                            .color(pal.text_primary),
                                    )
                                    .on_hover_text(
                                        "Activé : chaque numérisation s'ajoute au document en cours pour recadrer, pivoter ou combiner en un seul PDF multi-pages.\nDésactivé : enregistre immédiatement chaque numérisation sur le disque.",
                                    )
                                    .changed()
                                {
                                    self.config.append_pages_mode = append_mode;
                                    self.config.save();
                                }

                                // Mode de couleur & Résolution (PPP)
                                field_label(ui, "Mode de couleur", pal);
                                egui::ComboBox::from_id_salt("colormode_combo")
                                    .width(full_w)
                                    .selected_text(
                                        RichText::new(self.config.settings.color_mode.label())
                                            .size(13.5),
                                    )
                                    .show_ui(ui, |ui| {
                                        for cm in ColorMode::ALL {
                                            if ui
                                                .selectable_value(
                                                    &mut self.config.settings.color_mode,
                                                    cm,
                                                    cm.label(),
                                                )
                                                .changed()
                                            {
                                                settings_changed = true;
                                            }
                                        }
                                    });

                                field_label(ui, "Résolution (PPP)", pal);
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
                                        RichText::new(format!("{} PPP", self.config.settings.dpi))
                                            .size(13.5),
                                    )
                                    .show_ui(ui, |ui| {
                                        for &dpi in dpis {
                                            if ui
                                                .selectable_value(
                                                    &mut self.config.settings.dpi,
                                                    dpi,
                                                    format!("{dpi} PPP"),
                                                )
                                                .changed()
                                            {
                                                settings_changed = true;
                                            }
                                        }
                                    });

                                // Windows Scan iconic "Afficher plus" / "Afficher moins" link
                                ui.add_space(2.0);
                                let toggle_label = if self.config.show_more {
                                    "▴ Afficher moins"
                                } else {
                                    "▾ Afficher plus"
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

                                    field_label(ui, "Taille du papier", pal);
                                    egui::ComboBox::from_id_salt("papersize_combo")
                                        .width(full_w)
                                        .selected_text(
                                            RichText::new(self.config.settings.paper_size.label())
                                                .size(13.5),
                                        )
                                        .show_ui(ui, |ui| {
                                            for ps in PaperSize::ALL {
                                                if ui
                                                    .selectable_value(
                                                        &mut self.config.settings.paper_size,
                                                        ps,
                                                        ps.label(),
                                                    )
                                                    .changed()
                                                {
                                                    settings_changed = true;
                                                }
                                            }
                                        });

                                    // Brightness slider
                                    ui.horizontal(|ui| {
                                        field_label(ui, "Luminosité", pal);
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

                                    // Contrast slider
                                    ui.horizontal(|ui| {
                                        field_label(ui, "Contraste", pal);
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
                                    field_label(ui, "Nom du fichier", pal);
                                    if ui
                                        .add(
                                            egui::TextEdit::singleline(
                                                &mut self.config.file_prefix,
                                            )
                                            .desired_width(full_w)
                                            .hint_text("Numérisation"),
                                        )
                                        .changed()
                                    {
                                        self.config.save();
                                    }

                                    // Destination folder ("Enregistrer le fichier dans")
                                    field_label(ui, "Enregistrer le fichier dans", pal);
                                    let folder_display =
                                        self.config.output_folder.to_string_lossy().to_string();
                                    ui.label(
                                        RichText::new(&folder_display)
                                            .size(11.5)
                                            .color(pal.text_secondary),
                                    );
                                    ui.horizontal(|ui| {
                                        if ui.button("📁 Choisir un dossier…").clicked() {
                                            if let Some(chosen) =
                                                pick_folder_dialog(&self.config.output_folder)
                                            {
                                                self.config.output_folder = chosen;
                                                self.config.save();
                                            }
                                        }
                                        if ui
                                            .button("↗ Ouvrir")
                                            .on_hover_text(
                                                "Ouvrir le dossier des numérisations dans l'Explorateur Windows",
                                            )
                                            .clicked()
                                        {
                                            let _ =
                                                std::fs::create_dir_all(&self.config.output_folder);
                                            open_file_in_windows(&self.config.output_folder);
                                        }
                                    });
                                }

                                if settings_changed {
                                    self.config.selected_profile = None;
                                    self.config.save();
                                }
                            });
                    });
            });
    }

    fn render_right_workspace(&mut self, ctx: &egui::Context) {
        let pal = self.palette;

        egui::CentralPanel::default()
            .frame(Frame::NONE.fill(pal.canvas_bg))
            .show(ctx, |ui| {
                // Top command toolbar (clean Fluent bar for Rotation, Reset Crop, Multi-page controls, Save, and Theme)
                egui::TopBottomPanel::top("preview_top_toolbar")
                    .resizable(false)
                    .frame(
                        Frame::NONE
                            .fill(pal.toolbar_bg)
                            .inner_margin(Margin::symmetric(16, 8))
                            .stroke(Stroke::new(1.0_f32, pal.divider)),
                    )
                    .show_inside(ui, |ui| {
                        ui.horizontal(|ui| {
                            let has_page = !self.pages.is_empty();

                            ui.add_enabled_ui(has_page && !self.is_scanning, |ui| {
                                if ui
                                    .button("↺ Pivoter gauche")
                                    .on_hover_text("Pivoter la page de 90° vers la gauche")
                                    .clicked()
                                {
                                    if let Some(p) = self.pages.get_mut(self.current_page_idx) {
                                        p.rotation_steps = (p.rotation_steps + 3) % 4;
                                        self.cached_texture = None;
                                    }
                                }
                                if ui
                                    .button("↻ Pivoter droite")
                                    .on_hover_text("Pivoter la page de 90° vers la droite")
                                    .clicked()
                                {
                                    if let Some(p) = self.pages.get_mut(self.current_page_idx) {
                                        p.rotation_steps = (p.rotation_steps + 1) % 4;
                                        self.cached_texture = None;
                                    }
                                }

                                let has_custom_crop = self
                                    .pages
                                    .get(self.current_page_idx)
                                    .map(|p| !p.crop.is_full())
                                    .unwrap_or(false);
                                if ui
                                    .add_enabled(
                                        has_custom_crop,
                                        egui::Button::new("⬚ Pleine page"),
                                    )
                                    .on_hover_text("Réinitialiser le cadre de recadrage")
                                    .clicked()
                                {
                                    if let Some(p) = self.pages.get_mut(self.current_page_idx) {
                                        p.crop = CropRect::default();
                                    }
                                }

                                // Live background whitening toggle in toolbar
                                let current_whiten = self
                                    .pages
                                    .get(self.current_page_idx)
                                    .map(|p| p.whiten_level > 0)
                                    .unwrap_or(false);
                                let whiten_btn = egui::Button::new(
                                    RichText::new(if current_whiten {
                                        "✨ Fond blanchi"
                                    } else {
                                        "✨ Blanchir le fond"
                                    })
                                    .color(if current_whiten {
                                        pal.accent_text
                                    } else {
                                        pal.text_primary
                                    }),
                                )
                                .fill(if current_whiten {
                                    pal.accent
                                } else {
                                    pal.input_bg
                                });
                                if ui
                                    .add(whiten_btn)
                                    .on_hover_text(
                                        "Blanchir le fond gris/jaune du document scanné tout en gardant le texte net",
                                    )
                                    .clicked()
                                {
                                    let strength = self.config.whiten_strength.max(20);
                                    if let Some(p) = self.pages.get_mut(self.current_page_idx) {
                                        p.whiten_level = if p.whiten_level > 0 { 0 } else { strength };
                                        self.cached_texture = None;
                                    }
                                }
                                if current_whiten {
                                    let mut lvl = self
                                        .pages
                                        .get(self.current_page_idx)
                                        .map(|p| p.whiten_level)
                                        .unwrap_or(55);
                                    if ui
                                        .add(
                                            egui::Slider::new(&mut lvl, 10..=100)
                                                .show_value(false)
                                                .trailing_fill(true),
                                        )
                                        .on_hover_text("Intensité du blanchiment du fond")
                                        .changed()
                                    {
                                        if let Some(p) = self.pages.get_mut(self.current_page_idx) {
                                            p.whiten_level = lvl;
                                            self.cached_texture = None;
                                        }
                                        self.config.whiten_strength = lvl;
                                    }
                                }
                            });

                            if !self.pages.is_empty() {
                                ui.separator();

                                // Multi-page navigation & delete controls
                                let total = self.pages.len();
                                if total > 1 {
                                    if ui
                                        .add_enabled(
                                            self.current_page_idx > 0,
                                            egui::Button::new("◀"),
                                        )
                                        .clicked()
                                    {
                                        self.current_page_idx -= 1;
                                    }
                                    ui.label(
                                        RichText::new(format!(
                                            "Page {} / {}",
                                            self.current_page_idx + 1,
                                            total
                                        ))
                                        .size(13.0)
                                        .strong(),
                                    );
                                    if ui
                                        .add_enabled(
                                            self.current_page_idx + 1 < total,
                                            egui::Button::new("▶"),
                                        )
                                        .clicked()
                                    {
                                        self.current_page_idx += 1;
                                    }
                                } else if self.pages[0].is_preview_only {
                                    ui.label(
                                        RichText::new("Mode Aperçu — ajustez le recadrage puis cliquez sur Numériser")
                                            .size(12.5)
                                            .color(pal.text_secondary),
                                    );
                                } else {
                                    ui.label(
                                        RichText::new("1 page prête")
                                            .size(12.5)
                                            .color(pal.text_secondary),
                                    );
                                }

                                if ui
                                    .button("🗑")
                                    .on_hover_text("Supprimer la page affichée")
                                    .clicked()
                                {
                                    self.pages.remove(self.current_page_idx);
                                    if self.current_page_idx >= self.pages.len() {
                                        self.current_page_idx = self.pages.len().saturating_sub(1);
                                    }
                                    self.cached_texture = None;
                                }

                                if self.pages.len() > 1
                                    && ui
                                        .button("Tout effacer")
                                        .on_hover_text("Vider toutes les pages en attente")
                                        .clicked()
                                {
                                    self.pages.clear();
                                    self.current_page_idx = 0;
                                    self.cached_texture = None;
                                }
                            }

                            // Right side of toolbar: Save button (when assembling pages) + Theme Switcher
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                // Theme switcher button
                                let theme_icon = match self.config.theme {
                                    ThemePreference::System => "🌓 Système",
                                    ThemePreference::Light => "☀ Clair",
                                    ThemePreference::Dark => "🌙 Sombre",
                                };
                                if ui
                                    .button(RichText::new(theme_icon).size(12.5))
                                    .on_hover_text(
                                        "Changer le thème d'affichage (Système Windows / Clair / Sombre)",
                                    )
                                    .clicked()
                                {
                                    self.config.theme = match self.config.theme {
                                        ThemePreference::System => ThemePreference::Light,
                                        ThemePreference::Light => ThemePreference::Dark,
                                        ThemePreference::Dark => ThemePreference::System,
                                    };
                                    self.config.save();
                                }

                                // Explicit "Enregistrer (PDF/JPG/...)" button whenever pages are ready
                                let has_exportable = !self.pages.is_empty() && !self.is_scanning;
                                if has_exportable {
                                    let save_label = format!(
                                        "💾 Enregistrer en {}",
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

                                    if ui
                                        .add(save_btn)
                                        .on_hover_text(format!(
                                            "Enregistrer dans {}",
                                            self.config.output_folder.display()
                                        ))
                                        .clicked()
                                    {
                                        self.save_document_now();
                                    }
                                }
                            });
                        });
                    });

                // GitHub update banner if a newer release is available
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
                                            "🚀 Nouvelle version {} disponible (actuelle : {})",
                                            info.tag_name,
                                            env!("CARGO_PKG_VERSION")
                                        ))
                                        .size(13.0)
                                        .strong()
                                        .color(pal.text_primary),
                                    );
                                    if self.is_downloading_update {
                                        ui.label(
                                            RichText::new("Téléchargement…")
                                                .size(12.5)
                                                .color(pal.text_secondary),
                                        );
                                    } else if info.installer_url.is_some() {
                                        let dl_btn = egui::Button::new(
                                            RichText::new("Mettre à jour")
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
                                    if ui.button("Voir sur GitHub").clicked() {
                                        open_update_url = Some(info.html_url.clone());
                                    }
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if ui.small_button("✕").clicked() {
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

                // Error banner if any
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
                                    if ui.small_button("✕").clicked() {
                                        dismiss_error = true;
                                    }
                                });
                            });
                        });
                }
                if dismiss_error {
                    self.error_banner = None;
                }

                // Main interactive canvas area
                let canvas_rect = ui.available_rect_before_wrap();
                if self.pages.is_empty() {
                    self.draw_empty_state(ui, canvas_rect);
                } else {
                    self.draw_page_and_crop_canvas(ctx, ui, canvas_rect);
                }

                // Active scanning overlay
                if self.is_scanning {
                    self.draw_scanning_overlay(ui, canvas_rect);
                }

                // Toast notification banner at bottom-right when file is saved
                self.draw_saved_toast(ui, canvas_rect);
            });
    }

    fn draw_empty_state(&self, ui: &mut egui::Ui, rect: Rect) {
        let pal = self.palette;
        let painter = ui.painter_at(rect);
        let center = rect.center() - Vec2::new(0.0, 22.0);

        // Minimalist Windows Scan vector illustration (scanner lid + glass + sheet)
        let icon_rect = Rect::from_center_size(center - Vec2::new(0.0, 36.0), Vec2::new(112.0, 88.0));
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

        // Open scanner lid angled trapezoid / rounded card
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

        // Paper sheet resting on scanner glass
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

        // Text lines on sheet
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

        // Glow scan bar across sheet
        let beam_y = sheet_rect.center().y + 3.0;
        painter.line_segment(
            [
                Pos2::new(base_rect.left() + 10.0, beam_y),
                Pos2::new(base_rect.right() - 10.0, beam_y),
            ],
            Stroke::new(2.5_f32, pal.accent),
        );

        // Instructional text matching Windows Scan
        painter.text(
            center + Vec2::new(0.0, 34.0),
            Align2::CENTER_TOP,
            "Placez votre document dans le scanner",
            FontId::proportional(18.0),
            pal.text_primary,
        );
        painter.text(
            center + Vec2::new(0.0, 62.0),
            Align2::CENTER_TOP,
            "Cliquez sur « Aperçu » pour cadrer la page, ou sur « Numériser » pour démarrer.",
            FontId::proportional(13.5),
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
        let (img_w, img_h) = page.oriented_dimensions();
        let current_crop = page.crop;
        let (mm_w, mm_h) = page.cropped_physical_mm();
        let dpi = page.dpi;

        // Compute aspect-fit image rect with comfortable padding around document
        let pad = 34.0;
        let avail_w = (area.width() - pad * 2.0).max(80.0);
        let avail_h = (area.height() - pad * 2.0 - 22.0).max(80.0);
        let scale = (avail_w / img_w as f32).min(avail_h / img_h as f32);
        let disp_size = Vec2::new(img_w as f32 * scale, img_h as f32 * scale);
        let img_rect =
            Rect::from_center_size(area.center() - Vec2::new(0.0, 8.0), disp_size);

        let response = ui.allocate_rect(area, Sense::click_and_drag());
        let painter = ui.painter_at(area);

        // Soft drop shadow behind page
        let shadow_rect = img_rect.translate(Vec2::new(0.0, 4.0)).expand(2.0);
        painter.rect_filled(
            shadow_rect,
            CornerRadius::same(3),
            Color32::from_black_alpha(if pal.is_dark { 100 } else { 32 }),
        );

        // Draw scanned page texture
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

        // Convert normalized CropRect <-> screen coordinates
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

        // Darken the 4 regions outside `crop_screen`
        let mask_color = Color32::from_black_alpha(if pal.is_dark { 145 } else { 105 });
        // Top band
        if crop_screen.top() > img_rect.top() {
            painter.rect_filled(
                Rect::from_min_max(
                    img_rect.min,
                    Pos2::new(img_rect.right(), crop_screen.top()),
                ),
                CornerRadius::ZERO,
                mask_color,
            );
        }
        // Bottom band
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
        // Left band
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
        // Right band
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

        // Rule-of-thirds guide lines while dragging or when cropped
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

        // Crisp Fluent accent border around crop area
        painter.rect_stroke(
            crop_screen,
            CornerRadius::ZERO,
            Stroke::new(2.0_f32, pal.accent),
            StrokeKind::Inside,
        );

        // 8 Interactive Crop Handles (4 corners + 4 midpoints, just like Windows Scan)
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
            painter.circle(
                *pos,
                6.5,
                Color32::WHITE,
                Stroke::new(2.2_f32, pal.accent),
            );
        }

        // Handle pointer interaction for dragging handles or moving crop box
        let pointer_pos = response.hover_pos().or_else(|| ctx.pointer_interact_pos());
        let hit_radius = 13.0;

        if !self.is_scanning {
            if let Some(pos) = pointer_pos {
                // Set appropriate resize cursor on hover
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

            if response.drag_started() {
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

            if response.dragged() {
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

        // Dimensions caption pill below document
        let info_text = format!(
            "{:.0} × {:.0} mm  •  {} × {} px  •  {} PPP  (glissez les poignées bleues pour recadrer)",
            mm_w,
            mm_h,
            (img_w as f32 * current_crop.width_norm()).round() as u32,
            (img_h as f32 * current_crop.height_norm()).round() as u32,
            dpi
        );
        painter.text(
            Pos2::new(area.center().x, area.bottom() - 10.0),
            Align2::CENTER_BOTTOM,
            info_text,
            FontId::proportional(12.0),
            pal.text_secondary,
        );
    }

    fn draw_scanning_overlay(&mut self, ui: &mut egui::Ui, area: Rect) {
        let pal = self.palette;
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
                            ui.label(
                                RichText::new(if self.scan_is_preview {
                                    "Aperçu en cours…"
                                } else {
                                    "Numérisation en cours…"
                                })
                                .size(16.0)
                                .strong()
                                .color(pal.text_primary),
                            );
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(&self.scan_status)
                                    .size(12.5)
                                    .color(pal.text_secondary),
                            );
                            ui.add_space(10.0);
                            ui.add(
                                egui::ProgressBar::new(self.scan_progress.clamp(0.02, 1.0))
                                    .animate(true)
                                    .desired_height(6.0),
                            );
                            ui.add_space(10.0);
                            if ui.button("Annuler").clicked() {
                                if let Some(flag) = &self.cancel_flag {
                                    flag.store(true, Ordering::Relaxed);
                                }
                            }
                        });
                    });
            });
    }

    fn draw_saved_toast(&mut self, ui: &mut egui::Ui, area: Rect) {
        let mut close_toast = false;
        let pal = self.palette;

        if let Some(toast) = &self.toast {
            if toast.created_at.elapsed().as_secs() > 14 {
                close_toast = true;
            } else {
                let pos = Pos2::new((area.right() - 365.0).max(area.left() + 12.0), area.bottom() - 92.0);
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
                                        if ui.small_button("✕").clicked() {
                                            close_toast = true;
                                        }
                                    });
                                });
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    if ui.button("Afficher le fichier").clicked() {
                                        open_file_in_windows(&saved_path);
                                    }
                                    if ui.button("Ouvrir le dossier").clicked() {
                                        reveal_in_explorer(&saved_path);
                                    }
                                });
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
        self.poll_backend_events();

        // Keyboard shortcuts: Ctrl+S to Save, Ctrl+P for Preview, Ctrl+Enter to Scan
        if !self.is_scanning {
            let (ctrl_s, ctrl_enter) = ctx.input(|i| {
                (
                    i.modifiers.ctrl && i.key_pressed(egui::Key::S),
                    i.modifiers.ctrl && i.key_pressed(egui::Key::Enter),
                )
            });
            if ctrl_s && !self.pages.is_empty() {
                self.save_document_now();
            } else if ctrl_enter {
                self.trigger_scan(false);
            }
        }

        self.render_left_sidebar(ctx);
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
