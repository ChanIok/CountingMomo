use crate::vision::image::{BgrImage, FloatImage, GrayImage};

#[inline]
fn reflect_101(mut index: isize, len: usize) -> usize {
    if len <= 1 {
        return 0;
    }
    let last = (len - 1) as isize;
    while index < 0 || index > last {
        if index < 0 {
            index = -index;
        }
        if index > last {
            index = 2 * last - index;
        }
    }
    index as usize
}

fn gaussian_kernel_f32(sigma: f64) -> Vec<f32> {
    // Matches OpenCV `GaussianBlur` auto kernel size for CV_32F: cvRound(sigma * 4 * 2 + 1) | 1.
    let size = ((sigma * 8.0 + 1.0).round() as usize).max(1) | 1;
    let half = (size - 1) as f64 * 0.5;
    let denom = 2.0 * sigma * sigma;

    let mut weights = Vec::with_capacity(size);
    let mut sum = 0.0f64;
    for i in 0..size {
        let x = i as f64 - half;
        let w = (-(x * x) / denom).exp();
        weights.push(w);
        sum += w;
    }
    let inv = 1.0 / sum;
    weights.into_iter().map(|w| (w * inv) as f32).collect()
}

/// Separable 2D Gaussian blur matching OpenCV `cv::GaussianBlur(src, dst, {0, 0}, sigma)` on `CV_32F`.
pub fn gaussian_blur_f32(src: &FloatImage, sigma: f64) -> FloatImage {
    let width = src.width();
    let height = src.height();
    if width == 0 || height == 0 {
        return FloatImage::default();
    }

    let kernel = gaussian_kernel_f32(sigma);
    let radius = (kernel.len() / 2) as isize;

    let mut horiz = vec![0.0f32; width * height];
    for y in 0..height {
        let row = src.row(y);
        let dst_row = &mut horiz[y * width..(y + 1) * width];
        let r = radius as usize;

        // Interior pixels avoid border reflection branches.
        if width > r * 2 {
            for (x, slot) in dst_row.iter_mut().enumerate().take(r) {
                let mut acc = 0.0f32;
                for (k, &w) in kernel.iter().enumerate() {
                    let sx = reflect_101(x as isize + k as isize - radius, width);
                    acc += row[sx] * w;
                }
                *slot = acc;
            }
            for x in r..width - r {
                let slice = &row[x - r..x - r + kernel.len()];
                let mut acc = 0.0f32;
                for (&p, &w) in slice.iter().zip(kernel.iter()) {
                    acc += p * w;
                }
                dst_row[x] = acc;
            }
            for (x, slot) in dst_row.iter_mut().enumerate().skip(width - r) {
                let mut acc = 0.0f32;
                for (k, &w) in kernel.iter().enumerate() {
                    let sx = reflect_101(x as isize + k as isize - radius, width);
                    acc += row[sx] * w;
                }
                *slot = acc;
            }
        } else {
            for (x, slot) in dst_row.iter_mut().enumerate() {
                let mut acc = 0.0f32;
                for (k, &w) in kernel.iter().enumerate() {
                    let sx = reflect_101(x as isize + k as isize - radius, width);
                    acc += row[sx] * w;
                }
                *slot = acc;
            }
        }
    }

    let mut out = vec![0.0f32; width * height];
    for y in 0..height {
        let dst_row = &mut out[y * width..(y + 1) * width];
        for (k, &w) in kernel.iter().enumerate() {
            let sy = reflect_101(y as isize + k as isize - radius, height);
            let src_row = &horiz[sy * width..(sy + 1) * width];
            for (dst, &val) in dst_row.iter_mut().zip(src_row.iter()) {
                *dst += val * w;
            }
        }
    }

    FloatImage::from_raw(width, height, out)
}

pub fn subtract_clamp_zero(a: &FloatImage, b: &FloatImage) -> FloatImage {
    assert_eq!(a.width(), b.width());
    assert_eq!(a.height(), b.height());
    let data = a
        .as_slice()
        .iter()
        .zip(b.as_slice().iter())
        .map(|(&x, &y)| (x - y).max(0.0))
        .collect();
    FloatImage::from_raw(a.width(), a.height(), data)
}

fn build_integrals_f32(img: &FloatImage) -> (Vec<f64>, Vec<f64>) {
    let w = img.width();
    let h = img.height();
    let stride = w + 1;
    let mut sum = vec![0.0f64; stride * (h + 1)];
    let mut sum2 = vec![0.0f64; stride * (h + 1)];

    for y in 0..h {
        let row = img.row(y);
        let mut row_s = 0.0f64;
        let mut row_s2 = 0.0f64;
        let prev = y * stride;
        let curr = (y + 1) * stride;
        for x in 0..w {
            let v = row[x] as f64;
            row_s += v;
            row_s2 += v * v;
            sum[curr + x + 1] = sum[prev + x + 1] + row_s;
            sum2[curr + x + 1] = sum2[prev + x + 1] + row_s2;
        }
    }
    (sum, sum2)
}

