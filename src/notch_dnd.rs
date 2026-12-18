//! Native Windows OLE Drag & Drop for Orbit Dynamic Notch.
//!
//! Provides:
//! 1. Outbound OLE Drag (`DoDragDrop`) for Library screenshot items using `CF_HDROP`
//!    so dragging a screenshot into Discord, Slack, WhatsApp, Browser, Explorer,
//!    VS Code, Desktop, etc. attaches/copies/pastes it natively.
//! 2. Inbound OLE Drop Target (`RegisterDragDrop` / `IDropTarget`) on the Dynamic
//!    Notch HWND so dragging ANY file/item (including Library items) onto the
//!    minimized notch reveals a circular Trash button (left wing) and safely moves
//!    dropped items to the Windows Recycle Bin (`FO_DELETE | FOF_ALLOWUNDO`).
//! 3. Temporary File Shelf zone on the notch body: dropping files/folders on the
//!    pill parks them by reference in [`crate::notch_shelf`], and dragging them
//!    back out starts a native `CF_HDROP` OLE drag.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Foundation::{
    DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, DV_E_FORMATETC,
    E_NOTIMPL, E_POINTER, HGLOBAL, HWND, POINT, POINTL, RECT, S_FALSE, S_OK,
};
use windows::Win32::System::Com::{
    DATADIR_GET, DVASPECT_CONTENT, FORMATETC, IAdviseSink, IDataObject, IDataObject_Impl,
    IEnumFORMATETC, IEnumSTATDATA, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock,
};
use windows::Win32::System::Ole::{
    CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DROPEFFECT_NONE,
    DoDragDrop, IDropSource, IDropSource_Impl, IDropTarget, IDropTarget_Impl, OleInitialize,
    RegisterDragDrop, RevokeDragDrop,
};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MK_RBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
use windows::Win32::UI::Shell::{
    DROPFILES, DragAcceptFiles, DragQueryFileW, FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION,
    FOF_NOERRORUI, FOF_SILENT, HDROP, SHFILEOPSTRUCTW, SHFileOperationW,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowRect};
use windows::core::{BOOL, PCWSTR, Ref, Result, implement, w};

use crate::log;

static LIBRARY_DRAG_ACTIVE: AtomicBool = AtomicBool::new(false);
static SHELF_DRAG_ACTIVE: AtomicBool = AtomicBool::new(false);
static DRAGGED_SHELF_ID: OnceLock<Mutex<Option<String>>> = OnceLock::new();
static EXTERNAL_DRAG_OVER_NOTCH: AtomicBool = AtomicBool::new(false);
static DRAG_OVER_TRASH: AtomicBool = AtomicBool::new(false);
static DRAG_OVER_SHELF: AtomicBool = AtomicBool::new(false);
static DRAG_OVER_OCR: AtomicBool = AtomicBool::new(false);
static DRAG_HAS_FILES: AtomicBool = AtomicBool::new(false);
static SYSTEM_DRAG_LATCHED: AtomicBool = AtomicBool::new(false);

/// First image path offered by an external drag (Explorer / Desktop / other apps).
static EXTERNAL_IMAGE_PATH: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

fn external_image_path() -> &'static Mutex<Option<PathBuf>> {
    EXTERNAL_IMAGE_PATH.get_or_init(|| Mutex::new(None))
}

fn dragged_shelf_id() -> &'static Mutex<Option<String>> {
    DRAGGED_SHELF_ID.get_or_init(|| Mutex::new(None))
}

struct DraggedLibraryItem {
    shot_id: String,
    file_path: PathBuf,
}

static DRAGGED_LIBRARY: OnceLock<Mutex<Option<DraggedLibraryItem>>> = OnceLock::new();

fn dragged_library() -> &'static Mutex<Option<DraggedLibraryItem>> {
    DRAGGED_LIBRARY.get_or_init(|| Mutex::new(None))
}

pub fn is_library_drag_active() -> bool {
    LIBRARY_DRAG_ACTIVE.load(Ordering::Acquire)
}

