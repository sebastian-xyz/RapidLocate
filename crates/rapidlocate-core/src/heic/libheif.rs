//! libheif, loaded at run time with `dlopen` so that the app starts without it.
//!
//! One of the three modules allowed to use `unsafe`. It is kept to the
//! eleven C functions needed to decode one image, with these rules:
//! - Signatures copied from libheif 1.17's `heif.h`; enum values are part of its stable ABI.
//! - Every object libheif hands out is owned by a guard that releases it on every path.
//! - The input bytes outlive the context that reads them (`read_from_memory_without_copy`).
//! - Plane data is read only within `stride × height` as libheif reports it, after checking
//!   that a row of pixels fits into the stride.
#![allow(unsafe_code)]

use std::ffi::{CStr, c_char, c_int, c_void};
use std::sync::OnceLock;

use libloading::Library;

use super::MAX_PIXELS;

/// The shared library name on Linux (libheif 1.x).
const SONAME: &str = "libheif.so.1";

const HEIF_COLORSPACE_RGB: c_int = 1;
const HEIF_CHROMA_INTERLEAVED_RGB: c_int = 10;
const HEIF_CHANNEL_INTERLEAVED: c_int = 10;

#[repr(C)]
#[derive(Clone, Copy)]
struct HeifError {
    code: c_int,
    subcode: c_int,
    message: *const c_char,
}

#[repr(C)]
struct Context {
    _private: [u8; 0],
}
#[repr(C)]
struct Handle {
    _private: [u8; 0],
}
#[repr(C)]
struct HeifImage {
    _private: [u8; 0],
}

type InitFn = unsafe extern "C" fn(*const c_void) -> HeifError;
type ContextAllocFn = unsafe extern "C" fn() -> *mut Context;
type ContextFreeFn = unsafe extern "C" fn(*mut Context);
type ReadFromMemoryFn =
    unsafe extern "C" fn(*mut Context, *const c_void, usize, *const c_void) -> HeifError;
type PrimaryHandleFn = unsafe extern "C" fn(*mut Context, *mut *mut Handle) -> HeifError;
type HandleSizeFn = unsafe extern "C" fn(*const Handle) -> c_int;
type HandleReleaseFn = unsafe extern "C" fn(*const Handle);
type DecodeFn = unsafe extern "C" fn(
    *const Handle,
    *mut *mut HeifImage,
    c_int,
    c_int,
    *const c_void,
) -> HeifError;
type PlaneFn = unsafe extern "C" fn(*const HeifImage, c_int, *mut c_int) -> *const u8;
type SizeFn = unsafe extern "C" fn(*const HeifImage, c_int) -> c_int;
type ImageReleaseFn = unsafe extern "C" fn(*const HeifImage);

/// The resolved functions. `_lib` keeps the library loaded as long as they are used.
pub struct Libheif {
    _lib: Library,
    context_alloc: ContextAllocFn,
    context_free: ContextFreeFn,
    read_from_memory: ReadFromMemoryFn,
    primary_handle: PrimaryHandleFn,
    handle_width: HandleSizeFn,
    handle_height: HandleSizeFn,
    handle_release: HandleReleaseFn,
    decode: DecodeFn,
    plane: PlaneFn,
    width: SizeFn,
    height: SizeFn,
    image_release: ImageReleaseFn,
}

/// An 8-bit RGB image, rows packed.
pub struct Rgb {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl Libheif {
    /// The process-wide instance, loaded on first use; `None` if libheif is not installed
    /// (logged once).
    pub fn get() -> Option<&'static Libheif> {
        static INSTANCE: OnceLock<Option<Libheif>> = OnceLock::new();
        INSTANCE
            .get_or_init(|| {
                let lib = Libheif::load(SONAME);
                if lib.is_none() {
                    log::info!("{SONAME} not found: HEIC photos get no preview");
                }
                lib
            })
            .as_ref()
    }

    pub fn load(name: &str) -> Option<Libheif> {
        // SAFETY: loading runs the library's initialisers; libheif has no unusual ones. The
        // symbol types below match libheif 1.17's heif.h.
        unsafe {
            let lib = Library::new(name).ok()?;
            let init: InitFn = *lib.get(b"heif_init\0").ok()?;
            let ok = Libheif {
                context_alloc: *lib.get(b"heif_context_alloc\0").ok()?,
                context_free: *lib.get(b"heif_context_free\0").ok()?,
                read_from_memory: *lib
                    .get(b"heif_context_read_from_memory_without_copy\0")
                    .ok()?,
                primary_handle: *lib.get(b"heif_context_get_primary_image_handle\0").ok()?,
                handle_width: *lib.get(b"heif_image_handle_get_width\0").ok()?,
                handle_height: *lib.get(b"heif_image_handle_get_height\0").ok()?,
                handle_release: *lib.get(b"heif_image_handle_release\0").ok()?,
                decode: *lib.get(b"heif_decode_image\0").ok()?,
                plane: *lib.get(b"heif_image_get_plane_readonly\0").ok()?,
                width: *lib.get(b"heif_image_get_width\0").ok()?,
                height: *lib.get(b"heif_image_get_height\0").ok()?,
                image_release: *lib.get(b"heif_image_release\0").ok()?,
                _lib: lib,
            };
            // Loads the decoder plugins (libde265). Never deinitialised: the instance lives
            // as long as the process.
            check(init(std::ptr::null())).ok()?;
            Some(ok)
        }
    }

