//! A video's frames, from its worker to the app: memory both map, in two slots of a frame each. mpv renders straight
//! into a free slot, the worker says which, and the app copies the frame out into its image and frees the slot, so a
//! frame crosses once, as it did in one process (from mpv's target into the image). Through the pipe it would be copied
//! twice more, in and out of the kernel, 5.8 MB a frame at 1600×900.  The app makes it, before the worker starts.
//! Linux: a `memfd`, sealed so the worker can't shrink it under the app's reads; macOS: a POSIX shared memory object,
//! unlinked once open (its size can't change after the first); the worker inherits the descriptor. Windows: a section,
//! its handle duplicated into the worker once it's started. The worker can only write frames there, which the app
//! copies as bytes: what it says of one is checked against the slot first.

/// Two: the worker renders into one while the app copies the other.
pub(super) const SLOTS: usize = 2;
/// The largest frame, each way and in all: a 4K screen's. A larger box is drawn from a smaller frame, scaled up.
pub(super) const MAX_SIDE: u32 = 8192;
pub(super) const MAX_PIXELS: u64 = 3840 * 2160;
/// A slot: the most pixels, and a row's padding to 64 bytes on the most rows, in whole pages.
pub(super) const SLOT_BYTES: usize = (MAX_PIXELS as usize * 4 + 64 * MAX_SIDE as usize).div_ceil(4096) * 4096;
pub(super) const LEN: usize = SLOT_BYTES * SLOTS;

/// A row's bytes: mpv's software renderer wants each row 64-byte aligned.
pub(super) fn stride_of(w: u32) -> u32 {
    (w * 4).div_ceil(64) * 64
}

/// The frame for a box of `w`×`h` device pixels: that size, or smaller with its shape kept to fit a slot.
pub(super) fn capped(w: u32, h: u32) -> (u32, u32) {
    if w == 0 || h == 0 {
        return (0, 0);
    }
    let (fw, fh) = (f64::from(w), f64::from(h));
    let scale = (f64::from(MAX_SIDE) / fw.max(fh)).min((MAX_PIXELS as f64 / (fw * fh)).sqrt()).min(1.);
    if scale >= 1. {
        return (w, h);
    }
    (((fw * scale).floor() as u32).max(1), ((fh * scale).floor() as u32).max(1))
}

/// Whether a frame the worker says is in `slot` fits there.
pub(super) fn fits(slot: u8, w: u32, h: u32, stride: u32) -> bool {
    (slot as usize) < SLOTS
        && w > 0
        && h > 0
        && w <= MAX_SIDE
        && h <= MAX_SIDE
        && u64::from(w) * u64::from(h) <= MAX_PIXELS
        && u64::from(stride) >= u64::from(w) * 4
        && u64::from(stride) * u64::from(h) <= SLOT_BYTES as u64
}

/// The shared memory, mapped.
pub(super) struct Frames {
    ptr: *mut u8,
    len: usize,
    #[cfg(unix)]
    fd: Option<std::os::fd::OwnedFd>,
    #[cfg(windows)]
    handle: windows::Win32::Foundation::HANDLE,
}

// SAFETY: the mapping is plain memory, alive as long as `Frames`; who writes a slot when is the protocol's.
unsafe impl Send for Frames {}
unsafe impl Sync for Frames {}

impl Frames {
    /// The app's: `LEN` bytes, zeroed (pages are given as they're first touched).
    pub(super) fn create() -> std::io::Result<Self> {
        Self::create_len(LEN)
    }

    #[cfg(unix)]
    fn create_len(len: usize) -> std::io::Result<Self> {
        let fd = unix::create(len)?;
        let ptr = unix::map(&fd, len)?;
        Ok(Self { ptr, len, fd: Some(fd) })
    }