/// Detects whether Windows Shell / Explorer / Desktop / Chrome has an active
/// OLE drag-image window (`SysDragImage`) while the left mouse button is held down.
/// Latches true for the entire duration of the drag until `VK_LBUTTON` is released,
/// so the Trash button NEVER disappears when the cursor passes over `DROPEFFECT_NONE`
/// ("unable") areas where Windows temporarily hides `SysDragImage`.
pub fn is_system_item_drag_active() -> bool {
    unsafe {
        let lbtn_down = (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0;
        if !lbtn_down {
            SYSTEM_DRAG_LATCHED.store(false, Ordering::Release);
            return false;
        }
        if SYSTEM_DRAG_LATCHED.load(Ordering::Acquire) {
            return true;
        }
        if FindWindowW(w!("SysDragImage"), None).is_ok()
            || EXTERNAL_DRAG_OVER_NOTCH.load(Ordering::Acquire)
        {
            SYSTEM_DRAG_LATCHED.store(true, Ordering::Release);
            return true;
        }
        false
    }
}

pub fn is_drag_trash_visible() -> bool {
    LIBRARY_DRAG_ACTIVE.load(Ordering::Acquire)
        || SHELF_DRAG_ACTIVE.load(Ordering::Acquire)
        || EXTERNAL_DRAG_OVER_NOTCH.load(Ordering::Acquire)
        || is_system_item_drag_active()
}

pub fn is_drag_over_trash() -> bool {
    DRAG_OVER_TRASH.load(Ordering::Acquire)
}

pub fn is_drag_over_shelf() -> bool {
    DRAG_OVER_SHELF.load(Ordering::Acquire)
}

pub fn is_drag_over_ocr() -> bool {
    DRAG_OVER_OCR.load(Ordering::Acquire)
}

/// Returns the file path of the image currently being dragged out of the
/// Library/shelf, if the dragged item is an image.
pub fn dragged_image_path() -> Option<PathBuf> {
    if let Ok(g) = dragged_shelf_id().lock() {
        if let Some(id) = g.as_deref() {
            if let Some(path) = crate::notch_shelf::get_path(id) {
                if crate::notch_shelf::item_kind(&path) == "image" {
                    return Some(path);
                }
            }
        }
    }
    if let Ok(g) = dragged_library().lock() {
        if let Some(item) = g.as_ref() {
            if item.file_path.exists()
                && crate::notch_shelf::item_kind(&item.file_path) == "image"
            {
                return Some(item.file_path.clone());
            }
        }
    }
    if let Ok(g) = external_image_path().lock() {
        if let Some(path) = g.as_ref() {
            if path.exists() && crate::notch_shelf::item_kind(path) == "image" {
                return Some(path.clone());
            }
        }
    }
    None
}

/// True while an image item is being dragged out of the Library/shelf.
pub fn is_image_drag_active() -> bool {
    dragged_image_path().is_some()
}

/// Registers the Dynamic Notch HWND as a native Windows OLE Drop Target.
/// Must be called on the UI thread (where `OleInitialize` is active).
pub fn register_notch_drop_target(hwnd: HWND) {
    let target: IDropTarget = NotchDropTarget { hwnd }.into();
    unsafe {
        // Ensure OLE is initialized on the UI thread before RegisterDragDrop.
        let _ = OleInitialize(None);
        // Disable legacy WM_DROPFILES so it does not interfere with OLE IDropTarget.
        DragAcceptFiles(hwnd, false);
        // Winit registers its own default OLE drop target on window creation;
        // revoke it first so our NotchDropTarget takes over cleanly.
        let _ = RevokeDragDrop(hwnd);
        if let Err(e) = RegisterDragDrop(hwnd, &target) {
            log!("notch_dnd: RegisterDragDrop failed: {e}");
        } else {
            log!("notch_dnd: RegisterDragDrop succeeded for {:?}", hwnd);
        }
    }
}

/// Runs the blocking OLE drag loop on the UI thread. Callers first prepare
/// drag state, let Slint repaint (so the OCR drop pill is visible), then call
/// this from a short timer on the UI thread.
fn run_outbound_drag(file_path: PathBuf) {
    let data_obj: IDataObject = FileDataObject { file_path }.into();
    let drop_source: IDropSource = SimpleDropSource.into();
    let mut effect = DROPEFFECT_NONE;
    unsafe {
        let _ = DoDragDrop(
            &data_obj,
            &drop_source,
            DROPEFFECT_COPY | DROPEFFECT_MOVE,
            &mut effect,
        );
    }
}

fn clear_outbound_drag_state() {
    EXTERNAL_DRAG_OVER_NOTCH.store(false, Ordering::Release);
    DRAG_OVER_TRASH.store(false, Ordering::Release);
    DRAG_OVER_SHELF.store(false, Ordering::Release);
    DRAG_OVER_OCR.store(false, Ordering::Release);
    DRAG_HAS_FILES.store(false, Ordering::Release);
    if let Ok(mut g) = dragged_library().lock() {
        *g = None;
    }
    if let Ok(mut g) = dragged_shelf_id().lock() {
        *g = None;
    }
    if let Ok(mut g) = external_image_path().lock() {
        *g = None;
    }
}

/// Prepares a Library screenshot drag. Call [`run_prepared_drag`] afterwards
/// on the UI thread once Slint has rendered the drag overlay.
pub fn begin_library_file_drag(file_path: PathBuf, shot_id: String) -> bool {
    if !file_path.exists() {
        return false;
    }
    if LIBRARY_DRAG_ACTIVE.swap(true, Ordering::AcqRel) {
        return false;
    }
    if let Ok(mut g) = dragged_library().lock() {
        *g = Some(DraggedLibraryItem {
            shot_id,
            file_path,
        });
    }
    true
}

/// Prepares a copy-only Shelf drag. The shelf keeps its reference; targets
/// receive `CF_HDROP`.
pub fn begin_shelf_file_drag(id: &str) -> bool {
    let Some(file_path) = crate::notch_shelf::get_path(id) else {
        return false;
    };
    if !file_path.exists() {
        return false;
    }
    if SHELF_DRAG_ACTIVE.swap(true, Ordering::AcqRel) {
        return false;
    }
    if let Ok(mut g) = dragged_shelf_id().lock() {
        *g = Some(id.to_string());
    }
    true
}

/// Runs the blocking OLE drag for the prepared Library/Shelf item and clears
/// all drag state when it returns. Must be called on the UI thread.
pub fn run_prepared_drag() {
    let button_down =
        unsafe { (GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16 & 0x8000) != 0 };
    if !button_down {
        LIBRARY_DRAG_ACTIVE.store(false, Ordering::Release);
        SHELF_DRAG_ACTIVE.store(false, Ordering::Release);
        clear_outbound_drag_state();
        return;
    }

    let file_path = dragged_library()
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|item| item.file_path.clone()))
        .or_else(|| {
            dragged_shelf_id()
                .lock()
                .ok()
                .and_then(|g| g.as_deref().and_then(crate::notch_shelf::get_path))
        });
    if let Some(path) = file_path {
        if path.exists() {
            run_outbound_drag(path);
        }
    }
    LIBRARY_DRAG_ACTIVE.store(false, Ordering::Release);
    SHELF_DRAG_ACTIVE.store(false, Ordering::Release);
    clear_outbound_drag_state();
}

