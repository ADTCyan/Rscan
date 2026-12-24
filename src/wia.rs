use crate::export::apply_adjustments;
use crate::models::{ColorMode, PaperSize, ScanSettings, ScanSource, ScannerDevice};
use image::{DynamicImage, Rgba, RgbaImage};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;

use windows::core::{implement, Interface, BSTR, GUID, HRESULT, HSTRING, PCWSTR, PROPVARIANT};
use windows::Win32::Devices::ImageAcquisition::{
    IEnumWiaItem2, IWiaDevMgr2, IWiaItem2, IWiaPropertyStorage, IWiaTransfer,
    IWiaTransferCallback, IWiaTransferCallback_Impl, WiaDevMgr2, WiaImgFmt_BMP, WiaImgFmt_JPEG,
    WiaImgFmt_MEMORYBMP, WiaImgFmt_PNG, WiaImgFmt_TIFF, WiaItemTypeImage, WiaItemTypeTransfer,
    WiaTransferParams, DUPLEX, FEEDER, WIA_CATEGORY_AUTO, WIA_CATEGORY_FEEDER,
    WIA_CATEGORY_FEEDER_FRONT, WIA_CATEGORY_FLATBED, WIA_DATA_COLOR, WIA_DATA_GRAYSCALE,
    WIA_DATA_THRESHOLD, WIA_DEVINFO_ENUM_ALL, WIA_DEVINFO_ENUM_LOCAL, WIA_DIP_DEV_DESC,
    WIA_DIP_DEV_ID, WIA_DIP_DEV_NAME, WIA_IPA_DATATYPE, WIA_IPA_FORMAT, WIA_IPA_TYMED,
    WIA_IPS_BRIGHTNESS, WIA_IPS_CONTRAST, WIA_IPS_DOCUMENT_HANDLING_SELECT, WIA_IPS_PAGES,
    WIA_IPS_XEXTENT, WIA_IPS_XPOS, WIA_IPS_XRES, WIA_IPS_YEXTENT, WIA_IPS_YPOS, WIA_IPS_YRES,
    WIA_TRANSFER_MSG_NEW_PAGE, WIA_TRANSFER_MSG_STATUS,
};
use windows::Win32::Foundation::{E_ABORT, HANDLE, HWND};
use windows::Win32::System::Com::StructuredStorage::{
    PROPSPEC, PROPSPEC_0, PRSPEC_PROPID,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemAlloc, CoTaskMemFree, IStream,
    CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED,
    STGM_CREATE, STGM_READWRITE,
};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, FileSaveDialog, IFileOpenDialog, IFileSaveDialog, IShellItem,
    SHCreateItemFromParsingName, SHCreateStreamOnFileW, ShellExecuteW, FOS_ALLOWMULTISELECT,
    FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowThreadProcessId, SW_SHOWNORMAL};

const FLATBED_SELECT: i32 = 2; // FLATBED flag in WIA_DPS_DOCUMENT_HANDLING_SELECT
const FEED_READY_FLAG: i32 = 1; // FEED_READY in WIA_DPS_DOCUMENT_HANDLING_STATUS
const WIA_DPS_DOCUMENT_HANDLING_STATUS_ID: u32 = 3087;
const WIA_DPS_DOCUMENT_HANDLING_CAPABILITIES_ID: u32 = 3086;
const DUP_CAP: i32 = 2;
const TYMED_FILE_VAL: i32 = 2;
const VT_CLSID_RAW: u16 = 72;

// Standard WIA HRESULTs
const WIA_ERROR_PAPER_EMPTY_HR: i32 = -2145320957; // 0x80210003
const WIA_ERROR_OFFLINE_HR: i32 = -2145320955; // 0x80210005
const WIA_ERROR_BUSY_HR: i32 = -2145320954; // 0x80210006

// WIA property attribute flags
const WIA_PROP_RANGE_FLAG: u32 = 0x10;
const WIA_PROP_LIST_FLAG: u32 = 0x20;

pub enum WorkerCommand {
    RefreshDevices,
    StartScan {
        device_id: String,
        is_virtual: bool,
        settings: ScanSettings,
        is_preview: bool,
        cancel_flag: Arc<AtomicBool>,
    },
}

pub enum WorkerEvent {
    DevicesLoaded(Vec<ScannerDevice>),
    ScanProgress {
        fraction: f32,
        status: String,
    },
    ScanFinished {
        pages: Vec<(DynamicImage, u32)>,
        is_preview: bool,
    },
    ScanCancelled,
    ScanError(String),
}

pub struct ScannerBackend {
    cmd_tx: mpsc::Sender<WorkerCommand>,
    evt_rx: mpsc::Receiver<WorkerEvent>,
}

impl ScannerBackend {
    pub fn spawn(repaint_ctx: eframe::egui::Context) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCommand>();
        let (evt_tx, evt_rx) = mpsc::channel::<WorkerEvent>();

        thread::Builder::new()
            .name("rscan-wia2-worker".to_string())
            .spawn(move || {
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                }

                let send_event: Arc<dyn Fn(WorkerEvent) + Send + Sync> =
                    Arc::new(move |evt: WorkerEvent| {
                        let _ = evt_tx.send(evt);
                        repaint_ctx.request_repaint();
                    });

                while let Ok(cmd) = cmd_rx.recv() {
                    match cmd {
                        WorkerCommand::RefreshDevices => {
                            let devices = enumerate_wia2_scanners();
                            send_event(WorkerEvent::DevicesLoaded(devices));
                        }
                        WorkerCommand::StartScan {
                            device_id,
                            is_virtual,
                            settings,
                            is_preview,
                            cancel_flag,
                        } => {
                            let res = if is_virtual {
                                run_virtual_scan(
                                    &settings,
                                    is_preview,
                                    &cancel_flag,
                                    send_event.as_ref(),
                                )
                            } else {
                                run_wia2_hardware_scan(
                                    &device_id,
                                    &settings,
                                    is_preview,
                                    &cancel_flag,
                                    &send_event,
                                )
                            };

                            match res {
                                Ok(pages) => {
                                    if cancel_flag.load(Ordering::Relaxed) {
                                        send_event(WorkerEvent::ScanCancelled);
                                    } else {
                                        send_event(WorkerEvent::ScanFinished { pages, is_preview });
                                    }
                                }
                                Err(err_msg) => {
                                    if cancel_flag.load(Ordering::Relaxed) {
                                        send_event(WorkerEvent::ScanCancelled);
                                    } else {
                                        send_event(WorkerEvent::ScanError(err_msg));
                                    }
                                }
                            }
                        }
                    }
                }
            })
            .expect("Impossible de démarrer le thread WIA 2.0");

        Self { cmd_tx, evt_rx }
    }

    pub fn refresh_devices(&self) {
        let _ = self.cmd_tx.send(WorkerCommand::RefreshDevices);
    }

    pub fn start_scan(
        &self,
        device: &ScannerDevice,
        settings: ScanSettings,
        is_preview: bool,
    ) -> Arc<AtomicBool> {
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let _ = self.cmd_tx.send(WorkerCommand::StartScan {
            device_id: device.id.clone(),
            is_virtual: device.is_virtual,
            settings,
            is_preview,
            cancel_flag: cancel_flag.clone(),
        });
        cancel_flag
    }

    pub fn try_recv(&self) -> Option<WorkerEvent> {
        self.evt_rx.try_recv().ok()
    }
}

