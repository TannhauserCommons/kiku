//! Putting text on the clipboard, and lending the clipboard to a paste.

use std::{os::windows::ffi::OsStrExt, path::PathBuf};

use windows::{
    core::{w, Result, PCWSTR},
    Win32::{
        Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND},
        System::{
            DataExchange::{
                CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData, GetOpenClipboardWindow, IsClipboardFormatAvailable,
                OpenClipboard,
                RegisterClipboardFormatW, SetClipboardData,
            },
            Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE},
            Ole::{
                CF_BITMAP, CF_DIB, CF_DIBV5, CF_DSPBITMAP, CF_DSPENHMETAFILE, CF_DSPMETAFILEPICT, CF_ENHMETAFILE, CF_GDIOBJFIRST,
                CF_GDIOBJLAST, CF_HDROP, CF_METAFILEPICT, CF_OEMTEXT, CF_OWNERDISPLAY, CF_PALETTE, CF_PRIVATEFIRST, CF_PRIVATELAST, CF_TEXT,
                CF_UNICODETEXT,
            },
        },
        UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
    },
};

/// Formats whose data is a bitmap or other GDI object rather than memory; Windows remakes the
/// common ones from the formats that are kept.
const NOT_MEMORY: [u16; 8] = [
    CF_BITMAP.0, CF_METAFILEPICT.0, CF_PALETTE.0, CF_ENHMETAFILE.0, CF_OWNERDISPLAY.0, CF_DSPBITMAP.0, CF_DSPMETAFILEPICT.0, CF_DSPENHMETAFILE.0,
];
/// Formats Windows makes from a fuller one whenever that one is on the clipboard, as (fuller, made from
/// it): ANSI and OEM text from Unicode text, a plain bitmap from one with alpha. Only the fuller is
/// kept, so a screenshot isn't copied twice; CF_LOCALE stays, as it says which code page the text used.
const REMADE: [(u16, &[u16]); 2] = [(CF_UNICODETEXT.0, &[CF_TEXT.0, CF_OEMTEXT.0]), (CF_DIBV5.0, &[CF_DIB.0])];
/// Marks that keep clipboard contents out of Windows' clipboard history, the cloud clipboard and clipboard managers.
const PRIVATE_MARKS: [PCWSTR; 3] = [w!("ExcludeClipboardContentFromMonitorProcessing"), w!("CanIncludeInClipboardHistory"), w!("CanUploadToCloudClipboard")];

/// What was on the clipboard: each format and its bytes.
pub struct Contents(Vec<(u32, Vec<u8>)>);

/// Replaces the clipboard's contents with `text`.
pub fn copy(owner: HWND, text: &str) -> Result<()> {
    replace(owner, &[text_format(text)])
}

/// Replaces the clipboard's contents with `text`, kept out of clipboard history.
pub fn copy_private(owner: HWND, text: &str) -> Result<()> {
    lend(owner, text)
}

/// Puts `text` on the clipboard for a paste, kept out of clipboard history.
pub fn lend(owner: HWND, text: &str) -> Result<()> {
    replace(owner, &[vec![text_format(text)], private_marks()].concat())
}

/// Puts a placeholder for the text of a paste on the clipboard, kept out of clipboard history. The text is
/// handed over by [`render`] when a program reads it, which is how the paste is seen to be read.
pub fn lend_delayed(owner: HWND) -> Result<()> {
    unsafe {
        OpenClipboard(Some(owner))?;
        let placed = EmptyClipboard().and_then(|()| {
            // A delayed format's success is a null handle, which the bindings report as an error with no code.
            SetClipboardData(CF_UNICODETEXT.0 as u32, None).map(|_| ()).or_else(|error| if error.code().is_ok() { Ok(()) } else { Err(error) })?;
            private_marks().iter().try_for_each(|(format, bytes)| place(*format, bytes))
        });
        let _ = CloseClipboard();
        placed
    }
}

/// Hands `text` to the program reading the placeholder from [`lend_delayed`]; called while that read waits on
/// the owner's WM_RENDERFORMAT, with the clipboard already open. True when the reader owns the window in front.
pub fn render(text: &str) -> bool {
    let (format, bytes) = text_format(text);
    let _ = unsafe { place(format, &bytes) };
    reader_in_front()
}

