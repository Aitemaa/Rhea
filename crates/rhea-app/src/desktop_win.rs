//! Windows desktop services: shell, Recycle Bin, folder picker, clipboard and sounds.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use windows::Win32::Foundation::{ERROR_CANCELLED, GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
    CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::UI::Shell::{
    DROPFILES, FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
    FOF_WANTNUKEWARNING, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog,
    ILCreateFromPathW, ILFree, IShellItem, SHCreateItemFromParsingName, SHFILEOPSTRUCTW,
    SHFileOperationW, SHOpenFolderAndSelectItems, SIGDN_FILESYSPATH, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOW;
use windows::core::{HRESULT, PCWSTR, w};

use crate::app::Desktop;
use crate::chime;

const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;

pub const DESKTOP: Desktop = Desktop {
    open,
    reveal,
    trash,
    pick_folder,
    paste,
    play,
};

static MAIN_WINDOW: AtomicUsize = AtomicUsize::new(0);

/// The window that dialogs open in front of.
pub fn set_main_window(hwnd: HWND) {
    MAIN_WINDOW.store(hwnd.0 as usize, Ordering::Relaxed);
}

fn main_window() -> Option<HWND> {
    let raw = MAIN_WINDOW.load(Ordering::Relaxed);
    (raw != 0).then_some(HWND(raw as *mut std::ffi::c_void))
}

fn to_wide_z(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Runs shell work with single-threaded COM, which shell extensions expect.
fn with_com<T>(work: impl FnOnce() -> T) -> T {
    // SAFETY: balanced with `CoUninitialize` below whenever it succeeds.
    let initialized =
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
    let result = work();
    if initialized.is_ok() {
        // SAFETY: paired with the successful `CoInitializeEx` above.
        unsafe { CoUninitialize() };
    }
    result
}

fn open(path: &Path) -> Result<(), String> {
    with_com(|| {
        let wide = to_wide_z(path.as_os_str());
        // SAFETY: `wide` is null-terminated and outlives the call.
        let result = unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                PCWSTR(wide.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOW,
            )
        };
        if result.0 as usize > 32 {
            Ok(())
        } else {
            Err(format!(
                "Could not open {}. It may have been moved, or no app can play it.",
                path.display()
            ))
        }
    })
}

fn reveal(path: &Path) -> Result<(), String> {
    with_com(|| {
        let wide = to_wide_z(path.as_os_str());
        // SAFETY: `wide` is null-terminated; the returned list is freed below.
        let item = unsafe { ILCreateFromPathW(PCWSTR(wide.as_ptr())) };
        if item.is_null() {
            return Err(format!("{} was not found.", path.display()));
        }
        // SAFETY: `item` is a valid absolute item list owned by this function.
        unsafe {
            let shown = SHOpenFolderAndSelectItems(item, None, 0);
            ILFree(Some(item));
            shown.map_err(|e| format!("Could not show {}: {e}", path.display()))
        }
    })
}

fn trash(path: &Path) -> Result<(), String> {
    with_com(|| {
        let mut from = to_wide_z(path.as_os_str());
        from.push(0);
        let flags =
            FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT | FOF_WANTNUKEWARNING;
        let mut operation = SHFILEOPSTRUCTW {
            hwnd: main_window().unwrap_or_default(),
            wFunc: FO_DELETE,
            pFrom: PCWSTR(from.as_ptr()),
            fFlags: flags.0 as u16,
            ..Default::default()
        };
        // SAFETY: `from` is double null-terminated and outlives the call.
        let code = unsafe { SHFileOperationW(&mut operation) };
        if code != 0 {
            Err(format!(
                "Windows error {code:#x}, it may be open in another app"
            ))
        } else if operation.fAnyOperationsAborted.as_bool() {
            Err("it was cancelled".into())
        } else {
            Ok(())
        }
    })
}

fn pick_folder(start: &Path) -> Result<Option<PathBuf>, String> {
    with_com(|| {
        let start = to_wide_z(start.as_os_str());
        // SAFETY: COM is initialized on this thread and every pointer outlives its call.
        let picked = unsafe {
            (|| {
                let dialog: IFileOpenDialog =
                    CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
                dialog.SetOptions(dialog.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)?;
                dialog.SetTitle(w!("Where should clips be saved?"))?;
                if let Ok(folder) =
                    SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(start.as_ptr()), None)
                {
                    dialog.SetFolder(&folder)?;
                }
                dialog.Show(main_window())?;
                let name = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
                let path = PathBuf::from(String::from_utf16_lossy(name.as_wide()));
                CoTaskMemFree(Some(name.0.cast()));
                windows::core::Result::Ok(path)
            })()
        };
        match picked {
            Ok(path) => Ok(Some(path)),
            Err(e) if e.code() == HRESULT::from_win32(ERROR_CANCELLED.0) => Ok(None),
            Err(e) => Err(format!("Could not open the folder picker: {e}")),
        }
    })
}

fn paste() -> Option<String> {
    // SAFETY: the clipboard stays open while its text is copied out, within the block's size.
    unsafe {
        OpenClipboard(None).ok()?;
        let text = GetClipboardData(CF_UNICODETEXT).ok().and_then(|handle| {
            let block = HGLOBAL(handle.0);
            let data = GlobalLock(block).cast::<u16>();
            if data.is_null() {
                return None;
            }
            let units = std::slice::from_raw_parts(data, GlobalSize(block) / 2);
            let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
            let text = String::from_utf16_lossy(&units[..end]);
            let _ = GlobalUnlock(block);
            Some(text)
        });
        let _ = CloseClipboard();
        text
    }
}

fn play(success: bool) {
    let wav = chime::wav(success);
    // SAFETY: `SND_SYNC` returns only after playback, so `wav` outlives its use.
    unsafe {
        let _ = PlaySoundW(
            PCWSTR(wav.as_ptr().cast()),
            None,
            SND_MEMORY | SND_NODEFAULT | SND_SYNC,
        );
    }
}

/// Puts a file on the clipboard the way Explorer does.
pub fn copy_file(owner: HWND, path: &Path) -> windows::core::Result<()> {
    let mut names = to_wide_z(path.as_os_str());
    names.push(0);
    let header = DROPFILES {
        pFiles: std::mem::size_of::<DROPFILES>() as u32,
        fWide: true.into(),
        ..Default::default()
    };
    let header_len = std::mem::size_of::<DROPFILES>();
    // SAFETY: the block holds the header plus every name; the clipboard owns it on success.
    unsafe {
        let block = GlobalAlloc(GMEM_MOVEABLE, header_len + names.len() * 2)?;
        let data = GlobalLock(block).cast::<u8>();
        if data.is_null() {
            let error = windows::core::Error::from_thread();
            let _ = GlobalFree(Some(block));
            return Err(error);
        }
        std::ptr::copy_nonoverlapping((&raw const header).cast::<u8>(), data, header_len);
        std::ptr::copy_nonoverlapping(
            names.as_ptr().cast::<u8>(),
            data.add(header_len),
            names.len() * 2,
        );
        let _ = GlobalUnlock(block);

        let copied = OpenClipboard(Some(owner)).and_then(|()| {
            let set =
                EmptyClipboard().and_then(|()| SetClipboardData(CF_HDROP, Some(HANDLE(block.0))));
            let _ = CloseClipboard();
            set
        });
        if let Err(e) = copied {
            let _ = GlobalFree(Some(block));
            return Err(e);
        }
    }
    Ok(())
}
