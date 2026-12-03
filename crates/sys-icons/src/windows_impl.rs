//! Windows Shell native icon extraction (`SHGetFileInfoW` + `SHGetImageList` + `GetDIBits`).
//!
//! Uses `SHGFI_USEFILEATTRIBUTES` so icons are resolved purely from extension / directory
//! attributes without touching the filesystem (ideal for virtual archive entries).

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{HWND, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits, GetObjectW, HDC, HGDIOBJ, ReleaseDC,
};
use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows_sys::Win32::UI::Controls::{HIMAGELIST, ILD_TRANSPARENT, ImageList_GetIcon};
use windows_sys::Win32::UI::Shell::{
    SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_OPENICON, SHGFI_SMALLICON, SHGFI_SYSICONINDEX, SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW,
    SHGetImageList, SHIL_EXTRALARGE, SHIL_LARGE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, HICON, ICONINFO};
use windows_sys::core::GUID;

use crate::{NativeIconRgba, NativeIconSize};

/// Official Win32 `IID_IImageList` (`{46EB5926-582E-4017-9FDF-E8998DAA0950}`).
const IID_IIMAGE_LIST: GUID = GUID::from_u128(0x46eb_5926_582e_4017_9fdf_e899_8daa_0950);

struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn enter() -> Self {
        // SAFETY: Standard per-thread COM initialization; we only uninitialize on S_OK / S_FALSE.
        let hr = unsafe { CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED as u32) };
        let should_uninit = hr == S_OK || hr == S_FALSE;
        let _ = hr == RPC_E_CHANGED_MODE;
        Self { should_uninit }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: Paired with a successful CoInitializeEx on the same thread.
            unsafe { CoUninitialize() };
        }
    }
}

struct ComUnknownGuard(*mut c_void);

impl Drop for ComUnknownGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Every COM interface pointer starts with an IUnknown vtable where slot 2 is Release.
            unsafe {
                let vtable = *(self.0 as *const *const *const c_void);
                let release: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*vtable.add(2));
                release(self.0);
            }
        }
    }
}

struct HiconGuard(HICON);

impl Drop for HiconGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Owns an HICON returned by ImageList_GetIcon or SHGetFileInfoW.
            unsafe {
                let _ = DestroyIcon(self.0);
            }
        }
    }
}

struct GdiObjGuard(HGDIOBJ);

impl Drop for GdiObjGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Owns an HBITMAP returned by GetIconInfo.
            unsafe {
                let _ = DeleteObject(self.0);
            }
        }
    }
}

struct ScreenDcGuard(HDC);

impl Drop for ScreenDcGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Paired with GetDC(null_mut()).
            unsafe {
                let _ = ReleaseDC(null_mut() as HWND, self.0);
            }
        }
    }
}

pub(crate) fn extract_shell_icon(ext: &str, is_dir: bool, open: bool, size: NativeIconSize) -> Option<NativeIconRgba> {
    let _com = ComGuard::enter();
    let virtual_name = if is_dir {
        "folder".to_owned()
    } else if ext.is_empty() {
        "file".to_owned()
    } else {
        format!("file.{ext}")
    };
    let mut wide: Vec<u16> = virtual_name.encode_utf16().collect();
    wide.push(0);

    let attrs = if is_dir { FILE_ATTRIBUTE_DIRECTORY } else { FILE_ATTRIBUTE_NORMAL };
    let open_flag = if is_dir && open { SHGFI_OPENICON } else { 0 };

    let hicon = extract_from_image_list(&wide, attrs, open_flag, size).or_else(|| extract_from_shgetfileinfo(&wide, attrs, open_flag, size))?;
    hicon_to_rgba(hicon.0)
}

fn extract_from_image_list(wide: &[u16], attrs: u32, open_flag: u32, size: NativeIconSize) -> Option<HiconGuard> {
    // SAFETY: SHFILEINFOW is a plain C struct; zero-initialization is valid.
    let mut shfi: SHFILEINFOW = unsafe { zeroed() };
    let flags = SHGFI_USEFILEATTRIBUTES | SHGFI_SYSICONINDEX | open_flag;
    // SAFETY: `wide` is null-terminated UTF-16 and `shfi` has valid size.
    let ok = unsafe { SHGetFileInfoW(wide.as_ptr(), attrs, &mut shfi, size_of::<SHFILEINFOW>() as u32, flags) };
    if ok == 0 {
        return None;
    }

    let il_bucket = match size {
        NativeIconSize::Small => SHIL_LARGE,
        NativeIconSize::Large => SHIL_EXTRALARGE,
    };
    let mut ppv: *mut c_void = null_mut();
    // SAFETY: Requests the system shell image list as IImageList (released by ComUnknownGuard).
    let hr = unsafe { SHGetImageList(il_bucket as i32, &IID_IIMAGE_LIST, &mut ppv) };
    if hr != S_OK || ppv.is_null() {
        return None;
    }
    let _list_guard = ComUnknownGuard(ppv);

    // SAFETY: Per MSDN SHGetImageList documentation, the returned IImageList* is also a valid HIMAGELIST.
    let hicon = unsafe { ImageList_GetIcon(ppv as HIMAGELIST, shfi.iIcon, ILD_TRANSPARENT) };
    if hicon.is_null() { None } else { Some(HiconGuard(hicon)) }
}