/// Whether the program reading the open clipboard owns the window in front.
fn reader_in_front() -> bool {
    let process = |window: HWND| {
        let mut id = 0;
        unsafe { GetWindowThreadProcessId(window, Some(&mut id)) };
        id
    };
    let (Ok(reader), front) = (unsafe { GetOpenClipboardWindow() }, unsafe { GetForegroundWindow() }) else { return false };
    !front.is_invalid() && process(reader) == process(front)
}

/// Puts `files` on the clipboard as files for a paste, kept out of clipboard history.
pub fn lend_files(owner: HWND, paths: &[PathBuf]) -> Result<()> {
    replace(owner, &[vec![(CF_HDROP.0 as u32, files(paths))], private_marks()].concat())
}

/// Puts back what [`contents`] read, kept out of clipboard history since it is already there.
pub fn restore(owner: HWND, contents: &Contents) -> Result<()> {
    if contents.0.is_empty() {
        return replace(owner, &[]);
    }
    replace(owner, &[contents.0.clone(), private_marks()].concat())
}

/// The text on the clipboard, if any.
pub fn text(owner: HWND) -> Option<String> {
    unsafe { OpenClipboard(Some(owner)).ok()? };
    let bytes = read(CF_UNICODETEXT.0 as u32);
    let _ = unsafe { CloseClipboard() };
    let units: Vec<u16> = bytes?.as_chunks::<2>().0.iter().map(|&pair| u16::from_le_bytes(pair)).take_while(|&unit| unit != 0).collect();
    Some(String::from_utf16_lossy(&units))
}

/// Everything on the clipboard now that is held as memory, less what Windows remakes from the rest.
pub fn contents(owner: HWND) -> Contents {
    let mut formats = Vec::new();
    if unsafe { OpenClipboard(Some(owner)) }.is_ok() {
        let mut format = 0;
        loop {
            format = unsafe { EnumClipboardFormats(format) };
            if format == 0 {
                break;
            }
            if remade(format) {
                continue;
            }
            if let Some(bytes) = read(format) {
                formats.push((format, bytes));
            }
        }
        let _ = unsafe { CloseClipboard() };
    }
    Contents(formats)
}

/// Whether Windows makes `format` from a fuller format that is on the open clipboard.
fn remade(format: u32) -> bool {
    let available = |fuller: u16| unsafe { IsClipboardFormatAvailable(fuller as u32) }.is_ok();
    REMADE.iter().any(|&(fuller, made)| made.iter().any(|&m| m as u32 == format) && available(fuller))
}

/// A format's bytes, unless its data is a GDI object or a handle only its owner understands.
fn read(format: u32) -> Option<Vec<u8>> {
    let kind = u16::try_from(format).unwrap_or(u16::MAX);
    let special = (CF_PRIVATEFIRST.0..=CF_PRIVATELAST.0).contains(&kind) || (CF_GDIOBJFIRST.0..=CF_GDIOBJLAST.0).contains(&kind);
    if special || NOT_MEMORY.contains(&kind) {
        return None;
    }
    let memory = HGLOBAL(unsafe { GetClipboardData(format) }.ok()?.0);
    let size = unsafe { GlobalSize(memory) };
    let data = unsafe { GlobalLock(memory) };
    if size == 0 || data.is_null() {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), size) }.to_vec();
    let _ = unsafe { GlobalUnlock(memory) };
    Some(bytes)
}

/// Empties the clipboard and puts `formats` on it.
fn replace(owner: HWND, formats: &[(u32, Vec<u8>)]) -> Result<()> {
    unsafe {
        OpenClipboard(Some(owner))?;
        let placed = EmptyClipboard().and_then(|()| formats.iter().try_for_each(|(format, bytes)| place(*format, bytes)));
        let _ = CloseClipboard();
        placed
    }
}

