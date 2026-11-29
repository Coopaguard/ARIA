//! The screen, for `aria_core::screen`: GDI, on the monitor under the mouse.
//!
//! ARIA's windows are hidden for the length of the shot, then shown again:
//! the user clicked « Autoriser » in one of them, and what they want seen is
//! what lies behind it.
//!
//! The image is reduced to 1568 px on its long side, the largest a model
//! takes without shrinking it itself: bigger costs bytes and buys nothing.

use std::time::Duration;

use tauri::{AppHandle, Manager};

/// Longest side of the image handed to the model.
const LONG_SIDE: u32 = 1568;
/// Long enough for a hidden window to leave the screen.
const HIDDEN_FOR: Duration = Duration::from_millis(250);

pub struct Gdi {
    app: AppHandle,
}

impl Gdi {
    pub fn new(app: AppHandle) -> Self {
        Self { app }
    }
}

impl aria_core::screen::Screen for Gdi {
    fn capture(&self) -> Result<Vec<u8>, String> {
        let shown: Vec<_> = self
            .app
            .webview_windows()
            .into_values()
            .filter(|w| w.is_visible().unwrap_or(false))
            .collect();
        for window in &shown {
            let _ = window.hide();
        }
        if !shown.is_empty() {
            std::thread::sleep(HIDDEN_FOR);
        }
        let shot = grab();
        for window in &shown {
            let _ = window.show();
        }
        let (width, height, rgba) = shot?;
        png(width, height, rgba)
    }
}

/// Reduce and encode.
fn png(width: u32, height: u32, rgba: Vec<u8>) -> Result<Vec<u8>, String> {
    use image::ImageEncoder as _;
    let mut image = image::RgbaImage::from_raw(width, height, rgba)
        .ok_or_else(|| "image incomplète".to_string())?;
    let long = width.max(height);
    if long > LONG_SIDE {
        let scale = LONG_SIDE as f64 / long as f64;
        let w = ((width as f64 * scale).round() as u32).max(1);
        let h = ((height as f64 * scale).round() as u32).max(1);
        image = image::imageops::resize(&image, w, h, image::imageops::FilterType::Triangle);
    }
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(
            image.as_raw(),
            image.width(),
            image.height(),
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|e| format!("encodage PNG : {e}"))?;
    Ok(out)
}

/// The monitor under the mouse, as RGBA.
#[cfg(windows)]
fn grab() -> Result<(u32, u32, Vec<u8>), String> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap,
        CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits,
        GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint, ReleaseDC,
        SRCCOPY, SelectObject,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

    // SAFETY: plain GDI calls on handles created and released here, in
    // order; the buffer is sized from the same width and height.
    unsafe {
        let mut cursor = POINT::default();
        let _ = GetCursorPos(&mut cursor);
        let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(monitor, &mut info).as_bool() {
            return Err("écran introuvable".into());
        }
        let r = info.rcMonitor;
        let (width, height) = (r.right - r.left, r.bottom - r.top);
        if width <= 0 || height <= 0 {
            return Err("écran vide".into());
        }

        let screen = GetDC(None);
        let memory = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        let previous = SelectObject(memory, bitmap.into());
        let copied = BitBlt(
            memory,
            0,
            0,
            width,
            height,
            Some(screen),
            r.left,
            r.top,
            SRCCOPY | CAPTUREBLT,
        );

        let mut header = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // Negative: top row first.
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = vec![0u8; width as usize * height as usize * 4];
        let lines = GetDIBits(
            memory,
            bitmap,
            0,
            height as u32,
            Some(pixels.as_mut_ptr().cast()),
            &mut header,
            DIB_RGB_COLORS,
        );

        SelectObject(memory, previous);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);

        copied.map_err(|e| format!("copie de l'écran : {e}"))?;
        if lines != height {
            return Err("lecture de l'écran incomplète".into());
        }
        // BGRA to RGBA, opaque.
        for pixel in pixels.chunks_exact_mut(4) {
            pixel.swap(0, 2);
            pixel[3] = 255;
        }
        Ok((width as u32, height as u32, pixels))
    }
}

#[cfg(not(windows))]
fn grab() -> Result<(u32, u32, Vec<u8>), String> {
    Err("la capture d'écran n'existe que sous Windows pour l'instant".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads the real screen, keeps nothing. Ignored: it needs a desktop.
    #[test]
    #[ignore]
    #[cfg(windows)]
    fn the_screen_under_the_mouse_is_read() {
        let (width, height, rgba) = grab().unwrap();
        assert!(width > 0 && height > 0);
        assert!(rgba.chunks_exact(4).any(|p| p[..3] != [0, 0, 0]), "a black screen is a failed copy");
        let png = png(width, height, rgba).unwrap();
        println!("{width}×{height}, {} octets en PNG", png.len());
        assert!((png.len() as u64) < aria_core::attachments::IMAGE_MAX);
    }

    #[test]
    fn a_wide_screen_is_reduced_to_the_long_side() {
        let png = png(3840, 2160, vec![128; 3840 * 2160 * 4]).unwrap();
        let decoded = image::load_from_memory(&png).unwrap();
        assert_eq!(decoded.width(), LONG_SIDE);
        assert_eq!(decoded.height(), 882);
    }
}