/// Opens the Windows Recycle Bin folder in File Explorer.
pub fn open_recycle_bin() {
    let _ = std::process::Command::new("explorer.exe")
        .arg("shell:RecycleBinFolder")
        .spawn();
}

/// Moves one or more files/folders safely to the Windows Recycle Bin.
pub fn move_paths_to_recycle_bin(paths: &[PathBuf]) -> bool {
    if paths.is_empty() {
        return false;
    }
    // SHFileOperationW expects double-null-terminated UTF-16 list of paths
    let mut wide: Vec<u16> = Vec::new();
    for p in paths {
        if !p.exists() {
            continue;
        }
        wide.extend(OsStr::new(p).encode_wide());
        wide.push(0);
    }
    if wide.is_empty() {
        return false;
    }
    wide.push(0);

    let mut op = SHFILEOPSTRUCTW {
        hwnd: HWND::default(),
        wFunc: FO_DELETE,
        pFrom: PCWSTR(wide.as_ptr()),
        pTo: PCWSTR::null(),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI).0 as u16,
        fAnyOperationsAborted: BOOL(0),
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: PCWSTR::null(),
    };
    let rc = unsafe { SHFileOperationW(&mut op) };
    if rc != 0 {
        log!("notch_dnd: SHFileOperationW recycle failed with code {rc}");
        false
    } else {
        true
    }
}

