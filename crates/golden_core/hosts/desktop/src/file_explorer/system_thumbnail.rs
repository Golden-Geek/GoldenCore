use image::DynamicImage;
use std::path::Path;

#[cfg(windows)]
pub(super) fn read(path: &Path) -> Option<DynamicImage> {
    use std::{os::windows::ffi::OsStrExt, ptr};
    use windows::{
        Win32::{
            Foundation::SIZE,
            Graphics::Gdi::{
                BI_RGB, BITMAP, BITMAPINFO, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDIBits,
                GetObjectW, HBITMAP,
            },
            System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize, IBindCtx},
            UI::Shell::{IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_THUMBNAILONLY},
        },
        core::PCWSTR,
    };

    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: balances the successful call to CoInitializeEx on this thread.
            unsafe { CoUninitialize() };
        }
    }
    struct Bitmap(HBITMAP);
    impl Drop for Bitmap {
        fn drop(&mut self) {
            // SAFETY: GetImage transferred ownership, and the bitmap was never selected into a DC.
            let _ = unsafe { DeleteObject(self.0.into()) };
        }
    }

    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: the work runs on a blocking thread, the path is terminated, and the COM objects
    // and bitmap are dropped before the apartment is uninitialized.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().ok()?;
        let _apartment = Apartment;
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None::<&IBindCtx>).ok()?;
        let bitmap = Bitmap(factory.GetImage(SIZE { cx: 320, cy: 320 }, SIIGBF_THUMBNAILONLY).ok()?);
        let mut description = BITMAP::default();
        if GetObjectW(
            bitmap.0.into(),
            size_of::<BITMAP>() as i32,
            Some(ptr::from_mut(&mut description).cast()),
        ) == 0
        {
            return None;
        }
        let (width, height) = (description.bmWidth, description.bmHeight);
        if !(1..=512).contains(&width) || !(1..=512).contains(&height) {
            return None;
        }
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = size_of_val(&info.bmiHeader) as u32;
        info.bmiHeader.biWidth = width;
        info.bmiHeader.biHeight = -height;
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB.0;
        let mut pixels = vec![0_u8; width as usize * height as usize * 4];
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return None;
        }
        let lines = GetDIBits(
            dc,
            bitmap.0,
            0,
            height as u32,
            Some(pixels.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        let _ = DeleteDC(dc);
        if lines != height {
            return None;
        }
        // BI_RGB exposes BGRX. GDI does not guarantee a meaningful alpha byte.
        let rgb = pixels
            .chunks_exact(4)
            .flat_map(|pixel| [pixel[2], pixel[1], pixel[0]])
            .collect();
        image::RgbImage::from_raw(width as u32, height as u32, rgb).map(DynamicImage::ImageRgb8)
    }
}

#[cfg(target_os = "macos")]
pub(super) fn read(path: &Path) -> Option<DynamicImage> {
    use std::{
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    let directory = tempfile::tempdir().ok()?;
    let mut quick_look = Command::new("/usr/bin/qlmanage")
        .args(["-t", "-s", "320", "-o"])
        .arg(directory.path())
        .arg(path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        match quick_look.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let preview = std::fs::read_dir(directory.path()).ok()?.next()?.ok()?.path();
                return super::decode_thumbnail(&preview).ok();
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(_) => break,
        }
    }
    let _ = quick_look.kill();
    let _ = quick_look.wait();
    None
}

#[cfg(target_os = "linux")]
pub(super) fn read(path: &Path) -> Option<DynamicImage> {
    use gtk::gio::{self, prelude::*};
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    let attributes = gio::File::for_path(path)
        .query_info(
            "thumbnail::path,thumbnail::is-valid",
            gio::FileQueryInfoFlags::NONE,
            gio::Cancellable::NONE,
        )
        .ok()?;
    if !attributes.boolean("thumbnail::is-valid") {
        return None;
    }
    let preview = attributes.attribute_byte_string("thumbnail::path")?;
    super::decode_thumbnail(Path::new(OsStr::from_bytes(preview.as_bytes()))).ok()
}