fn create_wia_dev_mgr() -> Result<IWiaDevMgr2, String> {
    unsafe {
        CoCreateInstance(&WiaDevMgr2, None, CLSCTX_LOCAL_SERVER)
            .map_err(|e| format!("Impossible d'initialiser le service Windows Image Acquisition (WIA 2.0) : {e}"))
    }
}

/// Enumerates all local, Wi-Fi, eSCL/Mopria, and WSD scanners via native Win32 WIA 2.0 COM (`IWiaDevMgr2`).
pub fn enumerate_wia2_scanners() -> Vec<ScannerDevice> {
    let mut devices = Vec::new();
    let mut seen_ids = HashSet::new();

    if let Ok(dev_mgr) = create_wia_dev_mgr() {
        for flag in [
            (WIA_DEVINFO_ENUM_LOCAL | WIA_DEVINFO_ENUM_ALL) as i32,
            WIA_DEVINFO_ENUM_LOCAL as i32,
            WIA_DEVINFO_ENUM_ALL as i32,
            0,
        ] {
            let Ok(enum_info) = (unsafe { dev_mgr.EnumDeviceInfo(flag) }) else {
                continue;
            };

            loop {
                let mut prop_stg: Option<IWiaPropertyStorage> = None;
                let mut fetched = 0u32;
                let hr = unsafe { enum_info.Next(1, &mut prop_stg, &mut fetched) };
                if hr.is_err() || fetched == 0 {
                    break;
                }
                let Some(stg) = prop_stg else {
                    break;
                };

                let Some(id) = read_prop_string(&stg, WIA_DIP_DEV_ID) else {
                    continue;
                };
                if id.is_empty() || !seen_ids.insert(id.clone()) {
                    continue;
                }

                let display_name = read_prop_string(&stg, WIA_DIP_DEV_NAME)
                    .or_else(|| read_prop_string(&stg, WIA_DIP_DEV_DESC))
                    .unwrap_or_else(|| "Scanner Windows".to_string());

                // Default capabilities (refined lazily or quickly without blocking offline printers)
                devices.push(ScannerDevice {
                    id,
                    name: display_name,
                    supports_feeder: true,
                    supports_duplex: true,
                    supported_dpis: vec![75, 100, 150, 200, 300, 600, 1200],
                    is_virtual: false,
                });
            }
        }
    }

    // Prefer modern eSCL/USB devices over legacy WSD duplicates in default order, just like Windows Scan
    devices.sort_by_key(|d| {
        if d.id.to_ascii_lowercase().contains("escl") {
            0
        } else if d.name.ends_with("(WSD)") {
            2
        } else {
            1
        }
    });

    devices.push(ScannerDevice::virtual_demo());
    devices
}

#[implement(IWiaTransferCallback)]
struct WiaStreamCallback {
    temp_dir: PathBuf,
    page_counter: AtomicUsize,
    saved_files: Arc<Mutex<Vec<PathBuf>>>,
    cancel_flag: Arc<AtomicBool>,
    is_preview: bool,
    send_event: Arc<dyn Fn(WorkerEvent) + Send + Sync>,
}

impl IWiaTransferCallback_Impl for WiaStreamCallback_Impl {
    fn TransferCallback(
        &self,
        _lflags: i32,
        pwiatransferparams: *const WiaTransferParams,
    ) -> windows::core::Result<()> {
        if self.cancel_flag.load(Ordering::Relaxed) {
            return Err(windows::core::Error::from_hresult(E_ABORT));
        }
        if pwiatransferparams.is_null() {
            return Ok(());
        }
        let params = unsafe { *pwiatransferparams };
        let msg = params.lMessage as u32;

        if msg == WIA_TRANSFER_MSG_STATUS || msg == WIA_TRANSFER_MSG_NEW_PAGE {
            let pct = params.lPercentComplete.clamp(0, 100) as f32 / 100.0;
            let page_no = self.page_counter.load(Ordering::Relaxed).max(1);
            let status = if self.is_preview {
                format!(
                    "Lecture de l'aperçu ({:.0} %)…",
                    (pct * 100.0).clamp(1.0, 100.0)
                )
            } else if page_no > 1 {
                format!(
                    "Numérisation page {page_no} ({:.0} %)…",
                    (pct * 100.0).clamp(1.0, 100.0)
                )
            } else {
                format!(
                    "Transfert depuis le scanner ({:.0} %)…",
                    (pct * 100.0).clamp(1.0, 100.0)
                )
            };
            (self.send_event)(WorkerEvent::ScanProgress {
                fraction: 0.15 + pct * 0.80,
                status,
            });
        }

        Ok(())
    }

    fn GetNextStream(
        &self,
        _lflags: i32,
        _bstritemname: &BSTR,
        _bstrfullitemname: &BSTR,
    ) -> windows::core::Result<IStream> {
        if self.cancel_flag.load(Ordering::Relaxed) {
            return Err(windows::core::Error::from_hresult(E_ABORT));
        }

        let idx = self.page_counter.fetch_add(1, Ordering::Relaxed);
        let file_path = self.temp_dir.join(format!("page_{idx:04}.img"));
        let path_w = HSTRING::from(file_path.to_string_lossy().as_ref());
        let mode = (STGM_CREATE | STGM_READWRITE).0;

        let stream = unsafe { SHCreateStreamOnFileW(&path_w, mode)? };
        if let Ok(mut guard) = self.saved_files.lock() {
            guard.push(file_path);
        }
        Ok(stream)
    }
}

fn run_wia2_hardware_scan(
    device_id: &str,
    settings: &ScanSettings,
    is_preview: bool,
    cancel_flag: &Arc<AtomicBool>,
    send_event: &Arc<dyn Fn(WorkerEvent) + Send + Sync>,
) -> Result<Vec<(DynamicImage, u32)>, String> {
    match run_wia2_attempt(device_id, settings, is_preview, false, cancel_flag, send_event) {
        Ok(pages) => Ok(pages),
        Err((hr, msg)) if hr == HRESULT(-2147467259) /* E_FAIL 0x80004005 */ => {
            // Some WSD/eSCL drivers return E_FAIL when optional extent/format/brightness properties
            // are customized. Automatically retry once with minimal driver-default properties!
            send_event(WorkerEvent::ScanProgress {
                fraction: 0.12,
                status: "Nouvelle tentative en mode compatible WIA 2.0…".to_string(),
            });
            run_wia2_attempt(device_id, settings, is_preview, true, cancel_flag, send_event)
                .map_err(|(_, retry_msg)| {
                    if retry_msg.is_empty() {
                        msg
                    } else {
                        retry_msg
                    }
                })
        }
        Err((_, msg)) => Err(msg),
    }
}