fn extract_from_shgetfileinfo(wide: &[u16], attrs: u32, open_flag: u32, size: NativeIconSize) -> Option<HiconGuard> {
    // SAFETY: SHFILEINFOW is a plain C struct; zero-initialization is valid.
    let mut shfi: SHFILEINFOW = unsafe { zeroed() };
    let size_flag = match size {
        NativeIconSize::Small => SHGFI_SMALLICON,
        NativeIconSize::Large => SHGFI_LARGEICON,
    };
    let flags = SHGFI_USEFILEATTRIBUTES | SHGFI_ICON | size_flag | open_flag;
    // SAFETY: `wide` is null-terminated UTF-16 and `shfi` has valid size.
    let ok = unsafe { SHGetFileInfoW(wide.as_ptr(), attrs, &mut shfi, size_of::<SHFILEINFOW>() as u32, flags) };
    if ok == 0 || shfi.hIcon.is_null() { None } else { Some(HiconGuard(shfi.hIcon)) }
}

fn hicon_to_rgba(hicon: HICON) -> Option<NativeIconRgba> {
    // SAFETY: ICONINFO is a plain C struct.
    let mut info: ICONINFO = unsafe { zeroed() };
    // SAFETY: `hicon` is a valid non-null HICON owned by caller.
    let got_info = unsafe { GetIconInfo(hicon, &mut info) };
    if got_info == 0 {
        return None;
    }
    let _color_guard = GdiObjGuard(info.hbmColor as HGDIOBJ);
    let _mask_guard = GdiObjGuard(info.hbmMask as HGDIOBJ);
    if info.hbmColor.is_null() {
        return None;
    }

    // SAFETY: BITMAP is a plain C struct; GetObjectW inspects info.hbmColor.
    let mut bm: BITMAP = unsafe { zeroed() };
    let got_obj = unsafe { GetObjectW(info.hbmColor as HGDIOBJ, size_of::<BITMAP>() as i32, (&mut bm as *mut BITMAP).cast()) };
    if got_obj == 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0 || bm.bmWidth > 512 || bm.bmHeight > 512 {
        return None;
    }

    let width = bm.bmWidth as u32;
    let height = bm.bmHeight as u32;
    let pixel_count = (width as usize).checked_mul(height as usize)?;
    let byte_len = pixel_count.checked_mul(4)?;

    // SAFETY: Acquires screen DC for GetDIBits and releases via ScreenDcGuard.
    let hdc = unsafe { GetDC(null_mut() as HWND) };
    if hdc.is_null() {
        return None;
    }
    let _dc_guard = ScreenDcGuard(hdc);

    let mut bmi = make_top_down_bmi(bm.bmWidth, bm.bmHeight);
    let mut bgra = vec![0u8; byte_len];
    // SAFETY: `bgra` has exact size for width * height * 4 top-down 32bpp DIB pixels.
    let scanlines = unsafe { GetDIBits(hdc, info.hbmColor, 0, height, bgra.as_mut_ptr().cast(), &mut bmi, DIB_RGB_COLORS) };
    if scanlines == 0 {
        return None;
    }

    let has_alpha = bgra.as_chunks::<4>().0.iter().any(|px| px[3] != 0);
    if !has_alpha && !info.hbmMask.is_null() {
        let mut mask_bmi = make_top_down_bmi(bm.bmWidth, bm.bmHeight);
        let mut mask = vec![0u8; byte_len];
        // SAFETY: `mask` has exact size for width * height * 4 pixels.
        let mask_lines = unsafe { GetDIBits(hdc, info.hbmMask, 0, height, mask.as_mut_ptr().cast(), &mut mask_bmi, DIB_RGB_COLORS) };
        if mask_lines > 0 {
            for (px, m) in bgra.as_chunks_mut::<4>().0.iter_mut().zip(mask.as_chunks::<4>().0) {
                px[3] = if m[0] == 0 { 255 } else { 0 };
            }
        }
    }

    let mut visible = false;
    for px in bgra.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
        if px[3] > 0 {
            visible = true;
        }
    }
    if !visible {
        return None;
    }

    Some(NativeIconRgba { width, height, rgba: bgra })
}

fn make_top_down_bmi(width: i32, height: i32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [unsafe { zeroed() }],
    }
}