#[inline]
fn rect_sum(integral: &[f64], stride: usize, x: usize, y: usize, w: usize, h: usize) -> f64 {
    let x2 = x + w;
    let y2 = y + h;
    integral[y2 * stride + x2] - integral[y * stride + x2] - integral[y2 * stride + x]
        + integral[y * stride + x]
}

#[inline]
fn ccoeff_normed_score(num: f64, wnd_sum: f64, wnd_sum2: f64, area: f64, templ_norm: f64) -> f32 {
    let wnd_mean2 = (wnd_sum * wnd_sum) / area;
    let diff2 = (wnd_sum2 - wnd_mean2).max(0.0);
    // Matches OpenCV's zero-variance & clamping guard in `templmatch.cpp`.
    let denom = if diff2 <= (10.0 * (f32::EPSILON as f64) * wnd_sum2).min(0.5) {
        0.0
    } else {
        diff2.sqrt() * templ_norm
    };

    let result = if num.abs() < denom {
        num / denom
    } else if num.abs() < denom * 1.125 {
        if num > 0.0 { 1.0 } else { -1.0 }
    } else {
        0.0
    };
    result as f32
}

/// Normalized cross-correlation matching OpenCV `cv::matchTemplate(..., TM_CCOEFF_NORMED)` on `f32`.
pub fn match_template_ccoeff_normed_f32(image: &FloatImage, templ: &FloatImage) -> FloatImage {
    let img_w = image.width();
    let img_h = image.height();
    let tpl_w = templ.width();
    let tpl_h = templ.height();
    assert!(tpl_w > 0 && tpl_h > 0 && img_w >= tpl_w && img_h >= tpl_h);

    let out_w = img_w - tpl_w + 1;
    let out_h = img_h - tpl_h + 1;
    let area = (tpl_w * tpl_h) as f64;

    let tpl_sum: f64 = templ.as_slice().iter().map(|&v| v as f64).sum();
    let tpl_mean = tpl_sum / area;

    let mut zero_tpl = Vec::with_capacity(tpl_w * tpl_h);
    let mut tpl_norm2 = 0.0f64;
    let mut zero_tpl_residual = 0.0f64;
    for &v in templ.as_slice() {
        let d = v as f64 - tpl_mean;
        tpl_norm2 += d * d;
        let df = d as f32;
        zero_tpl_residual += df as f64;
        zero_tpl.push(df);
    }
    let templ_norm = tpl_norm2.sqrt();
    if templ_norm <= 0.0 {
        return FloatImage::new(out_w, out_h, 0.0);
    }
    let residual_mean = zero_tpl_residual / area;

    let (sum, sum2) = build_integrals_f32(image);
    let stride = img_w + 1;

    let mut out = vec![0.0f32; out_w * out_h];
    for y in 0..out_h {
        for x in 0..out_w {
            let mut dot = 0.0f64;
            for ty in 0..tpl_h {
                let img_row = &image.row(y + ty)[x..x + tpl_w];
                let tpl_row = &zero_tpl[ty * tpl_w..(ty + 1) * tpl_w];
                let mut row_dot = 0.0f32;
                for (&iv, &tv) in img_row.iter().zip(tpl_row.iter()) {
                    row_dot += iv * tv;
                }
                dot += row_dot as f64;
            }
            let wnd_sum = rect_sum(&sum, stride, x, y, tpl_w, tpl_h);
            let wnd_sum2 = rect_sum(&sum2, stride, x, y, tpl_w, tpl_h);
            let num = dot - wnd_sum * residual_mean;
            out[y * out_w + x] = ccoeff_normed_score(num, wnd_sum, wnd_sum2, area, templ_norm);
        }
    }

    FloatImage::from_raw(out_w, out_h, out)
}

/// Normalized cross-correlation matching OpenCV `cv::matchTemplate(..., TM_CCOEFF_NORMED)` on `u8`.
pub fn match_template_ccoeff_normed_u8(image: &GrayImage, templ: &GrayImage) -> FloatImage {
    let img_f = image.to_f32();
    let tpl_f = templ.to_f32();
    match_template_ccoeff_normed_f32(&img_f, &tpl_f)
}