fn run_wia2_attempt(
    device_id: &str,
    settings: &ScanSettings,
    is_preview: bool,
    minimal_compat_mode: bool,
    cancel_flag: &Arc<AtomicBool>,
    send_event: &Arc<dyn Fn(WorkerEvent) + Send + Sync>,
) -> Result<Vec<(DynamicImage, u32)>, (HRESULT, String)> {
    send_event(WorkerEvent::ScanProgress {
        fraction: 0.06,
        status: "Connexion au scanner WIA 2.0…".to_string(),
    });

    let dev_mgr = create_wia_dev_mgr().map_err(|e| (HRESULT(0), e))?;
    let bstr_id = BSTR::from(device_id);
    let root_item = unsafe { dev_mgr.CreateDevice(0, &bstr_id) }.map_err(|e| {
        (
            e.code(),
            format_wia_error(
                "Impossible de se connecter au scanner (vérifiez qu'il est allumé et sur le réseau)",
                e.code(),
            ),
        )
    })?;

    if cancel_flag.load(Ordering::Relaxed) {
        return Ok(Vec::new());
    }

    // Discover child items (Flatbed / Feeder / Auto) first so we know if this is a true WIA 2.0 device
    let (scan_item, has_dedicated_wia2_category) =
        select_wia_child_item(&root_item, settings.source).map_err(|e| (HRESULT(0), e))?;

    // Only write deprecated WIA 1.0 Root DOCUMENT_HANDLING_SELECT on legacy single-item drivers
    // (writing it on WIA 2.0 WSD drivers can conflict with Flatbed/Feeder child item state!)
    if !has_dedicated_wia2_category {
        if let Ok(root_props) = root_item.cast::<IWiaPropertyStorage>() {
            let caps =
                read_prop_i32(&root_props, WIA_DPS_DOCUMENT_HANDLING_CAPABILITIES_ID).unwrap_or(0);
            match settings.source {
                ScanSource::Flatbed => {
                    let _ =
                        write_prop_i32(&root_props, WIA_IPS_DOCUMENT_HANDLING_SELECT, FLATBED_SELECT);
                }
                ScanSource::Feeder => {
                    let _ =
                        write_prop_i32(&root_props, WIA_IPS_DOCUMENT_HANDLING_SELECT, FEEDER as i32);
                    let _ =
                        write_prop_i32(&root_props, WIA_IPS_PAGES, if is_preview { 1 } else { 0 });
                }
                ScanSource::Duplex => {
                    let sel = if (caps & DUP_CAP) != 0 || caps == 0 {
                        DUPLEX as i32
                    } else {
                        FEEDER as i32
                    };
                    if write_prop_i32(&root_props, WIA_IPS_DOCUMENT_HANDLING_SELECT, sel).is_err() {
                        let _ = write_prop_i32(
                            &root_props,
                            WIA_IPS_DOCUMENT_HANDLING_SELECT,
                            (FEEDER | DUPLEX) as i32,
                        );
                    }
                    let _ =
                        write_prop_i32(&root_props, WIA_IPS_PAGES, if is_preview { 1 } else { 0 });
                }
            }
        }
    }

    send_event(WorkerEvent::ScanProgress {
        fraction: 0.12,
        status: "Configuration des paramètres de numérisation…".to_string(),
    });

    let item_props: IWiaPropertyStorage = scan_item
        .cast()
        .map_err(|e| (e.code(), format!("Impossible de lire les propriétés de la source : {e}")))?;

    // Configure Feeder / Duplex / Pages on the Feeder child item if applicable
    if matches!(settings.source, ScanSource::Feeder | ScanSource::Duplex) {
        if settings.source == ScanSource::Duplex {
            if write_prop_i32(&item_props, WIA_IPS_DOCUMENT_HANDLING_SELECT, DUPLEX as i32).is_err()
            {
                let _ = write_prop_i32(
                    &item_props,
                    WIA_IPS_DOCUMENT_HANDLING_SELECT,
                    (FEEDER | DUPLEX) as i32,
                );
            }
        }
        let target_pages = if is_preview || minimal_compat_mode {
            1
        } else {
            0
        };
        if write_prop_i32(&item_props, WIA_IPS_PAGES, target_pages).is_err() && target_pages == 0 {
            let _ = write_prop_i32(&item_props, WIA_IPS_PAGES, 1);
        }
    }

    // 1. Color mode (WIA_IPA_DATATYPE)
    let desired_datatype = match settings.color_mode {
        ColorMode::Color => WIA_DATA_COLOR as i32,
        ColorMode::Grayscale => WIA_DATA_GRAYSCALE as i32,
        ColorMode::BlackAndWhite => WIA_DATA_THRESHOLD as i32,
    };
    let mut hw_color_applied =
        write_prop_i32(&item_props, WIA_IPA_DATATYPE, desired_datatype).is_ok();
    if !hw_color_applied && settings.color_mode == ColorMode::BlackAndWhite {
        let _ = write_prop_i32(&item_props, WIA_IPA_DATATYPE, WIA_DATA_GRAYSCALE as i32);
    } else if !hw_color_applied {
        let _ = write_prop_i32(&item_props, WIA_IPA_DATATYPE, WIA_DATA_COLOR as i32);
        hw_color_applied = settings.color_mode == ColorMode::Color;
    }

    // 2. Resolution (WIA_IPS_XRES & WIA_IPS_YRES) — set BEFORE extent!
    let target_dpi = if is_preview { 100 } else { settings.dpi } as i32;
    let chosen_xres = negotiate_prop_i32(&item_props, WIA_IPS_XRES, target_dpi);
    let chosen_yres = negotiate_prop_i32(&item_props, WIA_IPS_YRES, chosen_xres);
    let _ = write_prop_i32(&item_props, WIA_IPS_XRES, chosen_xres);
    let _ = write_prop_i32(&item_props, WIA_IPS_YRES, chosen_yres);

    let actual_xres = read_prop_i32(&item_props, WIA_IPS_XRES)
        .unwrap_or(chosen_xres)
        .max(72);
    let actual_yres = read_prop_i32(&item_props, WIA_IPS_YRES)
        .unwrap_or(chosen_yres)
        .max(72);

    // 3. Scan origin & extent in pixels (aligned to multiples of 8 px for WSD/Epson compatibility).
    // In minimal_compat_mode or PaperSize::Default, keep the driver's native full-bed extent untouched!
    if !minimal_compat_mode {
        if let Some((w_milli, h_milli)) = settings.paper_size.size_thousandths_inch() {
            let _ = write_prop_i32(&item_props, WIA_IPS_XPOS, 0);
            let _ = write_prop_i32(&item_props, WIA_IPS_YPOS, 0);

            let max_x_px = get_prop_max_i32(&item_props, WIA_IPS_XEXTENT);
            let max_y_px = get_prop_max_i32(&item_props, WIA_IPS_YEXTENT);

            let mut want_w = ((w_milli as i64 * actual_xres as i64) / 1000) as i32;
            let mut want_h = ((h_milli as i64 * actual_yres as i64) / 1000) as i32;
            if let Some(mx) = max_x_px {
                want_w = want_w.min(mx);
            }
            if let Some(my) = max_y_px {
                want_h = want_h.min(my);
            }
            // Align to multiple of 8 pixels (required by several WSD/Epson firmware implementations)
            want_w &= !7;
            want_h &= !7;
            if want_w >= 64 && want_h >= 64 {
                let _ = write_prop_i32(&item_props, WIA_IPS_XEXTENT, want_w);
                let _ = write_prop_i32(&item_props, WIA_IPS_YEXTENT, want_h);
            }
        }
    }

    // 4. Brightness & Contrast (skip hardware write in minimal_compat_mode; software fallback handles it)
    let hw_b_ok = if minimal_compat_mode {
        false
    } else {
        apply_scaled_wia_prop(&item_props, WIA_IPS_BRIGHTNESS, settings.brightness)
    };
    let hw_c_ok = if minimal_compat_mode {
        false
    } else {
        apply_scaled_wia_prop(&item_props, WIA_IPS_CONTRAST, settings.contrast)
    };

    // 5. Negotiate transfer format on IWiaTransfer
    let transfer: IWiaTransfer = scan_item.cast().map_err(|e| {
        (
            e.code(),
            format!("Ce périphérique ne prend pas en charge le transfert WIA 2.0 : {e}"),
        )
    })?;

    if !minimal_compat_mode {
        let _ = write_prop_i32(&item_props, WIA_IPA_TYMED, TYMED_FILE_VAL);
        let preferred_format = pick_best_transfer_format(&transfer);
        let _ = write_prop_guid(&item_props, WIA_IPA_FORMAT, &preferred_format);
    }

    // Create temporary folder for incoming WIA page streams
    let temp_dir = std::env::temp_dir().join(format!(
        "Rscan_wia2_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    ));
    fs::create_dir_all(&temp_dir)
        .map_err(|e| (HRESULT(0), format!("Impossible de préparer le tampon temporaire : {e}")))?;

    let transfer_result = (|| -> Result<Vec<(DynamicImage, u32)>, (HRESULT, String)> {
        let saved_files = Arc::new(Mutex::new(Vec::<PathBuf>::new()));

        let callback: IWiaTransferCallback = WiaStreamCallback {
            temp_dir: temp_dir.clone(),
            page_counter: AtomicUsize::new(0),
            saved_files: saved_files.clone(),
            cancel_flag: cancel_flag.clone(),
            is_preview,
            send_event: send_event.clone(),
        }
        .into();

        send_event(WorkerEvent::ScanProgress {
            fraction: 0.16,
            status: if is_preview {
                "Numérisation de l'aperçu en cours…".to_string()
            } else {
                format!("Numérisation en cours ({actual_xres} PPP)…")
            },
        });

        let is_feeder_multi =
            !is_preview && matches!(settings.source, ScanSource::Feeder | ScanSource::Duplex);

        loop {
            let dl_res = unsafe { transfer.Download(0, &callback) };

            if cancel_flag.load(Ordering::Relaxed) {
                return Ok(Vec::new());
            }

            let current_count = saved_files
                .lock()
                .map(|g| g.iter().filter(|p| file_non_empty(p)).count())
                .unwrap_or(0);

            match dl_res {
                Ok(()) => {
                    if !is_feeder_multi {
                        break;
                    }
                    let root_status = root_item
                        .cast::<IWiaPropertyStorage>()
                        .ok()
                        .and_then(|p| read_prop_i32(&p, WIA_DPS_DOCUMENT_HANDLING_STATUS_ID))
                        .unwrap_or(0);
                    let item_status =
                        read_prop_i32(&item_props, WIA_DPS_DOCUMENT_HANDLING_STATUS_ID)
                            .unwrap_or(0);
                    if ((root_status | item_status) & FEED_READY_FLAG) == 0 {
                        break;
                    }
                }
                Err(err) => {
                    if err.code() == E_ABORT || cancel_flag.load(Ordering::Relaxed) {
                        return Ok(Vec::new());
                    }
                    if err.code().0 == WIA_ERROR_PAPER_EMPTY_HR {
                        if current_count > 0 {
                            break;
                        } else {
                            return Err((
                                err.code(),
                                "Le chargeur de documents est vide. Placez vos feuilles dans le chargeur ou choisissez la source « Plateau »."
                                    .to_string(),
                            ));
                        }
                    }
                    if current_count > 0 && is_feeder_multi {
                        break;
                    }
                    return Err((
                        err.code(),
                        format_wia_error("Échec lors de la numérisation", err.code()),
                    ));
                }
            }
        }

        send_event(WorkerEvent::ScanProgress {
            fraction: 0.96,
            status: "Décodage des pages numérisées…".to_string(),
        });

        let paths = saved_files
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();

        let mut decoded_pages = Vec::new();
        for path in paths {
            let Ok(bytes) = fs::read(&path) else {
                continue;
            };
            if bytes.is_empty() {
                continue;
            }
            let mut img = decode_wia_image_bytes(&bytes).map_err(|e| (HRESULT(0), e))?;

            let sw_color = if hw_color_applied {
                ColorMode::Color
            } else {
                settings.color_mode
            };
            let sw_b = if hw_b_ok { 0 } else { settings.brightness };
            let sw_c = if hw_c_ok { 0 } else { settings.contrast };
            if !hw_color_applied || !hw_b_ok || !hw_c_ok {
                img = apply_adjustments(img, sw_color, sw_b, sw_c);
            }
            decoded_pages.push((img, actual_xres as u32));
        }

        if decoded_pages.is_empty() {
            return Err((HRESULT(0), "Aucune image n'a été reçue du scanner.".to_string()));
        }

        Ok(decoded_pages)
    })();

    let _ = fs::remove_dir_all(&temp_dir);
    transfer_result
}

fn file_non_empty(p: &Path) -> bool {
    fs::metadata(p).map(|m| m.len() > 0).unwrap_or(false)
}

fn decode_wia_image_bytes(bytes: &[u8]) -> Result<DynamicImage, String> {
    if let Ok(img) = image::load_from_memory(bytes) {
        return Ok(img);
    }
    // Fallback if a driver emitted a headerless DIB (MEMORYBMP starting directly with BITMAPINFOHEADER size = 40)
    if bytes.len() > 54 {
        let bi_size = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        let bi_bpp = u16::from_le_bytes([bytes[14], bytes[15]]);
        if bi_size == 40 && matches!(bi_bpp, 1 | 8 | 24 | 32) {
            let palette_bytes: u32 = match bi_bpp {
                1 => 8,
                8 => 1024,
                _ => 0,
            };
            let pixel_offset = 14 + bi_size + palette_bytes;
            let total_size = 14 + bytes.len() as u32;
            let mut bmp = Vec::with_capacity(bytes.len() + 14);
            bmp.extend_from_slice(b"BM");
            bmp.extend_from_slice(&total_size.to_le_bytes());
            bmp.extend_from_slice(&0u32.to_le_bytes());
            bmp.extend_from_slice(&pixel_offset.to_le_bytes());
            bmp.extend_from_slice(bytes);
            if let Ok(img) = image::load_from_memory(&bmp) {
                return Ok(img);
            }
        }
    }
    Err("Format de flux d'image renvoyé par le scanner non reconnu.".to_string())
}

fn pick_best_transfer_format(transfer: &IWiaTransfer) -> GUID {
    let mut supported_file_formats = Vec::new();
    if let Ok(enum_fmt) = unsafe { transfer.EnumWIA_FORMAT_INFO() } {
        loop {
            let mut info = unsafe { std::mem::zeroed() };
            let mut fetched = 0u32;
            if unsafe { enum_fmt.Next(1, &mut info, &mut fetched) }.is_err() || fetched == 0 {
                break;
            }
            if info.lTymed == TYMED_FILE_VAL {
                supported_file_formats.push(info.guidFormatID);
            }
        }
    }

    for candidate in [
        WiaImgFmt_PNG,
        WiaImgFmt_BMP,
        WiaImgFmt_JPEG,
        WiaImgFmt_TIFF,
        WiaImgFmt_MEMORYBMP,
    ] {
        if supported_file_formats.contains(&candidate) {
            return candidate;
        }
    }

    supported_file_formats
        .into_iter()
        .next()
        .unwrap_or(WiaImgFmt_BMP)
}

fn select_wia_child_item(
    root: &IWiaItem2,
    source: ScanSource,
) -> Result<(IWiaItem2, bool), String> {
    let mut all_items = Vec::<(IWiaItem2, GUID, i32)>::new();
    collect_transferable_items(root, &mut all_items);

    if all_items.is_empty() {
        return Err("Aucune source de numérisation (Plateau ou Chargeur) n'a été trouvée sur ce périphérique.".to_string());
    }

    let want_feeder = matches!(source, ScanSource::Feeder | ScanSource::Duplex);
    if want_feeder {
        if let Some((it, _, _)) = all_items
            .iter()
            .find(|(_, cat, _)| *cat == WIA_CATEGORY_FEEDER || *cat == WIA_CATEGORY_FEEDER_FRONT)
        {
            return Ok((it.clone(), true));
        }
    } else if let Some((it, _, _)) = all_items
        .iter()
        .find(|(_, cat, _)| *cat == WIA_CATEGORY_FLATBED)
    {
        return Ok((it.clone(), true));
    }

    if let Some((it, _, _)) = all_items
        .iter()
        .find(|(_, cat, _)| *cat == WIA_CATEGORY_AUTO)
    {
        return Ok((it.clone(), true));
    }

    Ok((all_items.into_iter().next().unwrap().0, false))
}

fn collect_transferable_items(parent: &IWiaItem2, out: &mut Vec<(IWiaItem2, GUID, i32)>) {
    let Ok(enum_items): Result<IEnumWiaItem2, _> = (unsafe { parent.EnumChildItems(None) }) else {
        return;
    };

    loop {
        let mut child_opt: Option<IWiaItem2> = None;
        let mut fetched = 0u32;
        if unsafe { enum_items.Next(1, &mut child_opt, &mut fetched) }.is_err() || fetched == 0 {
            break;
        }
        let Some(child) = child_opt else {
            break;
        };

        let item_type = unsafe { child.GetItemType() }.unwrap_or(0);
        let category = unsafe { child.GetItemCategory() }.unwrap_or(GUID::zeroed());

        if (item_type & (WiaItemTypeTransfer as i32 | WiaItemTypeImage as i32)) != 0 {
            out.push((child.clone(), category, item_type));
        }

        // Recurse in case of nested Feeder Front/Back sub-items
        collect_transferable_items(&child, out);
    }
}

fn read_prop_string(stg: &IWiaPropertyStorage, prop_id: u32) -> Option<String> {
    let spec = PROPSPEC {
        ulKind: PRSPEC_PROPID,
        Anonymous: PROPSPEC_0 { propid: prop_id },
    };
    let mut pv = PROPVARIANT::new();
    unsafe { stg.ReadMultiple(1, &spec, &mut pv).ok()? };
    BSTR::try_from(&pv).ok().map(|b| b.to_string())
}

fn read_prop_i32(stg: &IWiaPropertyStorage, prop_id: u32) -> Option<i32> {
    let spec = PROPSPEC {
        ulKind: PRSPEC_PROPID,
        Anonymous: PROPSPEC_0 { propid: prop_id },
    };
    let mut pv = PROPVARIANT::new();
    unsafe { stg.ReadMultiple(1, &spec, &mut pv).ok()? };
    i32::try_from(&pv)
        .ok()
        .or_else(|| u32::try_from(&pv).ok().map(|v| v as i32))
}

fn write_prop_i32(stg: &IWiaPropertyStorage, prop_id: u32, val: i32) -> Result<(), ()> {
    let spec = PROPSPEC {
        ulKind: PRSPEC_PROPID,
        Anonymous: PROPSPEC_0 { propid: prop_id },
    };
    let pv = PROPVARIANT::from(val);
    unsafe { stg.WriteMultiple(1, &spec, &pv, 2).map_err(|_| ()) }
}

fn write_prop_guid(stg: &IWiaPropertyStorage, prop_id: u32, guid: &GUID) -> Result<(), ()> {
    unsafe {
        let ptr = CoTaskMemAlloc(std::mem::size_of::<GUID>()) as *mut GUID;
        if ptr.is_null() {
            return Err(());
        }
        *ptr = *guid;

        #[repr(C)]
        struct RawPropVariantGuid {
            vt: u16,
            w_reserved1: u16,
            w_reserved2: u16,
            w_reserved3: u16,
            puuid: *mut GUID,
            pad: usize,
        }

        let mut pv = PROPVARIANT::new();
        let raw_ptr = &mut pv as *mut PROPVARIANT as *mut RawPropVariantGuid;
        (*raw_ptr).vt = VT_CLSID_RAW;
        (*raw_ptr).puuid = ptr;

        let spec = PROPSPEC {
            ulKind: PRSPEC_PROPID,
            Anonymous: PROPSPEC_0 { propid: prop_id },
        };
        stg.WriteMultiple(1, &spec, &pv, 2).map_err(|_| ())
    }
}

/// Reads WIA_PROP_RANGE `[min, nom, max, step]` or WIA_PROP_LIST from `GetPropertyAttributes`
/// and picks the closest valid hardware value to `desired`.
fn negotiate_prop_i32(stg: &IWiaPropertyStorage, prop_id: u32, desired: i32) -> i32 {
    if let Some(attr) = query_prop_attributes(stg, prop_id) {
        match attr {
            PropConstraint::Range { min, max, step, .. } => {
                let clamped = desired.clamp(min, max);
                if step > 1 {
                    return (min + ((clamped - min) / step) * step).clamp(min, max);
                }
                return clamped;
            }
            PropConstraint::List(values) => {
                if let Some(&best) = values.iter().min_by_key(|&&v| (v - desired).abs()) {
                    return best;
                }
            }
        }
    }
    desired
}

fn get_prop_max_i32(stg: &IWiaPropertyStorage, prop_id: u32) -> Option<i32> {
    match query_prop_attributes(stg, prop_id)? {
        PropConstraint::Range { max, .. } => Some(max),
        PropConstraint::List(vals) => vals.into_iter().max(),
    }
}

fn apply_scaled_wia_prop(stg: &IWiaPropertyStorage, prop_id: u32, pct_minus100_to_100: i32) -> bool {
    if pct_minus100_to_100 == 0 {
        return true;
    }
    let Some(PropConstraint::Range {
        min,
        nom,
        max,
        step,
    }) = query_prop_attributes(stg, prop_id)
    else {
        return false;
    };
    if max <= min {
        return false;
    }
    let span = if pct_minus100_to_100 > 0 {
        max - nom
    } else {
        nom - min
    };
    let raw = nom + (pct_minus100_to_100 * span) / 100;
    let s = step.max(1);
    let aligned = (min + ((raw - min) / s) * s).clamp(min, max);
    write_prop_i32(stg, prop_id, aligned).is_ok()
}

enum PropConstraint {
    Range {
        min: i32,
        nom: i32,
        max: i32,
        step: i32,
    },
    List(Vec<i32>),
}

fn query_prop_attributes(stg: &IWiaPropertyStorage, prop_id: u32) -> Option<PropConstraint> {
    #[repr(C)]
    struct CaLongView {
        vt: u16,
        r1: u16,
        r2: u16,
        r3: u16,
        c_elems: u32,
        pad_32_64: u32,
        p_elems: *const i32,
    }

    let spec = PROPSPEC {
        ulKind: PRSPEC_PROPID,
        Anonymous: PROPSPEC_0 { propid: prop_id },
    };
    let mut flags = 0u32;
    let mut pv = PROPVARIANT::new();
    unsafe {
        stg.GetPropertyAttributes(1, &spec, &mut flags, &mut pv)
            .ok()?;
        let view = &*(&pv as *const PROPVARIANT as *const CaLongView);
        // VT_VECTOR | VT_I4 = 0x1000 | 3 = 0x1003, VT_VECTOR | VT_UI4 = 0x1013
        if (view.vt != 0x1003 && view.vt != 0x1013) || view.p_elems.is_null() || view.c_elems == 0 {
            return None;
        }
        let slice = std::slice::from_raw_parts(view.p_elems, view.c_elems as usize);

        // WIA_PROP_RANGE layout: [WIA_RANGE_MIN=0, WIA_RANGE_NOM=1, WIA_RANGE_MAX=2, WIA_RANGE_STEP=3]
        if (flags & WIA_PROP_RANGE_FLAG) != 0 && slice.len() >= 4 {
            return Some(PropConstraint::Range {
                min: slice[0],
                nom: slice[1],
                max: slice[2],
                step: slice[3].max(1),
            });
        }

        // WIA_PROP_LIST layout: [WIA_LIST_COUNT=0, WIA_LIST_NOM=1, WIA_LIST_VALUES=2..]
        if (flags & WIA_PROP_LIST_FLAG) != 0 && slice.len() >= 3 {
            let count = (slice[0].max(0) as usize).min(slice.len() - 2);
            if count > 0 {
                return Some(PropConstraint::List(slice[2..2 + count].to_vec()));
            }
        }
    }
    None
}

fn format_wia_error(prefix: &str, hr: HRESULT) -> String {
    let detail = match hr.0 {
        WIA_ERROR_PAPER_EMPTY_HR => {
            "Le chargeur de documents est vide. Placez une feuille ou choisissez « Plateau »."
        }
        WIA_ERROR_OFFLINE_HR => {
            "Le scanner est hors ligne. Vérifiez qu'il est allumé et connecté au réseau ou en USB."
        }
        WIA_ERROR_BUSY_HR => {
            "Le scanner est actuellement occupé par une autre tâche. Patientez quelques secondes."
        }
        _ => return format!("{prefix} (code Windows WIA : 0x{:08X})", hr.0 as u32),
    };
    detail.to_string()
}

/// Built-in realistic virtual scanner so the user can test preview, interactive crop, rotation,
/// profiles, and multi-page PDF export even when no printer is turned on.
fn run_virtual_scan<F>(
    settings: &ScanSettings,
    is_preview: bool,
    cancel_flag: &Arc<AtomicBool>,
    send_event: &F,
) -> Result<Vec<(DynamicImage, u32)>, String>
where
    F: Fn(WorkerEvent) + ?Sized,
{
    let steps = if is_preview { 8 } else { 14 };
    for i in 1..=steps {
        if cancel_flag.load(Ordering::Relaxed) {
            return Ok(Vec::new());
        }
        send_event(WorkerEvent::ScanProgress {
            fraction: i as f32 / steps as f32,
            status: if is_preview {
                "Aperçu rapide (Scanner virtuel)…".to_string()
            } else {
                format!("Numérisation de démonstration ({} PPP)…", settings.dpi)
            },
        });
        thread::sleep(Duration::from_millis(38));
    }

    let render_dpi = if is_preview {
        96
    } else {
        settings.dpi.clamp(100, 220)
    };

    let (w_milli, h_milli) = match settings.paper_size {
        PaperSize::Default | PaperSize::A4 => (8268, 11693),
        other => other.size_thousandths_inch().unwrap_or((8268, 11693)),
    };

    let w = ((w_milli as u32 * render_dpi) / 1000).max(400);
    let h = ((h_milli as u32 * render_dpi) / 1000).max(560);

    let page_count = if is_preview {
        1
    } else {
        match settings.source {
            ScanSource::Flatbed => 1,
            ScanSource::Feeder | ScanSource::Duplex => 2,
        }
    };

    let mut out = Vec::with_capacity(page_count);
    for page_idx in 0..page_count {
        let doc = synthesize_demo_document(w, h, page_idx + 1);
        let adjusted = apply_adjustments(
            doc,
            settings.color_mode,
            settings.brightness,
            settings.contrast,
        );
        out.push((adjusted, render_dpi));
    }
    Ok(out)
}

fn synthesize_demo_document(w: u32, h: u32, page_num: usize) -> DynamicImage {
    let mut img = RgbaImage::from_pixel(w, h, Rgba([244, 245, 247, 255]));

    let margin_x = (w as f32 * 0.035) as u32;
    let margin_y = (h as f32 * 0.025) as u32;

    fill_rect(
        &mut img,
        margin_x,
        margin_y,
        w - margin_x * 2,
        h - margin_y * 2,
        [253, 253, 251, 255],
    );

    let content_x = (w as f32 * 0.11) as u32;
    let content_w = (w as f32 * 0.78) as u32;

    let banner_y = (h as f32 * 0.09) as u32;
    let banner_h = (h as f32 * 0.055) as u32;
    fill_rect(
        &mut img,
        content_x,
        banner_y,
        (content_w as f32 * 0.38) as u32,
        banner_h,
        if page_num % 2 == 1 {
            [0, 103, 192, 255]
        } else {
            [18, 124, 102, 255]
        },
    );

    let meta_w = (content_w as f32 * 0.28) as u32;
    let line_h = (h as f32 * 0.011).max(3.0) as u32;
    for row in 0..3 {
        fill_rect(
            &mut img,
            content_x + content_w - meta_w,
            banner_y + row * (line_h * 2),
            meta_w,
            line_h,
            [175, 184, 196, 255],
        );
    }

    let div_y = (h as f32 * 0.18) as u32;
    fill_rect(&mut img, content_x, div_y, content_w, 2, [215, 220, 228, 255]);

    let mut cursor_y = (h as f32 * 0.22) as u32;
    let step_y = (h as f32 * 0.026).max(8.0) as u32;
    let widths = [0.95, 0.88, 0.92, 0.64, 0.0, 0.96, 0.91, 0.85, 0.73];
    for &wf in &widths {
        if wf > 0.0 {
            fill_rect(
                &mut img,
                content_x,
                cursor_y,
                (content_w as f32 * wf) as u32,
                line_h,
                [75, 83, 94, 255],
            );
        }
        cursor_y += step_y;
    }

    let table_y = (h as f32 * 0.50) as u32;
    let table_h = (h as f32 * 0.22) as u32;
    fill_rect(
        &mut img,
        content_x,
        table_y,
        content_w,
        table_h,
        [245, 248, 252, 255],
    );
    fill_rect(
        &mut img,
        content_x,
        table_y,
        content_w,
        (table_h as f32 * 0.22) as u32,
        [224, 234, 246, 255],
    );
    for r in 1..4 {
        let ry = table_y + (table_h * r) / 4;
        fill_rect(&mut img, content_x, ry, content_w, 2, [218, 225, 235, 255]);
    }

    let stamp_w = (content_w as f32 * 0.24) as u32;
    let stamp_h = (h as f32 * 0.065) as u32;
    let stamp_x = content_x + content_w - stamp_w;
    let stamp_y = (h as f32 * 0.80) as u32;
    fill_rect(
        &mut img,
        stamp_x,
        stamp_y,
        stamp_w,
        stamp_h,
        [232, 244, 255, 255],
    );
    fill_rect(&mut img, stamp_x, stamp_y, stamp_w, 3, [0, 103, 192, 255]);
    fill_rect(
        &mut img,
        stamp_x,
        stamp_y + stamp_h - 3,
        stamp_w,
        3,
        [0, 103, 192, 255],
    );

    DynamicImage::ImageRgba8(img)
}

fn fill_rect(img: &mut RgbaImage, x: u32, y: u32, w: u32, h: u32, rgba: [u8; 4]) {
    let max_x = (x + w).min(img.width());
    let max_y = (y + h).min(img.height());
    let px = Rgba(rgba);
    for yy in y..max_y {
        for xx in x..max_x {
            img.put_pixel(xx, yy, px);
        }
    }
}

/// Detects whether Windows 10/11 Apps theme is currently set to Dark mode.
pub fn is_windows_dark_mode() -> bool {
    let subkey = HSTRING::from(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let value_name = HSTRING::from("AppsUseLightTheme");
    let mut data: u32 = 1;
    let mut size = std::mem::size_of::<u32>() as u32;

    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value_name.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut u32 as *mut std::ffi::c_void),
            Some(&mut size),
        )
    };

    if status.is_ok() {
        data == 0
    } else {
        false
    }
}

