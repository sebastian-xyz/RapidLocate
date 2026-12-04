//! HEIC on macOS: ImageIO, the system decoder (as in RapidReady and RapidRAW).
//!
//! One of the three modules allowed to use `unsafe`, with these rules:
//! - Signatures copied from Apple's ImageIO, CoreGraphics and CoreFoundation headers; only
//!   functions available since macOS 10.13 (the first with HEIC).
//! - Every object created here is owned by a [`Cf`] guard that releases it exactly once.
//! - The input bytes are copied into a `CFData` before ImageIO reads them.
//! - Pixels are drawn into a buffer allocated here, `width × 4` bytes per row, of which
//!   CoreGraphics is told the exact size.
#![allow(unsafe_code)]

use std::ffi::c_void;

use image::RgbImage;

/// `CFTypeRef`: any CoreFoundation object.
type CfRef = *const c_void;

#[repr(C)]
struct CallBacks {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CgPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CgSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CgRect {
    origin: CgPoint,
    size: CgSize,
}

const CF_NUMBER_SINT32: isize = 3;
/// `kCGImageAlphaNoneSkipLast` with the default (big-endian) byte order: R, G, B, unused.
const RGBX: u32 = 5;

#[link(name = "CoreFoundation", kind = "framework")]
#[link(name = "CoreGraphics", kind = "framework")]
#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    static kCFTypeDictionaryKeyCallBacks: CallBacks;
    static kCFTypeDictionaryValueCallBacks: CallBacks;
    static kCFBooleanTrue: CfRef;
    static kCFBooleanFalse: CfRef;
    static kCGColorSpaceSRGB: CfRef;
    static kCGImageSourceShouldCache: CfRef;
    static kCGImageSourceCreateThumbnailFromImageAlways: CfRef;
    static kCGImageSourceCreateThumbnailWithTransform: CfRef;
    static kCGImageSourceThumbnailMaxPixelSize: CfRef;

    fn CFRelease(cf: CfRef);
    fn CFDataCreate(allocator: CfRef, bytes: *const u8, length: isize) -> CfRef;
    fn CFNumberCreate(allocator: CfRef, kind: isize, value: *const c_void) -> CfRef;
    fn CFDictionaryCreate(
        allocator: CfRef,
        keys: *const CfRef,
        values: *const CfRef,
        count: isize,
        key_callbacks: *const CallBacks,
        value_callbacks: *const CallBacks,
    ) -> CfRef;
    fn CGImageSourceCreateWithData(data: CfRef, options: CfRef) -> CfRef;
    fn CGImageSourceCreateThumbnailAtIndex(source: CfRef, index: usize, options: CfRef) -> CfRef;
    fn CGImageGetWidth(image: CfRef) -> usize;
    fn CGImageGetHeight(image: CfRef) -> usize;
    fn CGColorSpaceCreateWithName(name: CfRef) -> CfRef;
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        space: CfRef,
        bitmap_info: u32,
    ) -> CfRef;
    fn CGContextDrawImage(context: CfRef, rect: CgRect, image: CfRef);
}

/// Owns one CoreFoundation object (CGImage, CGContext and CGColorSpace are ones too).
struct Cf(CfRef);

impl Cf {
    fn new(ptr: CfRef, what: &str) -> Result<Cf, String> {
        if ptr.is_null() {
            Err(format!("ImageIO: could not create {what}"))
        } else {
            Ok(Cf(ptr))
        }
    }
}

impl Drop for Cf {
    fn drop(&mut self) {
        // SAFETY: the pointer is non-null (checked in `new`) and owned by this guard alone.
        unsafe { CFRelease(self.0) }
    }
}

/// A dictionary of CF keys and values; the dictionary retains them.
fn dictionary(entries: &[(CfRef, CfRef)]) -> Result<Cf, String> {
    let keys: Vec<CfRef> = entries.iter().map(|e| e.0).collect();
    let values: Vec<CfRef> = entries.iter().map(|e| e.1).collect();
    // SAFETY: both arrays hold `entries.len()` valid CF objects; the callbacks are the
    // standard CFType ones, which retain keys and values.
    let dict = unsafe {
        CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            entries.len() as isize,
            &raw const kCFTypeDictionaryKeyCallBacks,
            &raw const kCFTypeDictionaryValueCallBacks,
        )
    };
    Cf::new(dict, "a dictionary")
}

/// Decodes a HEIF file, upright (its rotation and mirroring applied), with the long side at
/// most `max_edge` pixels and the colours converted to sRGB.
pub fn decode(bytes: &[u8], max_edge: u32) -> Result<RgbImage, String> {
    let len = isize::try_from(bytes.len()).map_err(|_| "ImageIO: file too large".to_string())?;
    let max_edge = i32::try_from(max_edge.max(1)).unwrap_or(i32::MAX);
    // SAFETY: see the rules at the top of this module. Every pointer passed to a function
    // comes from a live guard or an Apple constant.
    unsafe {
        let data = Cf::new(
            CFDataCreate(std::ptr::null(), bytes.as_ptr(), len),
            "the data",
        )?;
        let source_options = dictionary(&[(kCGImageSourceShouldCache, kCFBooleanFalse)])?;
        let source = Cf::new(
            CGImageSourceCreateWithData(data.0, source_options.0),
            "an image source",
        )?;
        let size = Cf::new(
            CFNumberCreate(
                std::ptr::null(),
                CF_NUMBER_SINT32,
                (&raw const max_edge).cast(),
            ),
            "a number",
        )?;
        let thumbnail_options = dictionary(&[
            // From the full image, not the small thumbnail HEIC files carry.
            (kCGImageSourceCreateThumbnailFromImageAlways, kCFBooleanTrue),
            (kCGImageSourceCreateThumbnailWithTransform, kCFBooleanTrue),
            (kCGImageSourceThumbnailMaxPixelSize, size.0),
            (kCGImageSourceShouldCache, kCFBooleanFalse),
        ])?;
        let image = CGImageSourceCreateThumbnailAtIndex(source.0, 0, thumbnail_options.0);
        let image = Cf::new(image, "the image (not a HEIF file?)")?;

        let (width, height) = (CGImageGetWidth(image.0), CGImageGetHeight(image.0));
        let (Ok(w), Ok(h)) = (u32::try_from(width), u32::try_from(height)) else {
            return Err("ImageIO: oversized image".into());
        };
        if w == 0 || h == 0 || u64::from(w).saturating_mul(u64::from(h)) > super::MAX_PIXELS {
            return Err("ImageIO: empty or oversized image".into());
        }
        let pixels = width
            .checked_mul(height)
            .and_then(|n| n.checked_mul(4))
            .ok_or("ImageIO: empty or oversized image")?;
        let mut rgbx = vec![0u8; pixels];
        let srgb = Cf::new(CGColorSpaceCreateWithName(kCGColorSpaceSRGB), "sRGB")?;
        let context = Cf::new(
            CGBitmapContextCreate(
                rgbx.as_mut_ptr().cast(),
                width,
                height,
                8,
                width * 4,
                srgb.0,
                RGBX,
            ),
            "a bitmap context",
        )?;
        let rect = CgRect {
            origin: CgPoint { x: 0.0, y: 0.0 },
            size: CgSize {
                width: width as f64,
                height: height as f64,
            },
        };
        CGContextDrawImage(context.0, rect, image.0);
        // The context writes into `rgbx`; release it before the buffer is read.
        drop(context);

        let rgb = rgbx
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|px| [px[0], px[1], px[2]])
            .collect();
        RgbImage::from_raw(w, h, rgb).ok_or_else(|| "ImageIO: size".into())
    }
}