/// Puts one format on the open clipboard, which then owns the memory.
unsafe fn place(format: u32, bytes: &[u8]) -> Result<()> {
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1))?;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), GlobalLock(memory).cast::<u8>(), bytes.len());
        let _ = GlobalUnlock(memory);
        SetClipboardData(format, Some(HANDLE(memory.0))).map(|_| ()).inspect_err(|_| {
            let _ = GlobalFree(Some(memory));
        })
    }
}

fn text_format(text: &str) -> (u32, Vec<u8>) {
    (CF_UNICODETEXT.0 as u32, text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect())
}

fn private_marks() -> Vec<(u32, Vec<u8>)> {
    PRIVATE_MARKS.iter().map(|&name| (unsafe { RegisterClipboardFormatW(name) }, 0u32.to_le_bytes().to_vec())).collect()
}

/// The `CF_HDROP` block for `files`: a `DROPFILES` header, then each path in UTF-16 ending in a NUL, then a NUL.
/// Slashes become backslashes, which Explorer-style paste targets need.
pub fn files(files: &[PathBuf]) -> Vec<u8> {
    let header = [20u32, 0, 0, 0, 1].into_iter().flat_map(u32::to_le_bytes);
    let backslash = |unit: u16| if unit == u16::from(b'/') { u16::from(b'\\') } else { unit };
    let paths = files.iter().flat_map(|file| file.as_os_str().encode_wide().map(backslash).chain([0])).chain([0]);
    header.chain(paths.flat_map(u16::to_le_bytes)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::{
        System::DataExchange::GetClipboardSequenceNumber,
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, PeekMessageW, RegisterClassW, HWND_MESSAGE, MSG, PM_REMOVE,
            WINDOW_EX_STYLE, WINDOW_STYLE, WM_RENDERFORMAT, WNDCLASSW,
        },
    };
    use std::{cell::Cell, sync::mpsc, time::Duration};

    thread_local!(static RENDERED: Cell<u32> = const { Cell::new(0) });

    unsafe extern "system" fn proc(window: HWND, message: u32, wparam: windows::Win32::Foundation::WPARAM, lparam: windows::Win32::Foundation::LPARAM) -> windows::Win32::Foundation::LRESULT {
        if message == WM_RENDERFORMAT {
            RENDERED.set(RENDERED.get() + 1);
            assert!(!render("dictated line"), "the reader is this test, not the window in front");
            return windows::Win32::Foundation::LRESULT(0);
        }
        unsafe { DefWindowProcW(window, message, wparam, lparam) }
    }

    /// Lending leaves the text unrendered until a program reads it, and rendering it does not change the
    /// clipboard's sequence number, which the give-back checks to tell that something was copied since.
    #[test]
    fn lent_text_is_rendered_on_read_without_a_new_sequence() {
        let class = w!("kiku-clipboard-test");
        let window = unsafe {
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: class, ..Default::default() });
            CreateWindowExW(WINDOW_EX_STYLE(0), class, class, WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None).unwrap()
        };
        let before = contents(window);
        lend_delayed(window).unwrap();
        let sequence = unsafe { GetClipboardSequenceNumber() };

        let (done, heard) = mpsc::channel();
        let reader = std::thread::spawn(move || {
            // The clipboard owner's thread must pump messages, so another thread reads, as another process would.
            let mut text = None;
            for _ in 0..50 {
                if unsafe { OpenClipboard(None) }.is_ok() {
                    text = read(CF_UNICODETEXT.0 as u32);
                    let _ = unsafe { CloseClipboard() };
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            done.send(text).unwrap();
        });
        let text = loop {
            let mut message = MSG::default();
            while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
                unsafe { DispatchMessageW(&message) };
            }
            if let Ok(text) = heard.recv_timeout(Duration::from_millis(5)) {
                break text;
            }
        };
        reader.join().unwrap();

        let units: Vec<u16> = text.unwrap().as_chunks::<2>().0.iter().map(|&pair| u16::from_le_bytes(pair)).take_while(|&unit| unit != 0).collect();
        assert_eq!(String::from_utf16_lossy(&units), "dictated line");
        assert_eq!(RENDERED.get(), 1);
        assert_eq!(unsafe { GetClipboardSequenceNumber() }, sequence);

        restore(window, &before).unwrap();
        unsafe { DestroyWindow(window).unwrap() };
    }
}