    #[cfg(windows)]
    fn create_len(len: usize) -> std::io::Result<Self> {
        use windows::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows::Win32::System::Memory::{CreateFileMappingW, PAGE_READWRITE};
        // SAFETY: an unnamed section backed by the paging file, its handle checked and owned here.
        let handle = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                None,
                PAGE_READWRITE,
                (len as u64 >> 32) as u32,
                len as u32,
                windows::core::PCWSTR::null(),
            )
        }
        .map_err(std::io::Error::other)?;
        match windows_map(handle, len) {
            Ok(ptr) => Ok(Self { ptr, len, handle }),
            Err(e) => {
                // SAFETY: the handle made above, closed once.
                unsafe { CloseHandle(handle) }.ok();
                Err(e)
            }
        }
    }

    /// The worker's: the memory the app made, by its descriptor or handle here, `len` long.
    ///
    /// # Safety
    /// `shm` is a descriptor or handle of a mapping this process owns, at least `len` long, used by nothing else.
    #[cfg(unix)]
    pub(super) unsafe fn open(shm: u64, len: usize) -> std::io::Result<Self> {
        use std::os::fd::FromRawFd;
        let raw = i32::try_from(shm).map_err(std::io::Error::other)?;
        // SAFETY: as the caller promises; it's closed here once mapped.
        let fd = unsafe { std::os::fd::OwnedFd::from_raw_fd(raw) };
        let ptr = unix::map(&fd, len)?;
        Ok(Self { ptr, len, fd: None })
    }

    /// # Safety
    /// As Unix's.
    #[cfg(windows)]
    pub(super) unsafe fn open(shm: u64, len: usize) -> std::io::Result<Self> {
        let handle = windows::Win32::Foundation::HANDLE(shm as usize as *mut std::ffi::c_void);
        let ptr = windows_map(handle, len)?;
        Ok(Self { ptr, len, handle })
    }

    /// Unix: what the worker's started with, so it's left open across `exec` (in the worker alone: it's cleared in
    /// the forked child). The worker's number for it is the same.
    #[cfg(unix)]
    pub(super) fn fd(&self) -> Option<std::os::fd::RawFd> {
        use std::os::fd::AsRawFd;
        self.fd.as_ref().map(|f| f.as_raw_fd())
    }

    /// The worker's name for it, once it's started: Unix, the descriptor it inherited; Windows, the handle duplicated
    /// into it.
    #[cfg(unix)]
    pub(super) fn share_with(&self, _child: &std::process::Child) -> std::io::Result<u64> {
        self.fd().map(|f| f as u64).ok_or_else(|| std::io::Error::other("not the app's"))
    }

    #[cfg(windows)]
    pub(super) fn share_with(&self, child: &std::process::Child) -> std::io::Result<u64> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE};
        use windows::Win32::System::Threading::GetCurrentProcess;
        let mut theirs = HANDLE::default();
        // SAFETY: both process handles are live (the child's is held by `child`), and `theirs` is written once.
        unsafe {
            DuplicateHandle(
                GetCurrentProcess(),
                self.handle,
                HANDLE(child.as_raw_handle()),
                &mut theirs,
                0,
                false,
                DUPLICATE_SAME_ACCESS,
            )
        }
        .map_err(std::io::Error::other)?;
        Ok(theirs.0 as usize as u64)
    }

    pub(super) fn len(&self) -> usize {
        self.len
    }

    /// Slot `i`'s first byte: page-aligned, so 64-byte aligned as mpv wants.
    pub(super) fn slot(&self, i: usize) -> *mut u8 {
        assert!(i < SLOTS && SLOT_BYTES * SLOTS <= self.len);
        // SAFETY: within the mapping, as just checked.
        unsafe { self.ptr.add(i * SLOT_BYTES) }
    }

    /// The frame in `slot` (checked with `fits`) as an image's bytes: rows packed, BGRA, opaque (mpv's `bgr0` leaves
    /// the fourth byte unspecified), inside a border of its own edge pixels (`crate::bordered`), so `w + 2` by `h + 2`.
    pub(super) fn copy_out(&self, slot: u8, w: u32, h: u32, stride: u32) -> Option<Vec<u8>> {
        if !fits(slot, w, h, stride) {
            return None;
        }
        let (row, stride, h) = (w as usize * 4, stride as usize, h as usize);
        let out_row = row + 8;
        let mut out = vec![0u8; out_row * (h + 2)];
        let src = self.slot(slot as usize);
        for (y, dst) in out.chunks_exact_mut(out_row).skip(1).take(h).enumerate() {
            // SAFETY: `fits` keeps every row within the slot; the bytes are copied, never referenced, so the worker
            // writing them meanwhile can only change what they say.
            unsafe { std::ptr::copy_nonoverlapping(src.add(y * stride), dst[4..].as_mut_ptr(), row) };
        }
        crate::bordered::fill_border(&mut out, w as usize, h);
        for px in out.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        Some(out)
    }
}