/// Opens the native Windows 10/11 Fluent folder selection dialog (`IFileOpenDialog` + `FOS_PICKFOLDERS`).
pub fn pick_folder_dialog(initial_dir: &Path) -> Option<PathBuf> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dialog.GetOptions().ok()?;
        dialog
            .SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)
            .ok()?;

        let title = HSTRING::from("Choisir le dossier d'enregistrement des numérisations");
        let _ = dialog.SetTitle(&title);

        if initial_dir.exists() {
            let dir_h = HSTRING::from(initial_dir.to_string_lossy().as_ref());
            if let Ok(folder_item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&dir_h, None) {
                let _ = dialog.SetFolder(&folder_item);
            }
        }

        if dialog.Show(HWND::default()).is_err() {
            return None;
        }

        let item = dialog.GetResult().ok()?;
        let raw_pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = raw_pwstr.to_string().ok();
        CoTaskMemFree(Some(raw_pwstr.0 as *const std::ffi::c_void));

        path_str.map(PathBuf::from)
    }
}

/// Opens native Windows Save File dialog (`IFileSaveDialog`).
pub fn save_file_dialog(
    initial_dir: &Path,
    default_name: &str,
    format: crate::models::FileFormat,
) -> Option<PathBuf> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dialog.GetOptions().ok()?;
        dialog
            .SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_OVERWRITEPROMPT)
            .ok()?;

        let ext = format.extension();
        let label_h = HSTRING::from(format!("{} (*.{ext})", format.label()));
        let spec_h = HSTRING::from(format!("*.{ext}"));
        let filter = [COMDLG_FILTERSPEC {
            pszName: PCWSTR(label_h.as_ptr()),
            pszSpec: PCWSTR(spec_h.as_ptr()),
        }];
        let _ = dialog.SetFileTypes(&filter);
        let _ = dialog.SetDefaultExtension(&HSTRING::from(ext));
        let _ = dialog.SetFileName(&HSTRING::from(format!("{default_name}.{ext}")));

        if initial_dir.exists() {
            let dir_h = HSTRING::from(initial_dir.to_string_lossy().as_ref());
            if let Ok(folder_item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&dir_h, None) {
                let _ = dialog.SetFolder(&folder_item);
            }
        }

        if dialog.Show(HWND::default()).is_err() {
            return None;
        }

        let item = dialog.GetResult().ok()?;
        let raw_pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = raw_pwstr.to_string().ok();
        CoTaskMemFree(Some(raw_pwstr.0 as *const std::ffi::c_void));

        path_str.map(PathBuf::from)
    }
}

