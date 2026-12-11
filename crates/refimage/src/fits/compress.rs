//! The builder settings, translated into `fitsio_pure::compress` options.
//!
//! `fitsio_pure::compress` writes the whole tile-compressed HDU (the binary
//! table, every codec, quantization and dithering, the compression keywords).
//! This module only resolves what the builders leave open against the concrete
//! image: the tile grid, and for `f32` the one quantization step used across the
//! whole image.
//!
//! Tiling defaults to one image row per tile for `GZIP_1` / `RICE_1` and one whole
//! channel plane for `HCOMPRESS_1`; [`Rice::tile_rows`](super::Rice::tile_rows) /
//! [`Rice::tile_dims`](super::Rice::tile_dims) (and the same on the other builders)
//! pick any rectangular grid within a plane.
//!
//! `f32` + `Rice` / `Hcompress` is quantized with one step for the whole image:
//! cfitsio's noise estimate of the image ([`estimate_noise`]) divided by
//! [`Quantize::level`](super::Quantize::level). `ZSCALE` is then the same in every
//! tile and `ZZERO` is per-tile.

use fitsio_pure::compress::{self as fp, TileCompression, estimate_noise};

use super::config::{DitherSeed, Method, Quantize, Tiling};
use super::hdu::ImageView;
use super::{FitsError, FitsResult};

/// cfitsio's `N_RESERVED_VALUES`: integers kept free below the quantized range.
const N_RESERVED: f64 = 10.0;

/// The `fitsio_pure` options for `method`, which must be a compressing one.
/// `pixels` is the image in planar order when it is `f32` (for the step).
pub(super) fn options(
    view: &ImageView<'_>,
    method: &Method,
    pixels: Option<&[f32]>,
) -> FitsResult<TileCompression> {
    let quantize = |q: &Quantize| pixels.map(|p| global_quantize(view, p, q));
    let (opts, tiling, quantize) = match method {
        Method::Gzip { tiling, level } => (
            TileCompression::gzip().gzip_level(*level).lossless(),
            tiling,
            None,
        ),
        Method::Rice {
            tiling,
            quantize: q,
        } => (TileCompression::rice(), tiling, quantize(q)),
        Method::Hcompress {
            tiling,
            scale,
            smooth,
            quantize: q,
        } => (
            TileCompression::hcompress()
                // A negative scale is fitsio-pure's (and fpack's) absolute divisor.
                .hcompress_scale(if *scale > 0 { -(*scale as f32) } else { 0.0 })
                .hcompress_smooth(*smooth),
            tiling,
            quantize(q),
        ),
        Method::None => unreachable!("uncompressed HDUs are written elsewhere"),
    };
    let hcompress = matches!(method, Method::Hcompress { .. });
    let opts = opts.tile_dims(&tile_dims(view, tiling, hcompress)?);
    Ok(match quantize {
        Some(q) => opts.quantize(q),
        None => opts,
    })
}

/// `ZTILE1..ZTILEn` for `tiling` on this image.
fn tile_dims(view: &ImageView<'_>, tiling: &Tiling, hcompress: bool) -> FitsResult<Vec<usize>> {
    let axes = view.axes();
    let (tx, ty) = match tiling {
        Tiling::Default if hcompress => (view.w, view.h),
        Tiling::Default => (view.w, 1),
        Tiling::Rows(n) => (view.w, (*n).max(1)),
        Tiling::Dims(d) => {
            if d.is_empty() || d.iter().take(2).any(|&v| v == 0) {
                return Err(FitsError::InvalidTiling(
                    "tile dimensions must be non-zero".into(),
                ));
            }
            if d.len() > axes.len() || d.iter().skip(2).any(|&v| v != 1) {
                return Err(FitsError::InvalidTiling(
                    "only the first two tile dimensions may exceed 1".into(),
                ));
            }
            (d[0], d.get(1).copied().unwrap_or(1))
        }
    };
    let tx = tx.min(view.w).max(1);
    let ty = ty.min(view.h).max(1);

    // Every HCOMPRESS tile, edge tiles included, must be at least 4×4.
    if hcompress {
        let last_w = view.w - (view.w.div_ceil(tx) - 1) * tx;
        let last_h = view.h - (view.h.div_ceil(ty) - 1) * ty;
        if tx < 4 || ty < 4 || last_w < 4 || last_h < 4 {
            return Err(FitsError::HcompressTooSmall);
        }
    }

    let mut ztile = vec![1usize; axes.len()];
    ztile[0] = tx;
    ztile[1] = ty;
    Ok(ztile)
}

/// One quantization step for the whole `f32` image, and its dither seed.
fn global_quantize(view: &ImageView<'_>, pixels: &[f32], q: &Quantize) -> fp::Quantize {
    let noise = estimate_noise(pixels, view.w, view.h * view.ch).best();
    let step = if noise > 0.0 {
        noise / q.level
    } else {
        // No measurable noise: spread the range over the whole integer axis.
        let (min, max) = pixels
            .iter()
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), &v| {
                (lo.min(v), hi.max(v))
            });
        if max > min {
            (max as f64 - min as f64) / (2.0 * i32::MAX as f64 - N_RESERVED - 1.0)
        } else {
            1.0
        }
    };
    let seed = match q.seed {
        DitherSeed::Auto => fp::DitherSeed::Checksum,
        DitherSeed::Fixed(n) => fp::DitherSeed::Fixed(n.clamp(1, 10_000) as u16),
    };
    fp::Quantize::new()
        .step(step.max(f64::MIN_POSITIVE))
        .seed(seed)
}
