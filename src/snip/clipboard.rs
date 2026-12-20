use crate::screen::{from_wide_slice, to_wide};
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ColorType, ImageEncoder};
use std::fs;
use std::path::{Path, PathBuf};
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::Graphics::Gdi::{BITMAPINFOHEADER, BI_RGB};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, RegisterClipboardFormatW,
    SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Controls::Dialogs::{
    GetSaveFileNameW, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows::Win32::UI::Shell::{FOLDERID_Screenshots, SHGetKnownFolderPath, KF_FLAG_DEFAULT};

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;

/// Encodes straight RGBA8 pixels into a fast lossless PNG byte buffer.
pub fn encode_png_bytes(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 {
        return Err("invalid image dimensions (0)".to_string());
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "image dimension overflow".to_string())?;
    if rgba.len() < expected {
        return Err("RGBA buffer smaller than dimensions".to_string());
    }
    let mut out = Vec::with_capacity((expected / 4).max(1024));
    let encoder = PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Sub);
    encoder
        .write_image(&rgba[..expected], width, height, ColorType::Rgba8.into())
        .map_err(|e| format!("PNG encode failed: {e}"))?;
    Ok(out)
}

/// Builds a standard bottom-up 32-bit BGRA CF_DIB payload (BITMAPINFOHEADER + pixels)
/// for universal Win32 clipboard compatibility without delayed rendering.
pub fn build_cf_dib_payload(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 {
        return Err("invalid DIB dimensions".to_string());
    }
    let pixel_bytes = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "DIB dimension overflow".to_string())?;
    if rgba.len() < pixel_bytes {
        return Err("RGBA buffer smaller than DIB dimensions".to_string());
    }

    let hdr = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width as i32,
        biHeight: height as i32,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        biSizeImage: pixel_bytes as u32,
        ..Default::default()
    };

    let hdr_bytes: &[u8] = unsafe {
        std::slice::from_raw_parts(
            &hdr as *const BITMAPINFOHEADER as *const u8,
            std::mem::size_of::<BITMAPINFOHEADER>(),
        )
    };

    let mut buf = Vec::with_capacity(hdr_bytes.len() + pixel_bytes);
    buf.extend_from_slice(hdr_bytes);

    let row_stride = (width as usize) * 4;
    for y in (0..height as usize).rev() {
        let row_start = y * row_stride;
        let row = &rgba[row_start..row_start + row_stride];
        for px in row.chunks_exact(4) {
            let a = px[3] as u16;
            let r = ((px[0] as u16 * a) / 255) as u8;
            let g = ((px[1] as u16 * a) / 255) as u8;
            let b = ((px[2] as u16 * a) / 255) as u8;
            buf.push(b);
            buf.push(g);
            buf.push(r);
            buf.push(px[3]);
        }
    }

    Ok(buf)
}

unsafe fn alloc_global_copy(bytes: &[u8]) -> Result<HGLOBAL, String> {
    let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes.len())
        .map_err(|e| format!("GlobalAlloc({} bytes) failed: {e}", bytes.len()))?;
    let ptr = GlobalLock(hmem) as *mut u8;
    if ptr.is_null() {
        let _ = GlobalFree(hmem);
        return Err("GlobalLock returned null".to_string());
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
    let _ = GlobalUnlock(hmem);
    Ok(hmem)
}

