//! Native Windows OLE Drag & Drop for Orbit Dynamic Notch.
//!
//! Provides:
//! 1. Outbound OLE Drag (`DoDragDrop`) for Library screenshot items using `CF_HDROP`
//!    so dragging a screenshot into Discord, Slack, WhatsApp, Browser, Explorer,
//!    VS Code, Desktop, etc. attaches/copies/pastes it natively.
//! 2. Inbound OLE Drop Target (`RegisterDragDrop` / `IDropTarget`) on the Dynamic
//!    Notch HWND so dragging ANY file/item (including Library items) onto the
//!    minimized notch reveals a circular Trash button and safely moves dropped
//!    items to the Windows Recycle Bin (`FO_DELETE | FOF_ALLOWUNDO`).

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
    CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_MOVE, DROPEFFECT_NONE, DoDragDrop,
    IDropSource, IDropSource_Impl, IDropTarget, IDropTarget_Impl, RegisterDragDrop, RevokeDragDrop,
};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MK_RBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
use windows::Win32::UI::Shell::{
    DROPFILES, DragQueryFileW, FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI,
    FOF_SILENT, HDROP, SHFILEOPSTRUCTW, SHFileOperationW,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowRect};
use windows::core::{BOOL, PCWSTR, Ref, Result, implement, w};

use crate::log;

static LIBRARY_DRAG_ACTIVE: AtomicBool = AtomicBool::new(false);
static EXTERNAL_DRAG_OVER_NOTCH: AtomicBool = AtomicBool::new(false);
static DRAG_OVER_TRASH: AtomicBool = AtomicBool::new(false);
static SYSTEM_DRAG_LATCHED: AtomicBool = AtomicBool::new(false);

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
        || EXTERNAL_DRAG_OVER_NOTCH.load(Ordering::Acquire)
        || is_system_item_drag_active()
}

pub fn is_drag_over_trash() -> bool {
    DRAG_OVER_TRASH.load(Ordering::Acquire)
}

/// Registers the Dynamic Notch HWND as a native Windows OLE Drop Target.
/// Must be called on the UI thread (where `OleInitialize` is active).
pub fn register_notch_drop_target(hwnd: HWND) {
    let target: IDropTarget = NotchDropTarget { hwnd }.into();
    unsafe {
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

/// Starts a native Windows OLE Drag-and-Drop operation for a Library screenshot file.
/// Blocks in the standard OLE modal drag loop on the UI thread until the user drops or cancels.
pub fn start_library_file_drag(file_path: PathBuf, shot_id: String) {
    if !file_path.exists() {
        return;
    }
    if LIBRARY_DRAG_ACTIVE.swap(true, Ordering::AcqRel) {
        return;
    }
    if let Ok(mut g) = dragged_library().lock() {
        *g = Some(DraggedLibraryItem {
            shot_id: shot_id.clone(),
            file_path: file_path.clone(),
        });
    }

    let data_obj: IDataObject = FileDataObject {
        file_path: file_path.clone(),
    }
    .into();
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

    LIBRARY_DRAG_ACTIVE.store(false, Ordering::Release);
    EXTERNAL_DRAG_OVER_NOTCH.store(false, Ordering::Release);
    DRAG_OVER_TRASH.store(false, Ordering::Release);
    if let Ok(mut g) = dragged_library().lock() {
        *g = None;
    }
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

fn is_point_in_trash_zone(hwnd: HWND, pt: POINTL) -> bool {
    unsafe {
        let mut rc = RECT::default();
        if GetWindowRect(hwnd, &mut rc).is_err() {
            return false;
        }
        let dpi = GetDpiForWindow(hwnd);
        let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
        let local_x = (pt.x - rc.left) as f32 / scale;
        let local_y = (pt.y - rc.top) as f32 / scale;
        // Trash button sits in the top-left 48px wing (0..48px X, 0..46px Y).
        // Dropping anywhere else on the notch body cleanly cancels the drag.
        local_x >= 0.0 && local_x <= 48.0 && local_y >= 0.0 && local_y <= 46.0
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
        _pdataobj: Ref<'_, IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        EXTERNAL_DRAG_OVER_NOTCH.store(true, Ordering::Release);
        let over_trash = is_point_in_trash_zone(self.hwnd, *pt);
        DRAG_OVER_TRASH.store(over_trash, Ordering::Release);
        if !pdweffect.is_null() {
            unsafe {
                *pdweffect = if over_trash {
                    DROPEFFECT_MOVE
                } else {
                    DROPEFFECT_NONE
                };
            }
        }
        Ok(())
    }

    fn DragOver(
        &self,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        EXTERNAL_DRAG_OVER_NOTCH.store(true, Ordering::Release);
        let over_trash = is_point_in_trash_zone(self.hwnd, *pt);
        DRAG_OVER_TRASH.store(over_trash, Ordering::Release);
        if !pdweffect.is_null() {
            unsafe {
                *pdweffect = if over_trash {
                    DROPEFFECT_MOVE
                } else {
                    DROPEFFECT_NONE
                };
            }
        }
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        EXTERNAL_DRAG_OVER_NOTCH.store(false, Ordering::Release);
        DRAG_OVER_TRASH.store(false, Ordering::Release);
        Ok(())
    }

    fn Drop(
        &self,
        pdataobj: Ref<'_, IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        let dropped_on_trash = is_point_in_trash_zone(self.hwnd, *pt);
        EXTERNAL_DRAG_OVER_NOTCH.store(false, Ordering::Release);
        DRAG_OVER_TRASH.store(false, Ordering::Release);
        SYSTEM_DRAG_LATCHED.store(false, Ordering::Release);

        // If dropped back on the notch body (outside the Trash button), cleanly cancel!
        if !dropped_on_trash {
            if !pdweffect.is_null() {
                unsafe {
                    *pdweffect = DROPEFFECT_NONE;
                }
            }
            return Ok(());
        }

        let mut handled = false;
        // 1. If dragging a Library screenshot item onto the Trash button, delete from Library & recycle file
        let lib_item = dragged_library()
            .lock()
            .ok()
            .and_then(|mut g| g.take());
        if let Some(item) = lib_item {
            let removed = crate::notch_screenshot::remove_history_item(&item.shot_id);
            let path = removed.unwrap_or(item.file_path);
            let _ = move_paths_to_recycle_bin(&[path]);
            handled = true;
            log!("notch_dnd: trashed library item {}", item.shot_id);
        } else if let Some(obj) = pdataobj.as_ref() {
            // 2. External drag (Explorer / Desktop / other apps): move dropped files to Recycle Bin
            let paths = unsafe { extract_hdrop_paths(obj) };
            if !paths.is_empty() {
                if move_paths_to_recycle_bin(&paths) {
                    handled = true;
                    log!("notch_dnd: moved {} external item(s) to Recycle Bin", paths.len());
                }
            }
        }

        if !pdweffect.is_null() {
            unsafe {
                *pdweffect = if handled {
                    DROPEFFECT_MOVE
                } else {
                    DROPEFFECT_NONE
                };
            }
        }
        let _ = S_FALSE;
        Ok(())
    }
}