/// Opens native Windows multi-file picker (`IFileOpenDialog`) to import existing images.
pub fn pick_image_files_dialog(initial_dir: &Path) -> Vec<PathBuf> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);

        let Ok(dialog): Result<IFileOpenDialog, _> =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
        else {
            return Vec::new();
        };
        if let Ok(opts) = dialog.GetOptions() {
            let _ = dialog.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_ALLOWMULTISELECT);
        }

        let label_h = HSTRING::from("Images (*.jpg;*.jpeg;*.png;*.tiff;*.bmp)");
        let spec_h = HSTRING::from("*.jpg;*.jpeg;*.png;*.tif;*.tiff;*.bmp");
        let filter = [COMDLG_FILTERSPEC {
            pszName: PCWSTR(label_h.as_ptr()),
            pszSpec: PCWSTR(spec_h.as_ptr()),
        }];
        let _ = dialog.SetFileTypes(&filter);

        if initial_dir.exists() {
            let dir_h = HSTRING::from(initial_dir.to_string_lossy().as_ref());
            if let Ok(folder_item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&dir_h, None) {
                let _ = dialog.SetFolder(&folder_item);
            }
        }

        if dialog.Show(HWND::default()).is_err() {
            return Vec::new();
        }

        let Ok(results) = dialog.GetResults() else {
            return Vec::new();
        };
        let count = results.GetCount().unwrap_or(0);
        let mut paths = Vec::new();
        for i in 0..count {
            if let Ok(item) = results.GetItemAt(i) {
                if let Ok(raw_pwstr) = item.GetDisplayName(SIGDN_FILESYSPATH) {
                    if let Ok(s) = raw_pwstr.to_string() {
                        paths.push(PathBuf::from(s));
                    }
                    CoTaskMemFree(Some(raw_pwstr.0 as *const std::ffi::c_void));
                }
            }
        }
        paths
    }
}

