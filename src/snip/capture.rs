use crate::log;
use crate::screen::{capture_rect, from_wide_slice, get_virtual_screen_rect, ScreenCapture, VirtualRect};
use std::panic::{catch_unwind, AssertUnwindSafe};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetLayeredWindowAttributes, GetWindowLongW, GetWindowRect,
    GetWindowTextW, IsIconic, IsWindowVisible, GWL_EXSTYLE, LWA_ALPHA, WS_EX_LAYERED,
    WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};

#[derive(Debug, Clone)]
pub struct WindowSnapRect {
    pub rect: VirtualRect,
    pub title: String,
}

/// Captures the entire virtual screen (including negative secondary monitor coordinates)
/// directly from DWM's composited desktop surface via BitBlt.
/// Fast (~8-12 ms), zero GPU device init overhead, and immune to DXGI Desktop Duplication's
/// all-black initial frame on static HDR desktops.
pub fn capture_virtual_screen() -> Result<ScreenCapture, String> {
    let vscreen = get_virtual_screen_rect();
    if vscreen.is_empty() {
        return Err("empty virtual screen bounds".to_string());
    }
    capture_rect(vscreen)
}

/// Counts non-black pixels (any RGB channel > 0) in a sampled grid of a BGRA capture.
/// Used by self-tests to verify the frozen frame is never blank/all-zero.
pub fn sample_non_black_pixels(cap: &ScreenCapture) -> usize {
    if cap.rect.is_empty() || cap.bgra.len() < 4 {
        return 0;
    }
    let w = cap.rect.width as usize;
    let h = cap.rect.height as usize;
    let step_x = (w / 64).max(1);
    let step_y = (h / 36).max(1);
    let mut non_black = 0usize;
    let mut y = 0usize;
    while y < h {
        let mut x = 0usize;
        while x < w {
            let idx = (y * w + x) * 4;
            if idx + 2 < cap.bgra.len()
                && (cap.bgra[idx] > 0 || cap.bgra[idx + 1] > 0 || cap.bgra[idx + 2] > 0)
            {
                non_black += 1;
            }
            x += step_x;
        }
        y += step_y;
    }
    non_black
}

/// Enumerates visible, non-cloaked top-level application windows in front-to-back Z-order,
/// returning their exact DWM extended frame bounds for Window Snip hover detection.
pub fn enumerate_snap_windows(vscreen: VirtualRect) -> Vec<WindowSnapRect> {
    struct Ctx {
        vscreen: VirtualRect,
        out: Vec<WindowSnapRect>,
    }
    let mut ctx = Ctx {
        vscreen,
        out: Vec::with_capacity(32),
    };

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        match catch_unwind(AssertUnwindSafe(|| {
            if lparam.0 == 0 || !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
                return BOOL(1);
            }
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            if (ex & WS_EX_TOOLWINDOW.0) != 0 {
                return BOOL(1);
            }
            if (ex & WS_EX_LAYERED.0) != 0 {
                if (ex & WS_EX_TRANSPARENT.0) != 0 {
                    return BOOL(1);
                }
                let mut alpha = 255u8;
                let mut flags = windows::Win32::UI::WindowsAndMessaging::LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
                if GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), Some(&mut flags)).is_ok()
                    && (flags.0 & LWA_ALPHA.0) != 0
                    && alpha == 0
                {
                    return BOOL(1);
                }
            }

            let mut cloaked: u32 = 0;
            let _ = DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                &mut cloaked as *mut u32 as *mut _,
                std::mem::size_of::<u32>() as u32,
            );
            if cloaked != 0 {
                return BOOL(1);
            }

            let mut cls_buf = [0u16; 96];
            let cls_len = GetClassNameW(hwnd, &mut cls_buf);
            let cls = if cls_len > 0 {
                from_wide_slice(&cls_buf[..cls_len as usize])
            } else {
                String::new()
            };
            if matches!(
                cls.as_str(),
                "Progman"
                    | "WorkerW"
                    | "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "RunaToysSnipOverlay"
                    | "RunaToysOsdToast"
                    | "Windows.UI.Core.CoreWindow"
            ) {
                return BOOL(1);
            }

            let mut r = RECT::default();
            let got_dwm = DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                &mut r as *mut RECT as *mut _,
                std::mem::size_of::<RECT>() as u32,
            )
            .is_ok();
            if !got_dwm && GetWindowRect(hwnd, &mut r).is_err() {
                return BOOL(1);
            }

            let ctx = &mut *(lparam.0 as *mut Ctx);
            let left = r.left.clamp(ctx.vscreen.x, ctx.vscreen.right());
            let right = r.right.clamp(ctx.vscreen.x, ctx.vscreen.right());
            let top = r.top.clamp(ctx.vscreen.y, ctx.vscreen.bottom());
            let bottom = r.bottom.clamp(ctx.vscreen.y, ctx.vscreen.bottom());
            let rect = VirtualRect::new(left, top, right - left, bottom - top);
            if rect.width < 24 || rect.height < 24 {
                return BOOL(1);
            }

            let mut title_buf = [0u16; 128];
            let tlen = GetWindowTextW(hwnd, &mut title_buf);
            let title = if tlen > 0 {
                from_wide_slice(&title_buf[..tlen as usize])
            } else {
                cls
            };

            ctx.out.push(WindowSnapRect { rect, title });
            BOOL(1)
        })) {
            Ok(b) => b,
            Err(p) => {
                log::log_caught_panic("snip::capture::enum_proc", p.as_ref());
                BOOL(1)
            }
        }
    }

    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    ctx.out
}

/// Finds the topmost window rect containing the given virtual-screen point.
pub fn hit_test_window(windows: &[WindowSnapRect], vx: i32, vy: i32) -> Option<&WindowSnapRect> {
    windows
        .iter()
        .find(|w| vx >= w.rect.x && vx < w.rect.right() && vy >= w.rect.y && vy < w.rect.bottom())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_non_black_pixels_detects_blank_vs_lit_buffers() {
        let blank = ScreenCapture {
            rect: VirtualRect::new(0, 0, 64, 36),
            bgra: vec![0u8; 64 * 36 * 4],
        };
        assert_eq!(sample_non_black_pixels(&blank), 0);

        let mut lit = blank;
        lit.bgra[0] = 42;
        assert!(sample_non_black_pixels(&lit) >= 1);
    }

    #[test]
    fn hit_test_window_respects_z_order_and_negative_coords() {
        let list = vec![
            WindowSnapRect {
                rect: VirtualRect::new(-1000, 100, 400, 300),
                title: "Front".to_string(),
            },
            WindowSnapRect {
                rect: VirtualRect::new(-1200, 50, 800, 600),
                title: "Back".to_string(),
            },
        ];
        assert_eq!(hit_test_window(&list, -800, 200).unwrap().title, "Front");
        assert_eq!(hit_test_window(&list, -1100, 200).unwrap().title, "Back");
        assert!(hit_test_window(&list, 500, 500).is_none());
    }
}
