// Drive free space and Recycle Bin through the official Windows APIs.
use std::io;
use std::os::windows::ffi::OsStrExt;

// shellapi.h packs this struct on 32-bit Windows only.
#[cfg_attr(target_pointer_width = "64", repr(C))]
#[cfg_attr(target_pointer_width = "32", repr(C, packed(1)))]
struct BinInfo {
    size: u32,
    bytes: i64,
    items: i64,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetDiskFreeSpaceExW(path: *const u16, free: *mut u64, total: *mut u64, all: *mut u64)
    -> i32;
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn SHQueryRecycleBinW(root: *const u16, info: *mut BinInfo) -> i32;
    fn SHEmptyRecycleBinW(window: *mut u8, root: *const u16, flags: u32) -> i32;
}

fn wide(text: &str) -> Vec<u16> {
    std::ffi::OsStr::new(text)
        .encode_wide()
        .chain(Some(0))
        .collect()
}

fn fixed(root: &str) -> io::Result<()> {
    if crate::platform::local_drive(std::path::Path::new(root)) {
        Ok(())
    } else {
        Err(io::ErrorKind::NotFound.into())
    }
}

/// Returns (free, total) bytes of a fixed drive such as `C:\`.
pub(crate) fn space(root: &str) -> Option<(u64, u64)> {
    fixed(root).ok()?;
    let (mut free, mut total, mut all) = (0, 0, 0);
    let ok = unsafe { GetDiskFreeSpaceExW(wide(root).as_ptr(), &mut free, &mut total, &mut all) };
    (ok != 0).then_some((free, total))
}

/// Size of the current user's Recycle Bin on one drive.
pub(crate) fn bin_size(root: &str) -> io::Result<u64> {
    fixed(root)?;
    let mut info = BinInfo {
        size: size_of::<BinInfo>() as u32,
        bytes: 0,
        items: 0,
    };
    let status = unsafe { SHQueryRecycleBinW(wide(root).as_ptr(), &mut info) };
    if status != 0 {
        return Err(io::Error::other("Recycle Bin tidak bisa dibaca"));
    }
    Ok(u64::try_from(info.bytes).unwrap_or(0))
}

pub(crate) fn empty_bin(root: &str) -> io::Result<()> {
    fixed(root)?;
    // Tests must never empty the real Recycle Bin.
    if cfg!(test) {
        return Err(io::Error::other("disabled in tests"));
    }
    // Broom already asked for confirmation: no system dialog, progress or sound.
    let status = unsafe { SHEmptyRecycleBinW(std::ptr::null_mut(), wide(root).as_ptr(), 0x7) };
    if status != 0 {
        return Err(io::Error::other("Recycle Bin gagal dikosongkan"));
    }
    Ok(())
}