/// Copies a `DynamicImage` directly into the Windows clipboard as a standard CF_DIB (24-bit BGR) bitmap.
pub fn copy_image_to_clipboard(img: &DynamicImage) -> Result<(), String> {
    const CF_DIB: u32 = 8;

    let rgb = img.to_rgb8();
    let (w, h) = (rgb.width(), rgb.height());
    let row_stride = ((w * 3 + 3) / 4) * 4;
    let pixel_bytes = (row_stride * h) as usize;
    let total_size = 40 + pixel_bytes;

    let mut dib = vec![0u8; total_size];
    // BITMAPINFOHEADER (40 bytes)
    dib[0..4].copy_from_slice(&40u32.to_le_bytes());
    dib[4..8].copy_from_slice(&(w as i32).to_le_bytes());
    dib[8..12].copy_from_slice(&(h as i32).to_le_bytes()); // bottom-up DIB
    dib[12..14].copy_from_slice(&1u16.to_le_bytes());
    dib[14..16].copy_from_slice(&24u16.to_le_bytes());
    dib[20..24].copy_from_slice(&(pixel_bytes as u32).to_le_bytes());

    for y in 0..h {
        let src_y = h - 1 - y;
        let dst_row = 40 + (y * row_stride) as usize;
        for x in 0..w {
            let p = rgb.get_pixel(x, src_y).0;
            let off = dst_row + (x * 3) as usize;
            dib[off] = p[2]; // B
            dib[off + 1] = p[1]; // G
            dib[off + 2] = p[0]; // R
        }
    }

    unsafe {
        OpenClipboard(HWND::default())
            .map_err(|e| format!("Impossible d'ouvrir le presse-papiers : {e}"))?;
        let _ = EmptyClipboard();

        let hmem = GlobalAlloc(GMEM_MOVEABLE, total_size)
            .map_err(|e| {
                let _ = CloseClipboard();
                format!("Erreur mémoire presse-papiers : {e}")
            })?;

        let ptr = GlobalLock(hmem) as *mut u8;
        if ptr.is_null() {
            let _ = CloseClipboard();
            return Err("Impossible de verrouiller la mémoire presse-papiers.".to_string());
        }
        std::ptr::copy_nonoverlapping(dib.as_ptr(), ptr, total_size);
        let _ = GlobalUnlock(hmem);

        let res = SetClipboardData(CF_DIB, HANDLE(hmem.0));
        let _ = CloseClipboard();
        res.map_err(|e| format!("Échec de copie dans le presse-papiers : {e}"))?;
    }

    Ok(())
}

