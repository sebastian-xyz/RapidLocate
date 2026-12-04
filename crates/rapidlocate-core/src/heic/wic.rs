//! HEIC on Windows: the Windows Imaging Component (WIC), as in RapidRAW.
//!
//! WIC decodes HEIC only with Microsoft's "HEIF Image Extensions" and "HEVC Video Extensions"
//! from the Microsoft Store. Without them there is no decoder: no preview, no error.
//!
//! One of the three modules allowed to use `unsafe`, with these rules:
//! - Only the COM wrappers of the `windows` crate; they release every interface on drop.
//! - The input bytes outlive the stream that reads them (both local to [`decode`]).
//! - Pixels are copied into a buffer allocated here, whose size and stride WIC is given.
//! - A `PROPVARIANT` filled by WIC is cleared before it goes out of scope.
#![allow(unsafe_code)]

use image::{DynamicImage, RgbImage, metadata::Orientation};
use windows::Win32::Foundation::{
    E_FAIL, WINCODEC_ERR_COMPONENTNOTFOUND, WINCODEC_ERR_UNKNOWNIMAGEFORMAT,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat24bppRGB, IWICBitmapFrameDecode, IWICBitmapSource,
    IWICImagingFactory, WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant,
    WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PropVariantClear};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Variant::VT_UI2;
use windows::core::{Interface, w};

/// Balances `CoInitializeEx` on every exit path, including panics.
struct ComGuard(bool);

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: balances the successful CoInitializeEx in `decode`; every COM object
            // created inside `decode_rgb` has already been released.
            unsafe { CoUninitialize() };
        }
    }
}

/// Decodes a HEIF file, upright, with the long side at most `max_edge` pixels; `None` where
/// Windows has no HEIF decoder.
pub fn decode(bytes: &[u8], max_edge: u32) -> Result<Option<DynamicImage>, String> {
    // SAFETY: COM is initialised for this thread and uninitialised only if this call did it.
    // A thread already in another apartment (RPC_E_CHANGED_MODE) can still use WIC.
    let _com = ComGuard(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok());
    let result = decode_rgb(bytes, max_edge);
    match result {
        Ok((image, orientation)) => Ok(Some(rotate(image, orientation))),
        Err(e) if is_missing_decoder(e.code()) => Ok(None),
        Err(e) => Err(format!("WIC: {}", e.message())),
    }
}

/// Without the HEIF extension WIC finds no decoder for the file.
fn is_missing_decoder(code: windows::core::HRESULT) -> bool {
    code == WINCODEC_ERR_COMPONENTNOTFOUND || code == WINCODEC_ERR_UNKNOWNIMAGEFORMAT
}

fn decode_rgb(bytes: &[u8], max_edge: u32) -> windows::core::Result<(RgbImage, u8)> {
    // SAFETY: see the rules at the top of this module.
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
        let stream = factory.CreateStream()?;
        stream.InitializeFromMemory(bytes)?;
        let decoder = factory.CreateDecoderFromStream(
            &stream,
            std::ptr::null(),
            WICDecodeMetadataCacheOnDemand,
        )?;
        let frame = decoder.GetFrame(0)?;
        let orientation = orientation(&frame);

        let (mut width, mut height) = (0, 0);
        frame.GetSize(&mut width, &mut height)?;
        if width == 0
            || height == 0
            || u64::from(width).saturating_mul(u64::from(height)) > super::MAX_PIXELS
        {
            return Err(windows::core::Error::new(
                E_FAIL,
                "image size out of bounds",
            ));
        }
        let mut source: IWICBitmapSource = frame.cast()?;
        let (w, h) = fit(width, height, max_edge);
        if (w, h) != (width, height) {
            let scaler = factory.CreateBitmapScaler()?;
            scaler.Initialize(&source, w, h, WICBitmapInterpolationModeFant)?;
            source = scaler.cast()?;
        }
        let converter = factory.CreateFormatConverter()?;
        converter.Initialize(
            &source,
            &GUID_WICPixelFormat24bppRGB,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )?;
        let stride = w
            .checked_mul(3)
            .ok_or_else(|| windows::core::Error::new(E_FAIL, "stride overflow"))?;
        let buf_len = stride
            .checked_mul(h)
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| windows::core::Error::new(E_FAIL, "buffer size overflow"))?;
        let mut pixels = vec![0u8; buf_len];
        converter.CopyPixels(std::ptr::null(), stride, &mut pixels)?;
        let image = RgbImage::from_raw(w, h, pixels)
            .ok_or_else(|| windows::core::Error::new(E_FAIL, "image size"))?;
        Ok((image, orientation))
    }
}

/// The EXIF orientation (1–8) of the frame; 1 if it has none. WIC hands out the stored
/// pixels, so the rotation is ours to apply.
fn orientation(frame: &IWICBitmapFrameDecode) -> u8 {
    // SAFETY: the PROPVARIANT is zeroed (VT_EMPTY), read only as VT_UI2 when WIC says so,
    // and cleared afterwards.
    unsafe {
        let Ok(reader) = frame.GetMetadataQueryReader() else {
            return 1;
        };
        let mut value = PROPVARIANT::default();
        let read = reader.GetMetadataByName(w!("System.Photo.Orientation"), &mut value);
        let inner = &value.Anonymous.Anonymous;
        let orientation = if read.is_ok() && inner.vt == VT_UI2 {
            u8::try_from(inner.Anonymous.uiVal).unwrap_or(1)
        } else {
            1
        };
        let _ = PropVariantClear(&mut value);
        orientation
    }
}

/// `width × height` scaled down to fit `max_edge` on the long side, never up.
fn fit(width: u32, height: u32, max_edge: u32) -> (u32, u32) {
    let (long, max_edge) = (width.max(height), max_edge.max(1));
    if long <= max_edge {
        return (width, height);
    }
    let scale = |side: u32| ((u64::from(side) * u64::from(max_edge)) / u64::from(long)).max(1);
    (scale(width) as u32, scale(height) as u32)
}

fn rotate(image: RgbImage, orientation: u8) -> DynamicImage {
    let mut image = DynamicImage::ImageRgb8(image);
    if let Some(orientation) = Orientation::from_exif(orientation) {
        image.apply_orientation(orientation);
    }
    image
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_the_long_side() {
        assert_eq!(fit(4032, 3024, 1024), (1024, 768));
        assert_eq!(fit(3024, 4032, 256), (192, 256));
        assert_eq!(fit(100, 50, 1024), (100, 50));
        assert_eq!(fit(10_000, 1, 256), (256, 1));
    }

    #[test]
    fn applies_the_orientation() {
        let image = RgbImage::new(4, 2);
        assert_eq!(rotate(image.clone(), 6).width(), 2);
        assert_eq!(rotate(image.clone(), 1).width(), 4);
        assert_eq!(rotate(image, 0).width(), 4);
    }
}
