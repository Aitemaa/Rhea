//! Records native crashes, such as access violations inside a GPU driver.

use std::fs::File;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use rhea_core::diag;
use windows::Win32::Foundation::{HANDLE, HMODULE};
use windows::Win32::System::Diagnostics::Debug::{
    EXCEPTION_POINTERS, MINIDUMP_EXCEPTION_INFORMATION, MiniDumpWithThreadInfo, MiniDumpWriteDump,
    SetUnhandledExceptionFilter,
};
use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId,
};
use windows::core::PCWSTR;

const CONTINUE_SEARCH: i32 = 0;

pub fn install() {
    // SAFETY: `on_crash` is a static function with the required signature.
    unsafe { SetUnhandledExceptionFilter(Some(on_crash)) };
}

unsafe extern "system" fn on_crash(info: *const EXCEPTION_POINTERS) -> i32 {
    static HANDLED: AtomicBool = AtomicBool::new(false);
    if info.is_null() || HANDLED.swap(true, Ordering::SeqCst) {
        return CONTINUE_SEARCH;
    }
    // SAFETY: Windows passes a valid exception record for the duration of the filter.
    let record = unsafe { (*info).ExceptionRecord.as_ref() };
    let (code, address) = record.map_or((0, 0), |r| {
        (r.ExceptionCode.0 as u32, r.ExceptionAddress as usize)
    });
    let details = format!(
        "native crash {code:#010x} ({}) in {} at {address:#x}, thread {}",
        describe(code),
        module_at(address),
        // SAFETY: reads the calling thread id.
        unsafe { GetCurrentThreadId() },
    );
    if let Some(base) = diag::record_crash(&details) {
        write_dump(&base.with_extension("dmp"), info);
    }
    CONTINUE_SEARCH
}

fn describe(code: u32) -> &'static str {
    match code {
        0xC000_0005 => "access violation",
        0xC000_001D => "illegal instruction",
        0xC000_0006 => "in-page I/O error",
        0xC000_0094 => "integer divide by zero",
        0xC000_00FD => "stack overflow",
        0xE06D_7363 => "C++ exception",
        _ => "exception",
    }
}

fn module_at(address: usize) -> String {
    let mut module = HMODULE::default();
    let mut path = [0u16; 512];
    // SAFETY: only looks up which loaded module contains `address`; it is never dereferenced.
    let len = unsafe {
        if GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(address as *const u16),
            &mut module,
        )
        .is_err()
        {
            return "unknown module".into();
        }
        GetModuleFileNameW(Some(module), &mut path)
    };
    let full = std::ffi::OsString::from_wide(&path[..len as usize]);
    let name = Path::new(&full)
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    format!("{name}+{:#x}", address - module.0 as usize)
}

fn write_dump(path: &Path, info: *const EXCEPTION_POINTERS) {
    let Ok(file) = File::create(path) else {
        return;
    };
    // SAFETY: `info` comes from the active exception filter and `file` stays open for the call.
    let written = unsafe {
        let exception = MINIDUMP_EXCEPTION_INFORMATION {
            ThreadId: GetCurrentThreadId(),
            ExceptionPointers: info.cast_mut(),
            ClientPointers: false.into(),
        };
        MiniDumpWriteDump(
            GetCurrentProcess(),
            GetCurrentProcessId(),
            HANDLE(file.as_raw_handle()),
            MiniDumpWithThreadInfo,
            Some(&exception),
            None,
            None,
        )
    };
    if written.is_err() {
        drop(file);
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::STATUS_ACCESS_VIOLATION;
    use windows::Win32::System::Diagnostics::Debug::{CONTEXT, EXCEPTION_RECORD};

    #[test]
    fn native_crash_leaves_a_named_record_and_a_dump() {
        let dir = std::env::temp_dir().join(format!("rhea-crash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        diag::init(&dir, false, "test");
        let mut record = EXCEPTION_RECORD {
            ExceptionCode: STATUS_ACCESS_VIOLATION,
            ExceptionAddress: install as *mut _,
            ..Default::default()
        };
        let mut context = CONTEXT::default();
        let info = EXCEPTION_POINTERS {
            ExceptionRecord: &mut record,
            ContextRecord: &mut context,
        };
        // SAFETY: `info` points at live, initialized records.
        assert_eq!(unsafe { on_crash(&info) }, CONTINUE_SEARCH);

        let files: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        let with_ext = |ext: &str| {
            files
                .iter()
                .find(|p| p.extension().is_some_and(|e| e == ext))
        };
        let text = std::fs::read_to_string(with_ext("txt").expect("crash record")).unwrap();
        assert!(text.contains("access violation) in rhea"), "{text}");
        assert!(
            std::fs::metadata(with_ext("dmp").expect("dump"))
                .unwrap()
                .len()
                > 0
        );
    }
}