/// Copies UTF-8 text into the Windows clipboard as `CF_UNICODETEXT`.
pub fn copy_text_to_clipboard(text: &str) -> Result<(), String> {
    const CF_UNICODETEXT: u32 = 13;

    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    let byte_len = wide.len() * 2;

    unsafe {
        OpenClipboard(HWND::default())
            .map_err(|e| format!("Clipboard open error: {e}"))?;
        let _ = EmptyClipboard();

        let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len).map_err(|e| {
            let _ = CloseClipboard();
            format!("Clipboard alloc error: {e}")
        })?;

        let ptr = GlobalLock(hmem) as *mut u16;
        if ptr.is_null() {
            let _ = CloseClipboard();
            return Err("Clipboard lock error.".to_string());
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        let _ = GlobalUnlock(hmem);

        let res = SetClipboardData(CF_UNICODETEXT, HANDLE(hmem.0));
        let _ = CloseClipboard();
        res.map_err(|e| format!("Clipboard set error: {e}"))?;
    }
    Ok(())
}

/// Applies Windows 11 immersive dark/light titlebar attribute (`DWMWA_USE_IMMERSIVE_DARK_MODE`)
/// to this process's main window by title.
pub fn set_window_dark_titlebar(window_title: &str, dark: bool) {
    unsafe {
        let title_h = HSTRING::from(window_title);
        if let Ok(hwnd) = FindWindowW(PCWSTR::null(), PCWSTR(title_h.as_ptr())) {
            if !hwnd.0.is_null() {
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                if pid == std::process::id() {
                    let val: i32 = if dark { 1 } else { 0 };
                    let _ = DwmSetWindowAttribute(
                        hwnd,
                        DWMWA_USE_IMMERSIVE_DARK_MODE,
                        &val as *const i32 as *const std::ffi::c_void,
                        std::mem::size_of::<i32>() as u32,
                    );
                }
            }
        }
    }
}