    /// Decodes the primary image of a HEIF file, with its rotation and mirroring applied.
    pub fn decode_rgb(&self, bytes: &[u8]) -> Result<Rgb, String> {
        // SAFETY: each pointer comes from libheif and is released by its guard exactly once;
        // `bytes` outlives `ctx` (both live until the end of this function, guards drop first).
        unsafe {
            let ctx = Guard((self.context_alloc)(), self.context_free);
            if ctx.0.is_null() {
                return Err("libheif: out of memory".into());
            }
            check((self.read_from_memory)(
                ctx.0,
                bytes.as_ptr().cast(),
                bytes.len(),
                std::ptr::null(),
            ))?;

            let mut handle: *mut Handle = std::ptr::null_mut();
            check((self.primary_handle)(ctx.0, &mut handle))?;
            if handle.is_null() {
                return Err("libheif: missing primary image handle".into());
            }
            let handle = ConstGuard(handle, self.handle_release);

            // Check dimensions before decoding so crafted grid/tile images cannot OOM libheif.
            let (Ok(hw), Ok(hh)) = (
                u64::try_from((self.handle_width)(handle.0)),
                u64::try_from((self.handle_height)(handle.0)),
            ) else {
                return Err("libheif: invalid handle size".into());
            };
            if hw == 0 || hh == 0 || hw.saturating_mul(hh) > MAX_PIXELS {
                return Err("libheif: image dimensions out of bounds".into());
            }

            let mut image: *mut HeifImage = std::ptr::null_mut();
            check((self.decode)(
                handle.0,
                &mut image,
                HEIF_COLORSPACE_RGB,
                HEIF_CHROMA_INTERLEAVED_RGB,
                std::ptr::null(),
            ))?;
            if image.is_null() {
                return Err("libheif: missing decoded image".into());
            }
            let image = ConstGuard(image, self.image_release);

            let width = (self.width)(image.0, HEIF_CHANNEL_INTERLEAVED);
            let height = (self.height)(image.0, HEIF_CHANNEL_INTERLEAVED);
            let mut stride: c_int = 0;
            let data = (self.plane)(image.0, HEIF_CHANNEL_INTERLEAVED, &mut stride);
            let (Ok(w), Ok(h), Ok(stride)) = (
                u32::try_from(width),
                u32::try_from(height),
                usize::try_from(stride),
            ) else {
                return Err("libheif: invalid image size".into());
            };
            let Some(row) = usize::try_from(w).ok().and_then(|n| n.checked_mul(3)) else {
                return Err("libheif: image row overflow".into());
            };
            let Some(h_usize) = usize::try_from(h).ok() else {
                return Err("libheif: image height overflow".into());
            };
            let Some(plane_len) = stride.checked_mul(h_usize) else {
                return Err("libheif: image plane overflow".into());
            };
            let Some(out_len) = row.checked_mul(h_usize) else {
                return Err("libheif: output buffer overflow".into());
            };
            if data.is_null()
                || w == 0
                || h == 0
                || stride < row
                || u64::from(w).saturating_mul(u64::from(h)) > MAX_PIXELS
                || plane_len > isize::MAX as usize
            {
                return Err("libheif: no usable RGB plane".into());
            }
            let plane = std::slice::from_raw_parts(data, plane_len);
            let mut pixels = Vec::with_capacity(out_len);
            for line in plane.chunks_exact(stride) {
                pixels.extend_from_slice(&line[..row]);
            }
            Ok(Rgb {
                width: w,
                height: h,
                pixels,
            })
        }
    }
}

// SAFETY: libheif's API is thread-safe for distinct contexts; the struct holds only function
// pointers and the library handle, no per-call state.
unsafe impl Send for Libheif {}
unsafe impl Sync for Libheif {}

struct Guard<T>(*mut T, unsafe extern "C" fn(*mut T));
impl<T> Drop for Guard<T> {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the pointer came from libheif and is released only here.
            unsafe { (self.1)(self.0) }
        }
    }
}

struct ConstGuard<T>(*mut T, unsafe extern "C" fn(*const T));
impl<T> Drop for ConstGuard<T> {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: as above.
            unsafe { (self.1)(self.0) }
        }
    }
}

fn check(err: HeifError) -> Result<(), String> {
    if err.code == 0 {
        return Ok(());
    }
    let message = if err.message.is_null() {
        String::new()
    } else {
        // SAFETY: libheif returns a static, NUL-terminated message.
        unsafe { CStr::from_ptr(err.message) }
            .to_string_lossy()
            .into_owned()
    };
    Err(format!(
        "libheif error {}/{}: {message}",
        err.code, err.subcode
    ))
}
