//! Turning a `DynamicImage*` into the pixel order and cards of a FITS image.
//!
//! Multi-channel images are written **planar** (`NAXIS3 = channels`, all of channel 0,
//! then channel 1, …); `refimage` stores channels interleaved, so this module
//! de-interleaves. The bytes themselves (big-endian samples, the `BZERO = 32768`
//! offset of `u16`, block padding) are written by `fitsio_pure`.

use std::borrow::Cow;
use std::io::Write;

use fitsio_pure::image_writer::ImageWriter;

use crate::{ColorSpace, DynamicImageOwned, DynamicImageRef, ImageProps, PixelType};

/// `Some(bits)` when the sensor digitised at fewer bits than its 16-bit
/// storage container (`U10`/`U12`/`U14`); `None` otherwise.
fn sub_container_bits(pt: PixelType) -> Option<u8> {
    matches!(pt, PixelType::U10 | PixelType::U12 | PixelType::U14).then_some(pt.bit_depth())
}

/// A borrowed view of image pixels, independent of ref/owned.
pub(super) struct ImageView<'a> {
    pub w: usize,
    pub h: usize,
    pub ch: usize,
    pub cspace: ColorSpace,
    /// Meaningful ADC bits when the sensor digitised at fewer than the
    /// 16-bit container width (`PixelType::U10` / `U12` / `U14`) — written
    /// as the `BITADC` card so a reader knows the true precision.
    pub adc_bits: Option<u8>,
    pixels: Pixels<'a>,
}

enum Pixels<'a> {
    U8(&'a [u8]),
    U16(&'a [u16]),
    F32(&'a [f32]),
}

/// The image's pixels in planar order (`NAXIS1` fastest, one channel plane after
/// another), as `fitsio_pure::compress` takes them. Borrowed for one channel.
pub(super) enum Planar<'a> {
    U8(Cow<'a, [u8]>),
    U16(Cow<'a, [u16]>),
    F32(Cow<'a, [f32]>),
}

impl<'a> ImageView<'a> {
    pub(super) fn from_ref(img: &'a DynamicImageRef<'_>) -> Self {
        let pixels = match img {
            DynamicImageRef::U8(r) => Pixels::U8(r.as_slice()),
            DynamicImageRef::U16(r) => Pixels::U16(r.as_slice()),
            DynamicImageRef::F32(r) => Pixels::F32(r.as_slice()),
        };
        Self::new(img, pixels)
    }

    pub(super) fn from_owned(img: &'a DynamicImageOwned) -> Self {
        let pixels = match img {
            DynamicImageOwned::U8(r) => Pixels::U8(r.as_slice()),
            DynamicImageOwned::U16(r) => Pixels::U16(r.as_slice()),
            DynamicImageOwned::F32(r) => Pixels::F32(r.as_slice()),
        };
        Self::new(img, pixels)
    }

    fn new<I: ImageProps>(img: &I, pixels: Pixels<'a>) -> Self {
        Self {
            w: img.width(),
            h: img.height(),
            ch: img.channels() as usize,
            cspace: img.color_space(),
            adc_bits: sub_container_bits(img.pixel_type()),
            pixels,
        }
    }

    /// FITS `BITPIX` for the image data.
    pub(super) fn bitpix(&self) -> i64 {
        match self.pixels {
            Pixels::U8(_) => 8,
            Pixels::U16(_) => 16,
            Pixels::F32(_) => -32,
        }
    }

    /// `BZERO` needed to express the data as signed FITS values, if any.
    pub(super) fn bzero(&self) -> Option<i64> {
        matches!(self.pixels, Pixels::U16(_)).then_some(32768)
    }

    /// FITS axis lengths, fastest first: `[w, h]` or `[w, h, ch]`.
    pub(super) fn axes(&self) -> Vec<usize> {
        if self.ch > 1 {
            vec![self.w, self.h, self.ch]
        } else {
            vec![self.w, self.h]
        }
    }

    /// The whole image in planar order, pixel values unchanged.
    pub(super) fn planar(&self) -> Planar<'a> {
        fn planar<T: Copy>(p: &[T], ch: usize) -> Cow<'_, [T]> {
            if ch == 1 {
                return Cow::Borrowed(p);
            }
            let mut out = Vec::with_capacity(p.len());
            for plane in 0..ch {
                out.extend(p[plane..].iter().step_by(ch).copied());
            }
            Cow::Owned(out)
        }
        match self.pixels {
            Pixels::U8(p) => Planar::U8(planar(p, self.ch)),
            Pixels::U16(p) => Planar::U16(planar(p, self.ch)),
            Pixels::F32(p) => Planar::F32(planar(p, self.ch)),
        }
    }

    /// Stream the pixels into `writer` in planar order, one channel plane at a time,
    /// without materialising a de-interleaved copy. `u16` is stored offset to `i16`,
    /// as the `BZERO = 32768` card in its header says.
    pub(super) fn write_samples<W: Write>(
        &self,
        writer: &mut ImageWriter<W>,
    ) -> fitsio_pure::Result<()> {
        let ch = self.ch;
        for plane in 0..ch {
            match self.pixels {
                Pixels::U8(p) => writer.write_iter(p[plane..].iter().step_by(ch).copied())?,
                Pixels::U16(p) => writer
                    .write_iter(p[plane..].iter().step_by(ch).map(|&v| (v ^ 0x8000) as i16))?,
                Pixels::F32(p) => writer.write_iter(p[plane..].iter().step_by(ch).copied())?,
            }
        }
        Ok(())
    }
}

/// The FITS string for a colour space, for the `COLORSPC` card.
pub(super) fn colorspace_str(cs: &ColorSpace) -> String {
    use crate::BayerPattern::*;
    match cs {
        ColorSpace::Gray => "GRAY".into(),
        ColorSpace::Rgb => "RGB".into(),
        ColorSpace::Bayer(Bggr) => "BGGR".into(),
        ColorSpace::Bayer(Gbrg) => "GBRG".into(),
        ColorSpace::Bayer(Grbg) => "GRBG".into(),
        ColorSpace::Bayer(Rggb) => "RGGB".into(),
        ColorSpace::Custom(n, name) => format!("C({n},{name})"),
    }
}

/// The `BAYERPAT` value for a Bayer colour space, if applicable.
pub(super) fn bayer_pattern(cs: &ColorSpace) -> Option<&'static str> {
    use crate::BayerPattern::*;
    match cs {
        ColorSpace::Bayer(Bggr) => Some("BGGR"),
        ColorSpace::Bayer(Gbrg) => Some("GBRG"),
        ColorSpace::Bayer(Grbg) => Some("GRBG"),
        ColorSpace::Bayer(Rggb) => Some("RGGB"),
        _ => None,
    }
}