/// Builds a `TYMED_HGLOBAL` `DROPFILES` memory block for a single file path.
unsafe fn build_hdrop_hglobal(path: &Path) -> Result<HGLOBAL> {
    let mut wide: Vec<u16> = OsStr::new(path).encode_wide().collect();
    wide.push(0); // null terminate path
    wide.push(0); // double-null terminate list

    let header_size = std::mem::size_of::<DROPFILES>();
    let total_bytes = header_size + wide.len() * std::mem::size_of::<u16>();

    unsafe {
        let hmem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, total_bytes)?;
        let ptr = GlobalLock(hmem) as *mut u8;
        if ptr.is_null() {
            return Err(E_POINTER.into());
        }
        let df = DROPFILES {
            pFiles: header_size as u32,
            pt: POINT { x: 0, y: 0 },
            fNC: BOOL(0),
            fWide: BOOL(1),
        };
        std::ptr::copy_nonoverlapping(&df as *const _ as *const u8, ptr, header_size);
        std::ptr::copy_nonoverlapping(
            wide.as_ptr() as *const u8,
            ptr.add(header_size),
            wide.len() * std::mem::size_of::<u16>(),
        );
        let _ = GlobalUnlock(hmem);
        Ok(hmem)
    }
}

/// Extracts file paths from an `IDataObject`'s `CF_HDROP` format.
unsafe fn extract_hdrop_paths(data_obj: &IDataObject) -> Vec<PathBuf> {
    let fmt = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    let mut paths = Vec::new();
    unsafe {
        if let Ok(stg) = data_obj.GetData(&fmt) {
            if stg.tymed == TYMED_HGLOBAL.0 as u32 {
                let hdrop = HDROP(stg.u.hGlobal.0);
                let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
                for i in 0..count {
                    let len = DragQueryFileW(hdrop, i, None);
                    if len > 0 {
                        let mut buf = vec![0u16; (len + 1) as usize];
                        let copied = DragQueryFileW(hdrop, i, Some(&mut buf));
                        if copied > 0 {
                            let s = String::from_utf16_lossy(&buf[..copied as usize]);
                            paths.push(PathBuf::from(s));
                        }
                    }
                }
            }
            windows::Win32::System::Ole::ReleaseStgMedium(&stg as *const _ as *mut _);
        }
    }
    paths
}

struct DropGeometry {
    x: f32,
    y: f32,
    win_w: f32,
    win_h: f32,
    pill_left: f32,
    pill_w: f32,
    pill_h: f32,
}

fn drop_geometry(hwnd: HWND, pt: POINTL) -> Option<DropGeometry> {
    unsafe {
        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_err() {
            return None;
        }
        let dpi = GetDpiForWindow(hwnd);
        let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
        let win_w = (rc.right - rc.left).max(1) as f32 / scale;
        let win_h = (rc.bottom - rc.top).max(1) as f32 / scale;
        let (pill_w, pill_h) = crate::notch_window::active_pill_size();
        let pill_w = if pill_w > 0 { pill_w as f32 } else { 332.0 };
        let pill_h = if pill_h > 0 { pill_h as f32 } else { 34.0 };
        Some(DropGeometry {
            x: (pt.x - rc.left) as f32 / scale,
            y: (pt.y - rc.top) as f32 / scale,
            win_w,
            win_h,
            pill_left: ((win_w - pill_w) / 2.0).max(0.0),
            pill_w,
            pill_h,
        })
    }
}