/// Launches a downloaded Inno Setup installer in silent upgrade mode (progress bar only,
/// no installation wizard, no prompts) so the app updates seamlessly and relaunches automatically.
pub fn launch_silent_installer(path: &Path) {
    let op = HSTRING::from("open");
    let target = HSTRING::from(path.to_string_lossy().as_ref());
    let params = HSTRING::from("/SILENT /SUPPRESSMSGBOXES /NORESTART /CLOSEAPPLICATIONS /SP-");
    unsafe {
        let _ = ShellExecuteW(
            HWND::default(),
            PCWSTR(op.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR(params.as_ptr()),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// Opens a file with its default Windows application.
pub fn open_file_in_windows(path: &Path) {
    let op = HSTRING::from("open");
    let target = HSTRING::from(path.to_string_lossy().as_ref());
    unsafe {
        let _ = ShellExecuteW(
            HWND::default(),
            PCWSTR(op.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// Diagnostic CLI probe (`Rscan.exe --wia-probe`) to verify WIA 2.0 device tree & formats without moving hardware.
pub fn run_wia2_probe_cli() -> String {
    let mut out = String::new();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let devs = enumerate_wia2_scanners();
    out.push_str(&format!("Detected {} devices:\n", devs.len()));
    if let Ok(mgr) = create_wia_dev_mgr() {
        for d in &devs {
            if d.is_virtual {
                continue;
            }
            out.push_str(&format!("- {} [id={}]\n", d.name, d.id));
            match unsafe { mgr.CreateDevice(0, &BSTR::from(d.id.as_str())) } {
                Ok(root) => {
                    let mut items = Vec::new();
                    collect_transferable_items(&root, &mut items);
                    out.push_str(&format!("  Connected OK, child items={}\n", items.len()));
                    for (idx, (it, cat, typ)) in items.iter().enumerate() {
                        let cat_name = if *cat == WIA_CATEGORY_FLATBED {
                            "FLATBED"
                        } else if *cat == WIA_CATEGORY_FEEDER {
                            "FEEDER"
                        } else if *cat == WIA_CATEGORY_AUTO {
                            "AUTO"
                        } else {
                            "OTHER"
                        };
                        let props_opt = it.cast::<IWiaPropertyStorage>().ok();
                        let xres = props_opt
                            .as_ref()
                            .and_then(|p| read_prop_i32(p, WIA_IPS_XRES))
                            .unwrap_or(-1);
                        let (w_res, xext_max, dt_ok, fmt_ok) = if let Some(p) = &props_opt {
                            let dt = write_prop_i32(p, WIA_IPA_DATATYPE, WIA_DATA_COLOR as i32).is_ok();
                            let negotiated = negotiate_prop_i32(p, WIA_IPS_XRES, 300);
                            let _ = write_prop_i32(p, WIA_IPS_XRES, negotiated);
                            let _ = write_prop_i32(p, WIA_IPS_YRES, negotiated);
                            let read_back = read_prop_i32(p, WIA_IPS_XRES).unwrap_or(-1);
                            let mx = get_prop_max_i32(p, WIA_IPS_XEXTENT).unwrap_or(-1);
                            let _ = write_prop_i32(p, WIA_IPA_TYMED, TYMED_FILE_VAL);
                            let f_guid = it
                                .cast::<IWiaTransfer>()
                                .ok()
                                .map(|t| pick_best_transfer_format(&t))
                                .unwrap_or(WiaImgFmt_BMP);
                            let fo = write_prop_guid(p, WIA_IPA_FORMAT, &f_guid).is_ok();
                            (read_back, mx, dt, fo)
                        } else {
                            (-1, -1, false, false)
                        };
                        let fmt = it
                            .cast::<IWiaTransfer>()
                            .ok()
                            .map(|t| pick_best_transfer_format(&t))
                            .unwrap_or(GUID::zeroed());
                        out.push_str(&format!(
                            "    [{idx}] cat={cat_name} type=0x{typ:X} init_dpi={xres} set300_dpi={w_res} max_x_px={xext_max} dt_ok={dt_ok} fmt_ok={fmt_ok} best_fmt={fmt:?}\n"
                        ));
                    }
                }
                Err(e) => {
                    out.push_str(&format!("  CreateDevice error: {e}\n"));
                }
            }
        }
    }
    out
}

/// Opens Windows Explorer and highlights the saved file.
pub fn reveal_in_explorer(path: &Path) {
    let _ = std::process::Command::new("explorer.exe")
        .arg(format!("/select,{}", path.display()))
        .spawn();
}