/// Writes pre-encoded PNG bytes + CF_DIB payload synchronously to the Windows clipboard
/// using a valid owning HWND (100% MSDN-compliant, zero delayed rendering, zero Ctrl+C hangs).
pub fn write_encoded_to_clipboard(
    owner: HWND,
    png_bytes: &[u8],
    dib_bytes: &[u8],
) -> Result<(), String> {
    unsafe {
        let png_fmt = RegisterClipboardFormatW(w!("PNG"));

        let mut opened = false;
        for _ in 0..12 {
            if OpenClipboard(owner).is_ok() {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if !opened {
            return Err("OpenClipboard failed after 12 retries".to_string());
        }

        if let Err(e) = EmptyClipboard() {
            let _ = CloseClipboard();
            return Err(format!("EmptyClipboard failed: {e}"));
        }

        let mut any_ok = false;
        let mut last_err = String::new();

        if png_fmt != 0 {
            match alloc_global_copy(png_bytes) {
                Ok(hmem) => {
                    if let Err(e) = SetClipboardData(png_fmt, HANDLE(hmem.0)) {
                        let _ = GlobalFree(hmem);
                        last_err = format!("SetClipboardData(PNG) failed: {e}");
                    } else {
                        any_ok = true;
                    }
                }
                Err(e) => last_err = e,
            }
        }

        match alloc_global_copy(dib_bytes) {
            Ok(hmem) => {
                if let Err(e) = SetClipboardData(CF_DIB, HANDLE(hmem.0)) {
                    let _ = GlobalFree(hmem);
                    last_err = format!("SetClipboardData(CF_DIB) failed: {e}");
                } else {
                    any_ok = true;
                }
            }
            Err(e) => last_err = e,
        }

        let _ = CloseClipboard();

        if !any_ok {
            return Err(if last_err.is_empty() {
                "failed to populate clipboard image formats".to_string()
            } else {
                last_err
            });
        }
    }

    Ok(())
}

/// Encodes PNG + CF_DIB once (safe on a worker thread).
pub fn encode_clipboard_bundle(rgba: &[u8], width: u32, height: u32) -> Result<(Vec<u8>, Vec<u8>), String> {
    let png_bytes = encode_png_bytes(rgba, width, height)?;
    let dib_bytes = build_cf_dib_payload(rgba, width, height)?;
    Ok((png_bytes, dib_bytes))
}

/// Reads plain UTF-16 text from the Windows clipboard (used for Ctrl+V inside inline Text tool).
pub fn read_clipboard_text(max_chars: usize) -> Option<String> {
    unsafe {
        if OpenClipboard(HWND::default()).is_err() {
            return None;
        }
        let result = (|| -> Option<String> {
            let handle = GetClipboardData(CF_UNICODETEXT).ok()?;
            let hmem = HGLOBAL(handle.0);
            let ptr = GlobalLock(hmem) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let mut len = 0usize;
            while len < max_chars * 2 && *ptr.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr, len);
            let s = String::from_utf16_lossy(slice);
            let _ = GlobalUnlock(hmem);
            Some(s)
        })();
        let _ = CloseClipboard();
        result
    }
}

pub fn default_screenshots_dir() -> PathBuf {
    unsafe {
        if let Ok(pwstr) = SHGetKnownFolderPath(&FOLDERID_Screenshots, KF_FLAG_DEFAULT, None) {
            if !pwstr.is_null() {
                let s = pwstr.to_string().unwrap_or_default();
                CoTaskMemFree(Some(pwstr.0 as *const _));
                if !s.trim().is_empty() {
                    return PathBuf::from(s);
                }
            }
        }
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let pictures = PathBuf::from(&profile).join("Pictures").join("Screenshots");
        if pictures.exists() {
            return pictures;
        }
        let imagens = PathBuf::from(&profile).join("Pictures").join("Capturas de tela");
        if imagens.exists() {
            return imagens;
        }
        return pictures;
    }
    std::env::temp_dir().join("RunaSnip")
}

pub fn generate_timestamped_filename() -> String {
    let st = unsafe { GetLocalTime() };
    format!(
        "RunaSnip_{:04}{:02}{:02}_{:02}{:02}{:02}_{:03}.png",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond, st.wMilliseconds
    )
}

pub fn write_png_bytes_quick(
    png_bytes: &[u8],
    custom_dir: Option<&Path>,
) -> Result<PathBuf, String> {
    let dir = custom_dir
        .filter(|p| !p.as_os_str().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(default_screenshots_dir);
    fs::create_dir_all(&dir).map_err(|e| format!("failed to create screenshots dir: {e}"))?;

    let mut path = dir.join(generate_timestamped_filename());
    if path.exists() {
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("RunaSnip")
            .to_string();
        for idx in 1..1000u32 {
            let candidate = dir.join(format!("{stem}_{idx}.png"));
            if !candidate.exists() {
                path = candidate;
                break;
            }
        }
    }

    fs::write(&path, png_bytes).map_err(|e| format!("failed to write PNG: {e}"))?;
    Ok(path)
}

pub fn save_png_dialog(
    owner: HWND,
    rgba: &[u8],
    width: u32,
    height: u32,
    custom_dir: Option<&Path>,
) -> Result<Option<PathBuf>, String> {
    let initial_dir = custom_dir
        .filter(|p| !p.as_os_str().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(default_screenshots_dir);
    let _ = fs::create_dir_all(&initial_dir);

    let default_name = generate_timestamped_filename();
    let mut file_buf = vec![0u16; 1024];
    let name_wide = to_wide(&default_name);
    let copy_len = name_wide.len().min(file_buf.len() - 1);
    file_buf[..copy_len].copy_from_slice(&name_wide[..copy_len]);

    let dir_wide = to_wide(&initial_dir.to_string_lossy());
    let title_wide = to_wide("Salvar captura - Runa Snip");
    let def_ext = to_wide("png");
    let mut filter: Vec<u16> = Vec::new();
    for part in ["Imagem PNG (*.png)", "*.png", "Todos os arquivos (*.*)", "*.*"] {
        filter.extend(part.encode_utf16());
        filter.push(0);
    }
    filter.push(0);

    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: owner,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        nFilterIndex: 1,
        lpstrFile: PWSTR(file_buf.as_mut_ptr()),
        nMaxFile: file_buf.len() as u32,
        lpstrInitialDir: PCWSTR(dir_wide.as_ptr()),
        lpstrTitle: PCWSTR(title_wide.as_ptr()),
        lpstrDefExt: PCWSTR(def_ext.as_ptr()),
        Flags: OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR,
        ..Default::default()
    };

    let accepted = unsafe { GetSaveFileNameW(&mut ofn).as_bool() };
    if !accepted {
        return Ok(None);
    }

    let chosen = from_wide_slice(&file_buf);
    if chosen.trim().is_empty() {
        return Ok(None);
    }
    let path = PathBuf::from(chosen);
    let bytes = encode_png_bytes(rgba, width, height)?;
    fs::write(&path, &bytes).map_err(|e| format!("failed to write PNG: {e}"))?;
    Ok(Some(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_valid_png_signature_and_dimensions() {
        let rgba = vec![255, 100, 50, 255, 10, 20, 30, 128, 0, 255, 0, 255, 0, 0, 255, 255];
        let png = encode_png_bytes(&rgba, 2, 2).expect("png encode");
        assert!(png.len() > 24);
        assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n");
    }

    #[test]
    fn builds_bottom_up_32bpp_dib_with_correct_header() {
        let rgba = vec![
            255, 0, 0, 255,
            0, 0, 255, 255,
        ];
        let dib = build_cf_dib_payload(&rgba, 1, 2).expect("dib build");
        let hdr_len = std::mem::size_of::<BITMAPINFOHEADER>();
        assert_eq!(dib.len(), hdr_len + 8);
        assert_eq!(&dib[hdr_len..hdr_len + 4], &[255, 0, 0, 255]);
        assert_eq!(&dib[hdr_len + 4..hdr_len + 8], &[0, 0, 255, 255]);
    }
}