/// Trash zone: the left wing outside the pill where the circular Trash button sits.
fn is_point_in_trash_zone(hwnd: HWND, pt: POINTL) -> bool {
    let Some(g) = drop_geometry(hwnd, pt) else {
        return false;
    };
    let zone_left = (g.pill_left - 52.0).max(0.0);
    let zone_right = (g.pill_left - 2.0).max(4.0);
    g.x >= zone_left && g.x <= zone_right && g.y >= 0.0 && g.y <= 46.0
}

/// Shelf zone: the notch pill body itself (outside the Trash wing).
fn is_point_in_shelf_zone(hwnd: HWND, pt: POINTL) -> bool {
    let Some(g) = drop_geometry(hwnd, pt) else {
        return false;
    };
    g.x >= (g.pill_left - 2.0).max(0.0)
        && g.x <= g.pill_left + g.pill_w + 6.0
        && g.y >= 0.0
        && g.y <= g.win_h.max(g.pill_h + 8.0)
}

/// OCR pill zone: immediately left of the Library capture pill in the expanded
/// notch header (logical window coordinates). UI mirrors these layout constants.
fn is_point_in_ocr_zone(hwnd: HWND, pt: POINTL) -> bool {
    let Some(g) = drop_geometry(hwnd, pt) else {
        return false;
    };
    let container_left = ((g.win_w - 480.0) / 2.0).max(0.0);
    let content_right = container_left + 16.0 + 448.0;
    let zone_left = content_right - 204.0;
    let zone_right = content_right - 130.0;
    g.x >= zone_left && g.x <= zone_right && g.y >= 52.0 && g.y <= 92.0
}

/// Returns true when the dragged `IDataObject` offers a `CF_HDROP` file list.
unsafe fn object_has_hdrop(data_obj: &IDataObject) -> bool {
    for aspect in [DVASPECT_CONTENT.0, 0] {
        let fmt = FORMATETC {
            cfFormat: CF_HDROP.0,
            ptd: std::ptr::null_mut(),
            dwAspect: aspect,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        };
        if unsafe { data_obj.QueryGetData(&fmt).is_ok() } {
            return true;
        }
    }
    false
}

fn resolve_drop_effect(allowed: DROPEFFECT, preferred: DROPEFFECT) -> DROPEFFECT {
    if allowed == DROPEFFECT_NONE {
        return preferred;
    }
    if (allowed.0 & preferred.0) != 0 {
        return preferred;
    }
    for candidate in [DROPEFFECT_COPY, DROPEFFECT_MOVE, DROPEFFECT_LINK] {
        if (allowed.0 & candidate.0) != 0 {
            return candidate;
        }
    }
    preferred
}

fn update_drag_hover(hwnd: HWND, pt: POINTL, pdweffect: *mut DROPEFFECT) {
    let has_files = DRAG_HAS_FILES.load(Ordering::Acquire);
    let image_drag = dragged_image_path().is_some();
    let over_ocr = has_files && image_drag && is_point_in_ocr_zone(hwnd, pt);
    let over_trash = has_files && !over_ocr && is_point_in_trash_zone(hwnd, pt);
    let over_shelf = has_files && !over_trash && !over_ocr && is_point_in_shelf_zone(hwnd, pt);
    DRAG_OVER_OCR.store(over_ocr, Ordering::Release);
    DRAG_OVER_TRASH.store(over_trash, Ordering::Release);
    DRAG_OVER_SHELF.store(over_shelf, Ordering::Release);
    if !pdweffect.is_null() {
        unsafe {
            let allowed = *pdweffect;
            *pdweffect = if over_ocr {
                resolve_drop_effect(allowed, DROPEFFECT_COPY)
            } else if over_trash {
                resolve_drop_effect(allowed, DROPEFFECT_MOVE)
            } else if over_shelf {
                resolve_drop_effect(allowed, DROPEFFECT_COPY)
            } else {
                DROPEFFECT_NONE
            };
        }
    }
}

// ============================================================================
// COM Implementations: IDataObject, IDropSource, IDropTarget
// ============================================================================

#[implement(IDataObject)]
struct FileDataObject {
    file_path: PathBuf,
}