/// Area-box downsample a BGR region into packed RGB (`tw * th * 3`).
pub fn downsample_bgr_to_rgb(
    bgr: &BgrImage,
    rx: f64,
    ry: f64,
    rw: f64,
    rh: f64,
    tw: usize,
    th: usize,
) -> Vec<u8> {
    let mut out = vec![0u8; tw * th * 3];
    let sw = bgr.width();
    let sh = bgr.height();
    if sw == 0 || sh == 0 || rw <= 0.0 || rh <= 0.0 {
        return out;
    }
    let data = bgr.as_bytes();

    for ty in 0..th {
        let y0 = ry + (ty as f64 * rh) / th as f64;
        let y1 = ry + ((ty + 1) as f64 * rh) / th as f64;
        let iy0 = (y0.floor() as isize).max(0) as usize;
        let iy1 = (y1.ceil() as isize).clamp(0, sh as isize) as usize;

        for tx in 0..tw {
            let x0 = rx + (tx as f64 * rw) / tw as f64;
            let x1 = rx + ((tx + 1) as f64 * rw) / tw as f64;
            let ix0 = (x0.floor() as isize).max(0) as usize;
            let ix1 = (x1.ceil() as isize).clamp(0, sw as isize) as usize;

            let mut r = 0.0f64;
            let mut g = 0.0f64;
            let mut b = 0.0f64;
            let mut wsum = 0.0f64;

            for y in iy0..iy1 {
                let wy = ((y + 1) as f64).min(y1) - (y as f64).max(y0);
                if wy <= 0.0 {
                    continue;
                }
                let row_base = y * sw;
                for x in ix0..ix1 {
                    let wx = ((x + 1) as f64).min(x1) - (x as f64).max(x0);
                    if wx <= 0.0 {
                        continue;
                    }
                    let w = wx * wy;
                    let off = (row_base + x) * 3;
                    b += data[off] as f64 * w;
                    g += data[off + 1] as f64 * w;
                    r += data[off + 2] as f64 * w;
                    wsum += w;
                }
            }

            if wsum > 0.0 {
                let dst = (ty * tw + tx) * 3;
                out[dst] = (r / wsum).round().clamp(0.0, 255.0) as u8;
                out[dst + 1] = (g / wsum).round().clamp(0.0, 255.0) as u8;
                out[dst + 2] = (b / wsum).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

/// Zero-mean normalized cross-correlation over two equal-length `u8` slices.
pub fn zncc_u8(a: &[u8], b: &[u8]) -> f64 {
    let n = a.len().min(b.len());
    if n <= 1 {
        return 0.0;
    }
    let nf = n as f64;
    let mut sa = 0.0;
    let mut sb = 0.0;
    let mut sqa = 0.0;
    let mut sqb = 0.0;
    let mut dot = 0.0;
    for i in 0..n {
        let x = a[i] as f64;
        let y = b[i] as f64;
        sa += x;
        sb += y;
        sqa += x * x;
        sqb += y * y;
        dot += x * y;
    }
    let num = dot - (sa * sb) / nf;
    let va = (sqa - (sa * sa) / nf).max(0.0);
    let vb = (sqb - (sb * sb) / nf).max(0.0);
    let den = (va * vb).sqrt();
    if den > 1e-6 { num / den } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vision::image::BgrImage;

    #[test]
    fn bgr_to_gray_matches_opencv_bt601() {
        let img = BgrImage::from_raw(3, 1, vec![0, 0, 255, 0, 255, 0, 255, 0, 0]);
        let gray = img.to_gray();
        // OpenCV BT.601: R=76, G=150, B=29
        assert_eq!(gray.as_slice(), &[76, 150, 29]);
    }

    #[test]
    fn gaussian_blur_preserves_constant_image() {
        let img = FloatImage::new(17, 17, 42.5);
        let blurred = gaussian_blur_f32(&img, 2.0);
        for &v in blurred.as_slice() {
            assert!((v - 42.5).abs() < 1e-4, "expected 42.5, got {v}");
        }
    }

    #[test]
    fn match_template_finds_exact_patch_and_rejects_flat() {
        let mut data = vec![0u8; 40 * 40];
        for y in 0..40 {
            for x in 0..40 {
                // Non-linear pseudo-random texture so each patch is uniquely identifiable.
                let v = ((x * x * 17 + y * y * 31 + x * y * 13 + x * 5 + y * 3) % 251) as u8;
                data[y * 40 + x] = v;
            }
        }
        let image = GrayImage::from_raw(40, 40, data);
        let templ = image.crop(crate::vision::Rect::new(11, 17, 9, 8));
        let response = match_template_ccoeff_normed_u8(&image, &templ);
        let mm = response.min_max_loc();
        assert_eq!(mm.max_loc.x, 11);
        assert_eq!(mm.max_loc.y, 17);
        assert!((mm.max_val - 1.0).abs() < 1e-5, "max_val={}", mm.max_val);

        // Flat image should yield 0.0, not NaN or 1.0.
        let flat = GrayImage::from_raw(20, 20, vec![128u8; 400]);
        let resp_flat = match_template_ccoeff_normed_u8(&flat, &templ);
        for &v in resp_flat.as_slice() {
            assert_eq!(v, 0.0);
        }
    }

    #[test]
    fn mean_std_dev_matches_population_formula() {
        let img = GrayImage::from_raw(4, 1, vec![10, 20, 30, 40]);
        let (mean, stddev) = img.mean_std_dev();
        assert!((mean - 25.0).abs() < 1e-9);
        assert!((stddev - 125.0f64.sqrt()).abs() < 1e-9);
    }
}