impl Drop for Frames {
    fn drop(&mut self) {
        #[cfg(unix)]
        // SAFETY: the mapping made in `create` or `open`, unmapped once; nothing points into it past `Frames`.
        unsafe {
            rustix::mm::munmap(self.ptr.cast(), self.len).ok();
        }
        #[cfg(windows)]
        // SAFETY: as Unix's; the handle is this side's own.
        unsafe {
            use windows::Win32::System::Memory::{MEMORY_MAPPED_VIEW_ADDRESS, UnmapViewOfFile};
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.ptr.cast() }).ok();
            windows::Win32::Foundation::CloseHandle(self.handle).ok();
        }
    }
}

#[cfg(windows)]
fn windows_map(handle: windows::Win32::Foundation::HANDLE, len: usize) -> std::io::Result<*mut u8> {
    use windows::Win32::System::Memory::{FILE_MAP_ALL_ACCESS, MapViewOfFile};
    // SAFETY: a section handle of at least `len` bytes; the view is unmapped in `Drop`.
    let view = unsafe { MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, len) };
    if view.Value.is_null() { Err(std::io::Error::last_os_error()) } else { Ok(view.Value.cast()) }
}

#[cfg(unix)]
mod unix {
    use std::os::fd::OwnedFd;

    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub(super) fn create(len: usize) -> std::io::Result<OwnedFd> {
        use rustix::fs::{MemfdFlags, SealFlags};
        let fd = rustix::fs::memfd_create("gitvolt-video", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)?;
        rustix::fs::ftruncate(&fd, len as u64)?;
        rustix::fs::fcntl_add_seals(&fd, SealFlags::SHRINK | SealFlags::GROW | SealFlags::SEAL)?;
        Ok(fd)
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    pub(super) fn create(len: usize) -> std::io::Result<OwnedFd> {
        use rustix::fs::Mode;
        use rustix::shm::OFlags;
        use std::sync::atomic::{AtomicU32, Ordering};
        static MADE: AtomicU32 = AtomicU32::new(0);
        // macOS keeps names to 31 bytes.
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
        let name = format!("/gv{}-{}-{nanos}", std::process::id(), MADE.fetch_add(1, Ordering::Relaxed));
        let fd =
            rustix::shm::open(name.as_str(), OFlags::CREATE | OFlags::EXCL | OFlags::RDWR, Mode::RUSR | Mode::WUSR)?;
        rustix::shm::unlink(name.as_str()).ok();
        rustix::fs::ftruncate(&fd, len as u64)?;
        Ok(fd)
    }

    pub(super) fn map(fd: &OwnedFd, len: usize) -> std::io::Result<*mut u8> {
        use rustix::mm::{MapFlags, ProtFlags};
        // SAFETY: a fresh shared mapping of the object's first `len` bytes, at an address of the kernel's choosing.
        let ptr = unsafe {
            rustix::mm::mmap(std::ptr::null_mut(), len, ProtFlags::READ | ProtFlags::WRITE, MapFlags::SHARED, fd, 0)
        }?;
        Ok(ptr.cast())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn a_frame_fits_a_slot_or_is_drawn_smaller() {
        assert_eq!(capped(1600, 900), (1600, 900));
        assert_eq!(capped(3840, 2160), (3840, 2160));
        let (w, h) = capped(7680, 4320);
        assert!(u64::from(w) * u64::from(h) <= MAX_PIXELS && (w, h) == (3840, 2160), "{w}x{h}");
        let (w, h) = capped(20000, 10);
        assert!(w <= MAX_SIDE && h >= 1, "{w}x{h}");
        assert_eq!(capped(0, 5), (0, 0));
        for (w, h) in [(1, 1), (8192, 1), (3840, 2160), (2000, 4000), (8192, 1012)] {
            let (cw, ch) = capped(w, h);
            assert!(fits(1, cw, ch, stride_of(cw)), "{w}x{h}");
        }
    }

    #[test]
    fn what_the_worker_says_of_a_frame_is_checked() {
        assert!(fits(0, 1600, 900, stride_of(1600)));
        assert!(!fits(2, 16, 16, 64), "no third slot");
        assert!(!fits(0, 0, 16, 64), "empty");
        assert!(!fits(0, 16, 16, 63), "rows overlap");
        assert!(!fits(0, 4096, 4096, stride_of(4096)), "more pixels than a slot");
        assert!(!fits(0, 16, 8000, u32::MAX), "past the slot");
        assert_eq!(stride_of(1), 64);
        assert_eq!(stride_of(16), 64);
        assert_eq!(stride_of(17), 128);
    }

    #[test]
    fn a_frame_written_in_one_mapping_is_read_in_another() {
        let app = Frames::create_len(LEN).unwrap();
        // The worker's view of the same memory, as it maps it.
        #[cfg(unix)]
        let worker = {
            let dup = rustix::io::fcntl_dupfd_cloexec(app.fd.as_ref().unwrap(), 0).unwrap();
            use std::os::fd::IntoRawFd;
            unsafe { Frames::open(dup.into_raw_fd() as u64, LEN) }.unwrap()
        };
        #[cfg(windows)]
        let worker = Frames { ptr: windows_map(app.handle, LEN).unwrap(), len: LEN, handle: Default::default() };
        let (w, h) = (3, 2);
        let stride = stride_of(w) as usize;
        for slot in 0..SLOTS {
            for y in 0..h as usize {
                for x in 0..w as usize {
                    let px = [x as u8, y as u8, slot as u8, 0];
                    unsafe { std::ptr::copy_nonoverlapping(px.as_ptr(), worker.slot(slot).add(y * stride + x * 4), 4) };
                }
            }
        }
        let got = app.copy_out(1, w, h, stride as u32).unwrap();
        let at = |x: usize, y: usize| &got[(y * 5 + x) * 4..][..4];
        assert_eq!(got.len(), 5 * 4 * 4, "rows packed, a pixel's border round them");
        assert_eq!((at(1, 1), at(2, 1)), (&[0, 0, 1, 255][..], &[1, 0, 1, 255][..]), "slot 1's first row, opaque");
        assert_eq!(at(1, 2), &[0, 1, 1, 255], "its second row");
        // The border is the edge's pixels again: corners too.
        assert_eq!((at(0, 1), at(4, 1)), (at(1, 1), at(3, 1)), "left and right");
        assert_eq!((at(2, 0), at(2, 3)), (at(2, 1), at(2, 2)), "top and bottom");
        assert_eq!((at(0, 0), at(4, 3)), (at(1, 1), at(3, 2)), "corners");
        assert_eq!(app.copy_out(0, w, h, stride as u32).unwrap()[5 * 4 + 4 + 2], 0, "slot 0's own");
        assert!(app.copy_out(0, w, h, 4).is_none(), "a stride that doesn't fit");
        #[cfg(windows)]
        std::mem::forget(worker);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_worker_cant_shrink_the_app_s_memory() {
        let app = Frames::create().unwrap();
        assert!(rustix::fs::ftruncate(app.fd.as_ref().unwrap(), 4096).is_err());
    }
}