impl IDataObject_Impl for FileDataObject_Impl {
    fn GetData(&self, pformatetcin: *const FORMATETC) -> Result<STGMEDIUM> {
        if pformatetcin.is_null() {
            return Err(E_POINTER.into());
        }
        let fmt = unsafe { &*pformatetcin };
        if fmt.cfFormat == CF_HDROP.0
            && (fmt.tymed & TYMED_HGLOBAL.0 as u32) != 0
            && (fmt.dwAspect == DVASPECT_CONTENT.0 || fmt.dwAspect == 0)
        {
            let hmem = unsafe { build_hdrop_hglobal(&self.file_path)? };
            return Ok(STGMEDIUM {
                tymed: TYMED_HGLOBAL.0 as u32,
                u: STGMEDIUM_0 { hGlobal: hmem },
                pUnkForRelease: std::mem::ManuallyDrop::new(None),
            });
        }
        Err(DV_E_FORMATETC.into())
    }

    fn GetDataHere(&self, _pformatetc: *const FORMATETC, _pmedium: *mut STGMEDIUM) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn QueryGetData(&self, pformatetc: *const FORMATETC) -> windows::core::HRESULT {
        if pformatetc.is_null() {
            return E_POINTER;
        }
        let fmt = unsafe { &*pformatetc };
        if fmt.cfFormat == CF_HDROP.0 && (fmt.tymed & TYMED_HGLOBAL.0 as u32) != 0 {
            S_OK
        } else {
            DV_E_FORMATETC
        }
    }

    fn GetCanonicalFormatEtc(
        &self,
        _pformatectin: *const FORMATETC,
        pformatetcout: *mut FORMATETC,
    ) -> windows::core::HRESULT {
        if !pformatetcout.is_null() {
            unsafe {
                (*pformatetcout).ptd = std::ptr::null_mut();
            }
        }
        windows::Win32::Foundation::DATA_S_SAMEFORMATETC
    }

    fn SetData(
        &self,
        _pformatetc: *const FORMATETC,
        _pmedium: *const STGMEDIUM,
        _frelease: BOOL,
    ) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn EnumFormatEtc(&self, dwdirection: u32) -> Result<IEnumFORMATETC> {
        if dwdirection != DATADIR_GET.0 as u32 {
            return Err(E_NOTIMPL.into());
        }
        let formats = [FORMATETC {
            cfFormat: CF_HDROP.0,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        }];
        unsafe { windows::Win32::UI::Shell::SHCreateStdEnumFmtEtc(&formats) }
    }

    fn DAdvise(
        &self,
        _pformatetc: *const FORMATETC,
        _advf: u32,
        _padvsink: Ref<'_, IAdviseSink>,
    ) -> Result<u32> {
        Err(E_NOTIMPL.into())
    }

    fn DUnadvise(&self, _dwconnection: u32) -> Result<()> {
        Err(E_NOTIMPL.into())
    }

    fn EnumDAdvise(&self) -> Result<IEnumSTATDATA> {
        Err(E_NOTIMPL.into())
    }
}

#[implement(IDropSource)]
struct SimpleDropSource;

impl IDropSource_Impl for SimpleDropSource_Impl {
    fn QueryContinueDrag(
        &self,
        fescapepressed: BOOL,
        grfkeystate: MODIFIERKEYS_FLAGS,
    ) -> windows::core::HRESULT {
        if fescapepressed.as_bool() || (grfkeystate.0 & MK_RBUTTON.0) != 0 {
            return DRAGDROP_S_CANCEL;
        }
        if (grfkeystate.0 & MK_LBUTTON.0) == 0 {
            return DRAGDROP_S_DROP;
        }
        S_OK
    }

    fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> windows::core::HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

#[implement(IDropTarget)]
struct NotchDropTarget {
    hwnd: HWND,
}

impl IDropTarget_Impl for NotchDropTarget_Impl {
    fn DragEnter(
        &self,
        pdataobj: Ref<'_, IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        let internal_drag =
            LIBRARY_DRAG_ACTIVE.load(Ordering::Acquire) || SHELF_DRAG_ACTIVE.load(Ordering::Acquire);
        let has_files = internal_drag
            || pdataobj
                .as_ref()
                .map(|obj| unsafe { object_has_hdrop(obj) })
                .unwrap_or(false);
        if !has_files {
            log!("notch_dnd: DragEnter without CF_HDROP at ({}, {})", pt.x, pt.y);
        }
        // Remember the first image offered by an external file drag so the UI
        // can reveal the OCR drop pill while the user is still dragging.
        let external_image = if internal_drag {
            None
        } else {
            pdataobj
                .as_ref()
                .map(|obj| unsafe { extract_hdrop_paths(obj) })
                .unwrap_or_default()
                .into_iter()
                .find(|p| crate::notch_shelf::item_kind(p) == "image")
        };
        if let Ok(mut g) = external_image_path().lock() {
            *g = external_image;
        }
        DRAG_HAS_FILES.store(has_files, Ordering::Release);
        EXTERNAL_DRAG_OVER_NOTCH.store(true, Ordering::Release);
        update_drag_hover(self.hwnd, *pt, pdweffect);
        Ok(())
    }

    fn DragOver(
        &self,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        EXTERNAL_DRAG_OVER_NOTCH.store(true, Ordering::Release);
        update_drag_hover(self.hwnd, *pt, pdweffect);
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        EXTERNAL_DRAG_OVER_NOTCH.store(false, Ordering::Release);
        DRAG_OVER_TRASH.store(false, Ordering::Release);
        DRAG_OVER_SHELF.store(false, Ordering::Release);
        DRAG_OVER_OCR.store(false, Ordering::Release);
        DRAG_HAS_FILES.store(false, Ordering::Release);
        if let Ok(mut g) = external_image_path().lock() {
            *g = None;
        }
        Ok(())
    }

    fn Drop(
        &self,
        pdataobj: Ref<'_, IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        let lib_item = dragged_library().lock().ok().and_then(|mut g| g.take());
        let shelf_drag_id = dragged_shelf_id().lock().ok().and_then(|mut g| g.take());
        let is_shelf_drag = shelf_drag_id.is_some();
        let external_image = external_image_path()
            .lock()
            .ok()
            .and_then(|mut g| g.take())
            .or_else(|| {
                pdataobj
                    .as_ref()
                    .map(|obj| unsafe { extract_hdrop_paths(obj) })
                    .unwrap_or_default()
                    .into_iter()
                    .find(|p| crate::notch_shelf::item_kind(p) == "image")
            });
        let dragged_image = lib_item
            .as_ref()
            .map(|item| item.file_path.clone())
            .or_else(|| {
                shelf_drag_id
                    .as_deref()
                    .and_then(crate::notch_shelf::get_path)
            })
            .filter(|p| crate::notch_shelf::item_kind(p) == "image")
            .or(external_image);

        let has_files = DRAG_HAS_FILES.load(Ordering::Acquire)
            || lib_item.is_some()
            || is_shelf_drag
            || dragged_image.is_some()
            || pdataobj
                .as_ref()
                .map(|obj| unsafe { object_has_hdrop(obj) })
                .unwrap_or(false);
        let dropped_on_ocr =
            has_files && dragged_image.is_some() && is_point_in_ocr_zone(self.hwnd, *pt);
        let dropped_on_trash =
            has_files && !dropped_on_ocr && is_point_in_trash_zone(self.hwnd, *pt);
        let dropped_on_shelf = has_files
            && !dropped_on_ocr
            && !dropped_on_trash
            && is_point_in_shelf_zone(self.hwnd, *pt);
        EXTERNAL_DRAG_OVER_NOTCH.store(false, Ordering::Release);
        DRAG_OVER_TRASH.store(false, Ordering::Release);
        DRAG_OVER_SHELF.store(false, Ordering::Release);
        DRAG_OVER_OCR.store(false, Ordering::Release);
        DRAG_HAS_FILES.store(false, Ordering::Release);
        SYSTEM_DRAG_LATCHED.store(false, Ordering::Release);

        // Dropping outside every target cleanly cancels.
        if !dropped_on_ocr && !dropped_on_trash && !dropped_on_shelf {
            log!(
                "notch_dnd: Drop ignored outside zones (has_files={}, pt=({}, {}))",
                has_files,
                pt.x,
                pt.y
            );
            if !pdweffect.is_null() {
                unsafe {
                    *pdweffect = DROPEFFECT_NONE;
                }
            }
            return Ok(());
        }

        // Image dropped on the OCR pill: recognize text and copy it to clipboard.
        if dropped_on_ocr {
            if let Some(path) = dragged_image {
                log!("notch_dnd: OCR drop for {}", path.display());
                crate::notch_ocr::start_path(path);
                if !pdweffect.is_null() {
                    unsafe {
                        *pdweffect = resolve_drop_effect(*pdweffect, DROPEFFECT_COPY);
                    }
                }
                return Ok(());
            }
        }

        // Dropping a Shelf item back onto the notch body is a no-op (keeps it parked).
        if dropped_on_shelf && is_shelf_drag {
            if !pdweffect.is_null() {
                unsafe {
                    *pdweffect = resolve_drop_effect(*pdweffect, DROPEFFECT_COPY);
                }
            }
            return Ok(());
        }

        let mut handled = false;
        let mut effect = DROPEFFECT_NONE;

        if dropped_on_shelf {
            // Park files/folders on the temporary File Shelf (originals untouched).
            if let Some(item) = lib_item {
                let added = crate::notch_shelf::add_paths(&[item.file_path]);
                if added > 0 {
                    crate::notch_shelf::mark_just_dropped();
                    handled = true;
                    log!("notch_dnd: added library item {} to shelf", item.shot_id);
                }
            } else if let Some(obj) = pdataobj.as_ref() {
                let paths = unsafe { extract_hdrop_paths(obj) };
                if paths.is_empty() {
                    log!("notch_dnd: Drop on shelf had no CF_HDROP paths");
                } else {
                    let added = crate::notch_shelf::add_paths(&paths);
                    if added > 0 {
                        crate::notch_shelf::mark_just_dropped();
                        handled = true;
                        log!("notch_dnd: added {} item(s) to Library Shelf", added);
                    }
                }
            }
            if handled {
                let allowed = if pdweffect.is_null() {
                    DROPEFFECT_COPY
                } else {
                    unsafe { *pdweffect }
                };
                effect = resolve_drop_effect(allowed, DROPEFFECT_COPY);
            }
        } else if dropped_on_trash {
            if let Some(item) = lib_item {
                // Library screenshot item dragged onto Trash: remove from Library & recycle.
                let removed = crate::notch_screenshot::remove_history_item(&item.shot_id);
                let path = removed.unwrap_or(item.file_path);
                if move_paths_to_recycle_bin(&[path]) {
                    handled = true;
                    effect = DROPEFFECT_MOVE;
                }
                log!("notch_dnd: trashed library item {}", item.shot_id);
            } else if let Some(shelf_id) = shelf_drag_id {
                // Shelf item dragged onto Trash: recycle the source & unpark it.
                if let Some(path) = crate::notch_shelf::remove(&shelf_id) {
                    if move_paths_to_recycle_bin(&[path]) {
                        handled = true;
                        effect = DROPEFFECT_MOVE;
                    }
                }
            } else if let Some(obj) = pdataobj.as_ref() {
                // External drag (Explorer / Desktop / other apps): recycle dropped files.
                let paths = unsafe { extract_hdrop_paths(obj) };
                if !paths.is_empty() && move_paths_to_recycle_bin(&paths) {
                    handled = true;
                    effect = DROPEFFECT_MOVE;
                    log!(
                        "notch_dnd: moved {} external item(s) to Recycle Bin",
                        paths.len()
                    );
                }
            }
        }

        if !pdweffect.is_null() {
            unsafe {
                *pdweffect = if handled { effect } else { DROPEFFECT_NONE };
            }
        }
        let _ = S_FALSE;
        Ok(())
    }
}
