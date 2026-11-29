use std::collections::VecDeque;

use image::imageops::crop_imm;
use image::{Rgb, RgbImage};
use rayon::prelude::*;

use crate::config::Config;
use crate::error::CpahError;
use crate::models::{
    ANALYSIS_IMAGE_RATIO, ANALYSIS_IMAGE_SIZE, AnalysisData, BASE_SEQUENCE_TEMPLATE_WIDTH,
    BUFFER_COUNT_THRESHOLD, BUFFER_MIN_X_THRESHOLD, BoundsRect, BreachProtocolData,
    CV_BUFFER_BOX_GAP_SIZE, CV_MATRIX_GAP_SIZE, CV_SEQUENCES_X_GAP_SIZE, Daemon,
    SEQUENCE_PATH_MAX_SIZE, ScreenBounds, Title, VALID_MATRIX_SIZES,
};
use crate::templates::{PreparedTemplate, TemplateBank};

/// Result of 2D normalized cross-correlation template matching (`TM_CCOEFF_NORMED`).
#[derive(Clone, Debug)]
pub struct MatchMap {
    pub width: u32,
    pub height: u32,
    pub values: Vec<f64>,
}

impl MatchMap {
    /// Returns the correlation value at `(x, y)`.
    pub fn get(&self, x: u32, y: u32) -> f64 {
        self.values[(y as usize) * (self.width as usize) + (x as usize)]
    }

    /// Returns `(max_value, (x, y))`, matching OpenCV `minMaxLoc` max semantics.
    pub fn max_loc(&self) -> (f64, (u32, u32)) {
        if self.values.is_empty() || self.width == 0 || self.height == 0 {
            return (0.0, (0, 0));
        }
        let mut best_val = f64::NEG_INFINITY;
        let mut best_idx = 0usize;
        for (idx, &val) in self.values.iter().enumerate() {
            if val > best_val {
                best_val = val;
                best_idx = idx;
            }
        }
        if !best_val.is_finite() {
            return (0.0, (0, 0));
        }
        let w = self.width as usize;
        (best_val, ((best_idx % w) as u32, (best_idx / w) as u32))
    }

    /// Returns all `(x, y)` locations where correlation >= `threshold` in row-major order.
    pub fn points_above(&self, threshold: f64) -> Vec<(u32, u32)> {
        if self.values.is_empty() || self.width == 0 || self.height == 0 {
            return Vec::new();
        }
        let w = self.width as usize;
        let mut points = Vec::new();
        for (idx, &val) in self.values.iter().enumerate() {
            if val >= threshold {
                points.push(((idx % w) as u32, (idx / w) as u32));
            }
        }
        points
    }
}

/// Python-compatible round-half-to-even converted to `isize`.
#[inline]
fn py_round_isize(val: f64) -> isize {
    val.round_ties_even() as isize
}

/// Python-compatible round-half-to-even converted to `u32` (clamped at 0).
#[inline]
fn py_round_u32(val: f64) -> u32 {
    val.round_ties_even().max(0.0) as u32
}

/// Normalizes a raw RGB screenshot to 1920x1080 16:9 for template matching.
pub fn normalize_screenshot(img: RgbImage) -> Result<RgbImage, CpahError> {
    if img.width() == 0 || img.height() == 0 || img.as_raw().iter().all(|&b| b == 0) {
        return Err(CpahError::ScreenshotParseFailed(
            "The captured game image is completely black.".to_string(),
        ));
    }

    let mut current = img;

    // Aspect ratio correction based on resolution aspect ratio
    let orig_w = current.width() as f64;
    let orig_h = current.height() as f64;
    let ratio_difference = ANALYSIS_IMAGE_RATIO - (orig_w / orig_h);
    if ratio_difference.abs() > 0.0001 {
        let (crop_x, crop_y, crop_w, crop_h) = if ratio_difference < 0.0 {
            // Wider than 16:9
            let w = py_round_u32(orig_h * ANALYSIS_IMAGE_RATIO).clamp(1, current.width());
            let x = py_round_u32((orig_w / 2.0) - (w as f64 / 2.0))
                .min(current.width().saturating_sub(w));
            (x, 0, w, current.height())
        } else {
            // More square than 16:9
            let h = py_round_u32(orig_w / ANALYSIS_IMAGE_RATIO).clamp(1, current.height());
            let y = py_round_u32((orig_h / 2.0) - (h as f64 / 2.0))
                .min(current.height().saturating_sub(h));
            (0, y, current.width(), h)
        };
        current = crop_imm(&current, crop_x, crop_y, crop_w, crop_h).to_image();
    }

    // Aspect ratio correction based on detecting black bars along horizontal & vertical midlines
    // dimension_index = 0: scan vertical midline (x = width / 2, y = 0..) for horizontal black bars
    // dimension_index = 1: scan horizontal midline (y = height / 2, x = 0..) for vertical black bars
    for dimension_index in [0usize, 1usize] {
        let (w, h) = (current.width(), current.height());
        if w < 2 || h < 2 {
            break;
        }
        let black = Rgb([0u8, 0u8, 0u8]);
        let (half_pos, scan_limit) = if dimension_index == 0 {
            (w / 2, h / 2)
        } else {
            (h / 2, w / 2)
        };

        let mut pixel_counter = 0u32;
        while pixel_counter < scan_limit {
            let px = if dimension_index == 0 {
                current.get_pixel(half_pos, pixel_counter)
            } else {
                current.get_pixel(pixel_counter, half_pos)
            };
            if *px != black {
                break;
            }
            pixel_counter += 1;
        }

        if pixel_counter > 0 && pixel_counter < scan_limit {
            if dimension_index == 0 {
                let new_h = h - 2 * pixel_counter;
                if new_h > 0 {
                    current = crop_imm(&current, 0, pixel_counter, w, new_h).to_image();
                }
            } else {
                let new_w = w - 2 * pixel_counter;
                if new_w > 0 {
                    current = crop_imm(&current, pixel_counter, 0, new_w, h).to_image();
                }
            }
        }
    }

    let (target_w, target_h) = ANALYSIS_IMAGE_SIZE;
    if current.width() != target_w || current.height() != target_h {
        // Pillow's Image.resize defaults to BICUBIC (Catmull-Rom cubic filter)
        current = resize_catmull_rom_parallel(&current, target_w, target_h);
    }

    Ok(current)
}

#[inline]
fn catmull_rom_weight(x: f32) -> f32 {
    let t = x.abs();
    if t < 1.0 {
        (1.5 * t - 2.5) * t * t + 1.0
    } else if t < 2.0 {
        ((-0.5 * t + 2.5) * t - 4.0) * t + 2.0
    } else {
        0.0
    }
}

struct ResampleTap {
    start: usize,
    weights: Vec<f32>,
}

fn compute_catmull_rom_taps(src_len: usize, dst_len: usize) -> Vec<ResampleTap> {
    let ratio = src_len as f32 / dst_len as f32;
    let scale = ratio.max(1.0);
    let support = 2.0 * scale;
    let inv_scale = 1.0 / scale;

    (0..dst_len)
        .map(|dst_i| {
            let center = (dst_i as f32 + 0.5) * ratio - 0.5;
            let left = ((center - support).ceil() as isize).max(0) as usize;
            let right = ((center + support).floor() as isize)
                .min(src_len as isize - 1)
                .max(0) as usize;
            let mut weights = Vec::with_capacity(right.saturating_sub(left) + 1);
            let mut sum = 0.0f32;
            for src_i in left..=right {
                let w = catmull_rom_weight((src_i as f32 - center) * inv_scale);
                weights.push(w);
                sum += w;
            }
            if sum > 0.0 {
                let inv_sum = 1.0 / sum;
                for w in &mut weights {
                    *w *= inv_sum;
                }
            } else {
                weights.clear();
                weights.push(1.0);
            }
            ResampleTap {
                start: left,
                weights,
            }
        })
        .collect()
}

fn resize_catmull_rom_parallel(img: &RgbImage, dst_w: u32, dst_h: u32) -> RgbImage {
    let src_w = img.width() as usize;
    let src_h = img.height() as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let raw = img.as_raw();

    let h_taps = compute_catmull_rom_taps(src_w, dw);
    let v_taps = compute_catmull_rom_taps(src_h, dh);

    // Pass 1: horizontal resample into f32 buffer (src_h x dw x 3)
    let mut horiz = vec![0.0f32; src_h * dw * 3];
    horiz
        .par_chunks_mut(dw * 3)
        .enumerate()
        .for_each(|(y, dst_row)| {
            let src_row = &raw[y * src_w * 3..(y + 1) * src_w * 3];
            for (dx, tap) in h_taps.iter().enumerate() {
                let mut r = 0.0f32;
                let mut g = 0.0f32;
                let mut b = 0.0f32;
                for (k, &w) in tap.weights.iter().enumerate() {
                    let p = (tap.start + k) * 3;
                    r += f32::from(src_row[p]) * w;
                    g += f32::from(src_row[p + 1]) * w;
                    b += f32::from(src_row[p + 2]) * w;
                }
                let out_p = dx * 3;
                dst_row[out_p] = r;
                dst_row[out_p + 1] = g;
                dst_row[out_p + 2] = b;
            }
        });

    // Pass 2: vertical resample into final u8 RgbImage (dh x dw x 3)
    let mut out = vec![0u8; dw * dh * 3];
    let horiz_stride = dw * 3;
    out.par_chunks_mut(horiz_stride)
        .enumerate()
        .for_each(|(dy, dst_row)| {
            let tap = &v_taps[dy];
            let mut acc = vec![0.0f32; horiz_stride];
            for (k, &w) in tap.weights.iter().enumerate() {
                let src_row = &horiz[(tap.start + k) * horiz_stride..(tap.start + k + 1) * horiz_stride];
                for (a, &s) in acc.iter_mut().zip(src_row.iter()) {
                    *a += s * w;
                }
            }
            for (dst_byte, &val) in dst_row.iter_mut().zip(acc.iter()) {
                *dst_byte = val.round().clamp(0.0, 255.0) as u8;
            }
        });

    RgbImage::from_raw(dst_w, dst_h, out).expect("valid resized buffer dimensions")
}

/// Computes OpenCV-exact 3-channel `TM_CCOEFF_NORMED` over `img` and `tmpl`.
pub fn match_template_ccoeff_normed(img: &RgbImage, tmpl: &PreparedTemplate) -> MatchMap {
    let img_w = img.width() as usize;
    let img_h = img.height() as usize;
    let tmpl_w = tmpl.width as usize;
    let tmpl_h = tmpl.height as usize;

    if tmpl_w == 0 || tmpl_h == 0 || img_w < tmpl_w || img_h < tmpl_h || tmpl.norm <= 1e-12 {
        return MatchMap {
            width: 0,
            height: 0,
            values: Vec::new(),
        };
    }

    let out_w = img_w - tmpl_w + 1;
    let out_h = img_h - tmpl_h + 1;
    let raw = img.as_raw();

    // 2D summed-area tables (size (img_w + 1) x (img_h + 1)) for per-channel sum(I_c) and total sum(I_c^2).
    let sat_w = img_w + 1;
    let sat_len = sat_w * (img_h + 1);
    let mut sat_r = vec![0.0f64; sat_len];
    let mut sat_g = vec![0.0f64; sat_len];
    let mut sat_b = vec![0.0f64; sat_len];
    let mut sat_sq = vec![0.0f64; sat_len];

    for y in 0..img_h {
        let mut row_r = 0.0f64;
        let mut row_g = 0.0f64;
        let mut row_b = 0.0f64;
        let mut row_sq = 0.0f64;
        let row_src = y * img_w * 3;
        let prev_sat = y * sat_w;
        let curr_sat = (y + 1) * sat_w;
        for x in 0..img_w {
            let p = row_src + x * 3;
            let r = f64::from(raw[p]);
            let g = f64::from(raw[p + 1]);
            let b = f64::from(raw[p + 2]);
            row_r += r;
            row_g += g;
            row_b += b;
            row_sq += r * r + g * g + b * b;

            let idx = curr_sat + x + 1;
            let up = prev_sat + x + 1;
            sat_r[idx] = sat_r[up] + row_r;
            sat_g[idx] = sat_g[up] + row_g;
            sat_b[idx] = sat_b[up] + row_b;
            sat_sq[idx] = sat_sq[up] + row_sq;
        }
    }

    let n = (tmpl_w * tmpl_h) as f64;
    let inv_n = 1.0 / n;
    let tmpl_norm = tmpl.norm;

    // Choose FFT cross-correlation for large template/image products (e.g. title templates on 1920x1080),
    // and direct spatial dot product for small crops/templates.
    let work_estimate = out_w * out_h * tmpl_w * tmpl_h;
    let use_fft = work_estimate > 40_000_000;

    let numerators: Option<Vec<f64>> = if use_fft {
        Some(correlate_fft_rgb(raw, img_w, img_h, tmpl))
    } else {
        None
    };

    let mut values = vec![0.0f64; out_w * out_h];
    let tmpl_data = &tmpl.zero_mean_rgb;

    values
        .par_chunks_mut(out_w)
        .enumerate()
        .for_each(|(oy, out_row)| {
            let y1 = oy;
            let y2 = oy + tmpl_h;
            let r_top = y1 * sat_w;
            let r_bot = y2 * sat_w;

            for (ox, out_cell) in out_row.iter_mut().enumerate() {
                let x1 = ox;
                let x2 = ox + tmpl_w;

                let sum_r = sat_r[r_bot + x2] - sat_r[r_top + x2] - sat_r[r_bot + x1]
                    + sat_r[r_top + x1];
                let sum_g = sat_g[r_bot + x2] - sat_g[r_top + x2] - sat_g[r_bot + x1]
                    + sat_g[r_top + x1];
                let sum_b = sat_b[r_bot + x2] - sat_b[r_top + x2] - sat_b[r_bot + x1]
                    + sat_b[r_top + x1];
                let sum_sq = sat_sq[r_bot + x2] - sat_sq[r_top + x2] - sat_sq[r_bot + x1]
                    + sat_sq[r_top + x1];

                let var_sum = (sum_sq - (sum_r * sum_r + sum_g * sum_g + sum_b * sum_b) * inv_n)
                    .max(0.0);
                let denom = tmpl_norm * var_sum.sqrt();
                if denom <= 1e-12 {
                    *out_cell = 0.0;
                    continue;
                }

                let num = if let Some(ref nums) = numerators {
                    nums[oy * img_w + ox]
                } else {
                    let mut acc = 0.0f64;
                    for ty in 0..tmpl_h {
                        let img_row_off = ((oy + ty) * img_w + ox) * 3;
                        let tmpl_row_off = ty * tmpl_w * 3;
                        let img_slice = &raw[img_row_off..img_row_off + tmpl_w * 3];
                        let tmpl_slice = &tmpl_data[tmpl_row_off..tmpl_row_off + tmpl_w * 3];
                        for i in 0..(tmpl_w * 3) {
                            acc += f64::from(img_slice[i]) * f64::from(tmpl_slice[i]);
                        }
                    }
                    acc
                };

                *out_cell = (num / denom).clamp(-1.0, 1.0);
            }
        });

    MatchMap {
        width: out_w as u32,
        height: out_h as u32,
        values,
    }
}

/// Complex number for 2D Radix-2 FFT cross-correlation.
#[derive(Copy, Clone, Default)]
struct Complex {
    re: f64,
    im: f64,
}

impl Complex {
    #[inline]
    fn new(re: f64, im: f64) -> Self {
        Self { re, im }
    }

    #[inline]
    fn mul(self, rhs: Self) -> Self {
        Self {
            re: self.re * rhs.re - self.im * rhs.im,
            im: self.re * rhs.im + self.im * rhs.re,
        }
    }

    #[inline]
    fn mul_conj(self, rhs: Self) -> Self {
        Self {
            re: self.re * rhs.re + self.im * rhs.im,
            im: self.im * rhs.re - self.re * rhs.im,
        }
    }
}

/// In-place 1D Radix-2 Cooley-Tukey FFT (`len` must be a power of 2).
fn fft_1d(buf: &mut [Complex], inverse: bool) {
    let n = buf.len();
    if n <= 1 {
        return;
    }

    // Bit-reversal permutation
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            buf.swap(i, j);
        }
    }

    let sign = if inverse { 1.0 } else { -1.0 };
    let mut len = 2usize;
    while len <= n {
        let half = len >> 1;
        let angle = sign * (2.0 * std::f64::consts::PI / len as f64);
        let wlen = Complex::new(angle.cos(), angle.sin());
        for chunk in buf.chunks_exact_mut(len) {
            let mut w = Complex::new(1.0, 0.0);
            for k in 0..half {
                let u = chunk[k];
                let v = chunk[k + half].mul(w);
                chunk[k] = Complex::new(u.re + v.re, u.im + v.im);
                chunk[k + half] = Complex::new(u.re - v.re, u.im - v.im);
                w = w.mul(wlen);
            }
        }
        len <<= 1;
    }

    if inverse {
        let inv_n = 1.0 / n as f64;
        for c in buf.iter_mut() {
            c.re *= inv_n;
            c.im *= inv_n;
        }
    }
}

fn fft_2d_with_scratch(
    grid: &mut [Complex],
    scratch: &mut [Complex],
    w: usize,
    h: usize,
    inverse: bool,
) {
    // Transform rows in parallel
    grid.par_chunks_mut(w)
        .for_each(|row| fft_1d(row, inverse));

    // Transpose into scratch (column-major -> row-major of length h)
    scratch
        .par_chunks_mut(h)
        .enumerate()
        .for_each(|(x, col_dst)| {
            for y in 0..h {
                col_dst[y] = grid[y * w + x];
            }
        });

    scratch
        .par_chunks_mut(h)
        .for_each(|col| fft_1d(col, inverse));

    // Transpose back into grid
    grid.par_chunks_mut(w)
        .enumerate()
        .for_each(|(y, row_dst)| {
            for x in 0..w {
                row_dst[x] = scratch[x * h + y];
            }
        });
}

/// Computes exact 3-channel cross-correlation numerator sum(I_c * T'_c) at valid (ox, oy) offsets
/// stored at `result[oy * img_w + ox]` using 2D FFT.
fn correlate_fft_rgb(
    raw: &[u8],
    img_w: usize,
    img_h: usize,
    tmpl: &PreparedTemplate,
) -> Vec<f64> {
    let fw = img_w.next_power_of_two();
    let fh = img_h.next_power_of_two();
    let tmpl_w = tmpl.width as usize;
    let tmpl_h = tmpl.height as usize;

    let mut acc = vec![Complex::default(); fw * fh];
    let mut img_plane = vec![Complex::default(); fw * fh];
    let mut tmpl_plane = vec![Complex::default(); fw * fh];
    let mut scratch = vec![Complex::default(); fw * fh];

    for c in 0..3 {
        img_plane.fill(Complex::default());
        tmpl_plane.fill(Complex::default());

        for y in 0..img_h {
            let src = y * img_w * 3;
            let dst = y * fw;
            for x in 0..img_w {
                img_plane[dst + x].re = f64::from(raw[src + x * 3 + c]);
            }
        }
        for ty in 0..tmpl_h {
            let src = ty * tmpl_w * 3;
            let dst = ty * fw;
            for tx in 0..tmpl_w {
                tmpl_plane[dst + tx].re = f64::from(tmpl.zero_mean_rgb[src + tx * 3 + c]);
            }
        }

        fft_2d_with_scratch(&mut img_plane, &mut scratch, fw, fh, false);
        fft_2d_with_scratch(&mut tmpl_plane, &mut scratch, fw, fh, false);

        for k in 0..(fw * fh) {
            let prod = img_plane[k].mul_conj(tmpl_plane[k]);
            acc[k].re += prod.re;
            acc[k].im += prod.im;
        }
    }

    fft_2d_with_scratch(&mut acc, &mut scratch, fw, fh, true);

    let mut numerators = vec![0.0f64; img_w * img_h];
    for oy in 0..img_h {
        let src_row = oy * fw;
        let dst_row = oy * img_w;
        for ox in 0..img_w {
            numerators[dst_row + ox] = acc[src_row + ox].re;
        }
    }
    numerators
}

/// Converts an RGB pixel to OpenCV 8-bit HSV `(H in 0..=180, S in 0..=255, V in 0..=255)`
/// and tests whether it falls inside `inRange((15, 80, 100), (45, 255, 255))`.
#[inline]
fn is_yellow_panel_pixel(r: u8, g: u8, b: u8) -> bool {
    let vmax = r.max(g).max(b);
    if vmax < 100 {
        return false;
    }
    let vmin = r.min(g).min(b);
    let diff = vmax - vmin;
    if diff == 0 {
        return false;
    }
    let s = ((f32::from(diff) * 255.0) / f32::from(vmax)).round() as u8;
    if s < 80 {
        return false;
    }

    let mut h_deg = if vmax == r {
        60.0 * (f32::from(g) - f32::from(b)) / f32::from(diff)
    } else if vmax == g {
        120.0 + 60.0 * (f32::from(b) - f32::from(r)) / f32::from(diff)
    } else {
        240.0 + 60.0 * (f32::from(r) - f32::from(g)) / f32::from(diff)
    };
    if h_deg < 0.0 {
        h_deg += 360.0;
    }
    let h = (h_deg * 0.5).round() as u8;
    (15..=45).contains(&h)
}

/// 1D morphological opening with a vertical `(1, min_len)` or horizontal `(min_len, 1)`
/// rectangular structuring element on a binary mask.
fn morph_open_1d(mask: &[u8], width: usize, height: usize, horizontal: bool, min_len: usize) -> Vec<u8> {
    let mut out = vec![0u8; width * height];
    if horizontal {
        for y in 0..height {
            let row = y * width;
            let mut x = 0usize;
            while x < width {
                if mask[row + x] == 0 {
                    x += 1;
                    continue;
                }
                let start = x;
                while x < width && mask[row + x] != 0 {
                    x += 1;
                }
                if x - start >= min_len {
                    out[row + start..row + x].fill(1);
                }
            }
        }
    } else {
        for x in 0..width {
            let mut y = 0usize;
            while y < height {
                if mask[y * width + x] == 0 {
                    y += 1;
                    continue;
                }
                let start = y;
                while y < height && mask[y * width + x] != 0 {
                    y += 1;
                }
                if y - start >= min_len {
                    for yy in start..y {
                        out[yy * width + x] = 1;
                    }
                }
            }
        }
    }
    out
}

/// Computes `(x, y, w, h)` bounding boxes of 8-connected components in a binary mask.
fn connected_bounding_boxes(mask: &[u8], width: usize, height: usize) -> Vec<(i64, i64, i64, i64)> {
    let mut visited = vec![false; width * height];
    let mut boxes = Vec::new();
    let mut queue = VecDeque::new();

    for y0 in 0..height {
        for x0 in 0..width {
            let start = y0 * width + x0;
            if mask[start] == 0 || visited[start] {
                continue;
            }
            visited[start] = true;
            queue.push_back((x0, y0));

            let mut min_x = x0;
            let mut max_x = x0;
            let mut min_y = y0;
            let mut max_y = y0;

            while let Some((cx, cy)) = queue.pop_front() {
                min_x = min_x.min(cx);
                max_x = max_x.max(cx);
                min_y = min_y.min(cy);
                max_y = max_y.max(cy);

                let y_lo = cy.saturating_sub(1);
                let y_hi = (cy + 1).min(height - 1);
                let x_lo = cx.saturating_sub(1);
                let x_hi = (cx + 1).min(width - 1);

                for ny in y_lo..=y_hi {
                    let row = ny * width;
                    for nx in x_lo..=x_hi {
                        let idx = row + nx;
                        if mask[idx] != 0 && !visited[idx] {
                            visited[idx] = true;
                            queue.push_back((nx, ny));
                        }
                    }
                }
            }

            boxes.push((
                min_x as i64,
                min_y as i64,
                (max_x - min_x + 1) as i64,
                (max_y - min_y + 1) as i64,
            ));
        }
    }

    boxes
}

/// Locates UI panels via yellow HSV border detection without relying on translated headings.
pub fn parse_panel_bounds(img: &RgbImage) -> Option<ScreenBounds> {
    let width = img.width() as usize;
    let height = img.height() as usize;
    if width == 0 || height == 0 {
        return None;
    }

    let raw = img.as_raw();
    let mut mask = vec![0u8; width * height];
    for (i, px) in raw.chunks_exact(3).enumerate() {
        if is_yellow_panel_pixel(px[0], px[1], px[2]) {
            mask[i] = 1;
        }
    }

    let vert_mask = morph_open_1d(&mask, width, height, false, 60);
    let horiz_mask = morph_open_1d(&mask, width, height, true, 100);
    let vertical = connected_bounding_boxes(&vert_mask, width, height);
    let horizontal = connected_bounding_boxes(&horiz_mask, width, height);

    let wf = width as f64;
    let hf = height as f64;

    let mut matrix_panels: Vec<BoundsRect> = Vec::new();
    let mut buffer_panels: Vec<BoundsRect> = Vec::new();
    let mut sequences_panels: Vec<BoundsRect> = Vec::new();

    #[derive(Copy, Clone, Eq, PartialEq)]
    enum PanelKind {
        Matrix,
        Buffer,
        Sequences,
    }

    for &(rx, ry, rw, rh) in &vertical {
        for &(lx, ly, lw, lh) in &vertical {
            if lx >= rx
                || lw.max(rw) > 8
                || ((ly + lh) - (ry + rh)).abs() > 5
                || (ly - ry).abs() > 20
            {
                continue;
            }
            let panel_width = (rx - lx) as f64;
            let panel_height = lh.max(rh) as f64;
            let top = ly.min(ry);

            let lxf = lx as f64;
            let rxf = rx as f64;
            let topf = top as f64;

            let kind = if 0.04 * wf < lxf
                && lxf < 0.25 * wf
                && 0.2 * wf < rxf
                && rxf < 0.5 * wf
                && 0.18 * wf < panel_width
                && panel_width < 0.4 * wf
                && 0.2 * hf < panel_height
                && panel_height < 0.6 * hf
                && 0.22 * hf < topf
                && topf < 0.4 * hf
            {
                Some(PanelKind::Matrix)
            } else if 0.35 * wf < lxf
                && lxf < 0.65 * wf
                && 0.04 * wf < panel_width
                && panel_width < 0.3 * wf
                && 0.035 * hf < panel_height
                && panel_height < 0.12 * hf
                && 0.08 * hf < topf
                && topf < 0.3 * hf
            {
                Some(PanelKind::Buffer)
            } else if 0.35 * wf < lxf
                && lxf < 0.65 * wf
                && rxf > 0.7 * wf
                && 0.3 * wf < panel_width
                && panel_width < 0.6 * wf
                && 0.1 * hf < panel_height
                && panel_height < 0.6 * hf
                && 0.22 * hf < topf
                && topf < 0.4 * hf
            {
                Some(PanelKind::Sequences)
            } else {
                None
            };

            let Some(kind) = kind else {
                continue;
            };

            let max_header_y = horizontal
                .iter()
                .filter(|&&(x, y, w, _h)| {
                    (x - lx).abs() < 5 && (x + w - rx).abs() < 6 && y >= top - 5 && y < top + 70
                })
                .map(|&(_x, y, _w, h)| y + h)
                .max();

            let Some(max_header_y) = max_header_y else {
                continue;
            };

            let body_top = if kind == PanelKind::Buffer {
                top + 2
            } else {
                max_header_y
            };
            let rect = BoundsRect {
                x1: (lx + lw).max(0) as u32,
                y1: body_top.max(0) as u32,
                x2: rx.max(0) as u32,
                y2: (ry + rh - 2).max(0) as u32,
            };

            match kind {
                PanelKind::Matrix => matrix_panels.push(rect),
                PanelKind::Buffer => buffer_panels.push(rect),
                PanelKind::Sequences => sequences_panels.push(rect),
            }
        }
    }

    if matrix_panels.len() != 1 || buffer_panels.len() != 1 || sequences_panels.len() != 1 {
        return None;
    }

    let matrix = matrix_panels[0];
    let buffer = buffer_panels[0];
    let sequences = sequences_panels[0];

    if (i64::from(buffer.x1) - i64::from(sequences.x1)).abs() >= 8
        || buffer.y2 >= sequences.y1
        || matrix.x2 >= sequences.x1
        || (i64::from(matrix.y1) - i64::from(sequences.y1)).abs() >= 30
    {
        return None;
    }

    let split_x = sequences.x1 + BASE_SEQUENCE_TEMPLATE_WIDTH;
    Some(ScreenBounds {
        code_matrix: matrix,
        buffer_box: buffer,
        sequences: BoundsRect {
            x1: sequences.x1,
            y1: sequences.y1,
            x2: split_x,
            y2: sequences.y2,
        },
        daemons: BoundsRect {
            x1: split_x,
            y1: sequences.y1,
            x2: sequences.x2,
            y2: sequences.y2,
        },
    })
}

/// Fallback screen-bounds parser using localized title templates.
pub fn parse_title_bounds(
    config: &Config,
    img: &RgbImage,
    templates: &TemplateBank,
) -> Result<ScreenBounds, CpahError> {
    let titles = templates.titles()?;

    let breach_tmpl = titles.get(&Title::Breach).ok_or_else(|| {
        CpahError::ScreenshotParseFailed("Missing breach title template".to_string())
    })?;
    let (confidence, breach_loc) = match_template_ccoeff_normed(img, breach_tmpl).max_loc();
    if confidence < config.core_detection_threshold {
        return Err(CpahError::ScreenshotParseFailed(format!(
            "Confidence for the breach title (core) match is below threshold: \
             {confidence:.3} < {}",
            config.core_detection_threshold
        )));
    }
    let code_matrix_x_top = breach_loc.0;

    let buffer_tmpl = titles.get(&Title::Buffer).ok_or_else(|| {
        CpahError::ScreenshotParseFailed("Missing buffer title template".to_string())
    })?;
    let (confidence, buffer_loc) = match_template_ccoeff_normed(img, buffer_tmpl).max_loc();
    if confidence < config.core_detection_threshold {
        return Err(CpahError::ScreenshotParseFailed(format!(
            "Confidence for the buffer title (core) match is below threshold: \
             {confidence:.3} < {}",
            config.core_detection_threshold
        )));
    }
    let code_matrix_x_bottom = buffer_loc.0;
    let sequences_x_top = buffer_loc.0;
    let buffer_x_top = buffer_loc.0;
    let buffer_y_top = buffer_loc.1 + buffer_tmpl.height;

    let seq_tmpl = titles.get(&Title::Sequences).ok_or_else(|| {
        CpahError::ScreenshotParseFailed("Missing sequences title template".to_string())
    })?;
    let (confidence, seq_loc) = match_template_ccoeff_normed(img, seq_tmpl).max_loc();
    if confidence < config.core_detection_threshold {
        return Err(CpahError::ScreenshotParseFailed(format!(
            "Confidence for the sequence title (core) match is below threshold: \
             {confidence:.3} < {}",
            config.core_detection_threshold
        )));
    }
    let buffer_y_bottom = seq_loc.1;
    let code_matrix_y_top = seq_loc.1 + seq_tmpl.height;
    let sequences_y_top = code_matrix_y_top;
    let daemons_y_top = code_matrix_y_top;
    let daemons_x_top = seq_loc.0 + BASE_SEQUENCE_TEMPLATE_WIDTH;
    let sequences_x_bottom = daemons_x_top;

    let bottom_cutoff = code_matrix_y_top + ((ANALYSIS_IMAGE_SIZE.1 as f64) * 0.5) as u32;
    let right_cutoff = ((ANALYSIS_IMAGE_SIZE.0 as f64) * 0.9) as u32;

    Ok(ScreenBounds {
        code_matrix: BoundsRect {
            x1: code_matrix_x_top,
            y1: code_matrix_y_top,
            x2: code_matrix_x_bottom,
            y2: bottom_cutoff,
        },
        buffer_box: BoundsRect {
            x1: buffer_x_top,
            y1: buffer_y_top,
            x2: right_cutoff,
            y2: buffer_y_bottom,
        },
        sequences: BoundsRect {
            x1: sequences_x_top,
            y1: sequences_y_top,
            x2: sequences_x_bottom,
            y2: bottom_cutoff,
        },
        daemons: BoundsRect {
            x1: daemons_x_top,
            y1: daemons_y_top,
            x2: right_cutoff,
            y2: bottom_cutoff,
        },
    })
}

/// Finds key regions of the breach protocol screen (panel outlines first, title templates fallback).
pub fn parse_screen_bounds(
    config: &Config,
    img: &RgbImage,
    templates: &TemplateBank,
) -> Result<ScreenBounds, CpahError> {
    if let Some(bounds) = parse_panel_bounds(img) {
        log::debug!("Using panel outlines to locate the breach protocol screen");
        return Ok(bounds);
    }
    parse_title_bounds(config, img, templates)
}

fn crop_bounds(img: &RgbImage, rect: BoundsRect) -> RgbImage {
    let x1 = rect.x1.min(img.width());
    let y1 = rect.y1.min(img.height());
    let x2 = rect.x2.min(img.width());
    let y2 = rect.y2.min(img.height());
    if x2 <= x1 || y2 <= y1 {
        return RgbImage::new(0, 0);
    }
    crop_imm(img, x1, y1, x2 - x1, y2 - y1).to_image()
}

/// Parses the code matrix grid from the normalized screenshot.
pub fn parse_matrix_data(
    config: &Config,
    img: &RgbImage,
    bounds: &ScreenBounds,
    templates: &TemplateBank,
) -> Result<Vec<Vec<u8>>, CpahError> {
    let crop = crop_bounds(img, bounds.code_matrix);
    let codes = templates.codes()?;

    let mut x_max = 0u32;
    let mut y_max = 0u32;
    let mut x_min = 9999u32;
    let mut y_min = 9999u32;
    let mut all_code_points: [Vec<(u32, u32)>; 6] = Default::default();

    for (index, tmpl) in codes.iter().enumerate() {
        let match_map = match_template_ccoeff_normed(&crop, tmpl);
        let points = match_map.points_above(config.matrix_code_detection_threshold);
        for &(x, y) in &points {
            x_max = x_max.max(x);
            x_min = x_min.min(x);
            y_max = y_max.max(y);
            y_min = y_min.min(y);
        }
        all_code_points[index] = points;
    }

    log::debug!("Matrix parsing found min/max: ({x_min}, {y_min}) / ({x_max}, {y_max})");

    let matrix_size = py_round_isize((x_max as f64 - x_min as f64) / CV_MATRIX_GAP_SIZE) + 1;
    let matrix_size_y = py_round_isize((y_max as f64 - y_min as f64) / CV_MATRIX_GAP_SIZE) + 1;

    if matrix_size < 0 || !VALID_MATRIX_SIZES.contains(&(matrix_size as usize)) {
        return Err(CpahError::MatrixParseFailed(format!(
            "Detected matrix size is invalid ({matrix_size})."
        )));
    }
    if matrix_size != matrix_size_y {
        return Err(CpahError::MatrixParseFailed(format!(
            "Detected matrix size is not a square ({matrix_size}x{matrix_size_y})."
        )));
    }

    let size = matrix_size as usize;
    let mut data = vec![vec![-1i8; size]; size];

    for (code_index, points) in all_code_points.iter().enumerate() {
        for &(x, y) in points {
            let col = py_round_isize((x as f64 - x_min as f64) / CV_MATRIX_GAP_SIZE);
            let row = py_round_isize((y as f64 - y_min as f64) / CV_MATRIX_GAP_SIZE);
            if row >= 0 && (row as usize) < size && col >= 0 && (col as usize) < size {
                data[row as usize][col as usize] = code_index as i8;
            }
        }
    }

    for row in &data {
        for &cell in row {
            if cell == -1 {
                return Err(CpahError::MatrixParseFailed(
                    "Matrix code detection could not detect all codes.".to_string(),
                ));
            }
        }
    }

    Ok(data
        .into_iter()
        .map(|row| row.into_iter().map(|c| c as u8).collect())
        .collect())
}

/// Parses the buffer slot count from the normalized screenshot.
pub fn parse_buffer_size_data(
    config: &Config,
    img: &RgbImage,
    bounds: &ScreenBounds,
    templates: &TemplateBank,
) -> Result<usize, CpahError> {
    if config.buffer_size_override > 0 {
        log::info!(
            "Buffer size override from config: {}",
            config.buffer_size_override
        );
        return Ok(config.buffer_size_override);
    }

    let crop = crop_bounds(img, bounds.buffer_box);
    let match_map = match_template_ccoeff_normed(&crop, templates.buffer_box());
    let points = match_map.points_above(config.buffer_box_detection_threshold);

    let mut x_max = 0u32;
    let mut x_min = 9999u32;
    for &(x, _y) in &points {
        x_min = x_min.min(x);
        x_max = x_max.max(x);
    }

    log::debug!("Buffer box parsing found x min/max: {x_min} / {x_max}");

    if x_min > BUFFER_MIN_X_THRESHOLD {
        log::error!(
            "Buffer box start position is past the start threshold \
             ({x_min} > {BUFFER_MIN_X_THRESHOLD})"
        );
        return Err(CpahError::BufferParseFailed(
            "Buffer box detection is misaligned.".to_string(),
        ));
    }

    let buffer_size = py_round_isize((x_max as f64 - x_min as f64) / CV_BUFFER_BOX_GAP_SIZE) + 1;
    log::debug!("Buffer box parsing found buffer size: {buffer_size}");

    if buffer_size <= 0 || (buffer_size as usize) > BUFFER_COUNT_THRESHOLD {
        return Err(CpahError::BufferParseFailed(format!(
            "Invalid buffer size detected ({buffer_size})."
        )));
    }

    Ok(buffer_size as usize)
}

/// Parses the sequences and daemon rewards from the normalized screenshot.
pub fn parse_daemons_data(
    config: &Config,
    img: &RgbImage,
    bounds: &ScreenBounds,
    templates: &TemplateBank,
) -> Result<(Vec<Vec<u8>>, Vec<Option<Daemon>>, Vec<String>), CpahError> {
    let daemons_gap_size = templates.daemons_gap_size()?;
    let small_codes = templates.small_codes()?;
    let seq_crop = crop_bounds(img, bounds.sequences);

    let mut y_max = 0u32;
    let mut x_min = 9999u32;
    let mut y_min = 9999u32;
    let mut all_sequence_points: [Vec<(u32, u32)>; 6] = Default::default();

    for (index, tmpl) in small_codes.iter().enumerate() {
        let match_map = match_template_ccoeff_normed(&seq_crop, tmpl);
        let points = match_map.points_above(config.sequence_code_detection_threshold);
        for &(x, y) in &points {
            x_min = x_min.min(x);
            y_max = y_max.max(y);
            y_min = y_min.min(y);
        }
        all_sequence_points[index] = points;
    }

    log::debug!("Sequence parsing found min/max: ({x_min}, {y_min}) / ({y_max})");

    if x_min == 9999 {
        return Err(CpahError::SequenceParseFailed(
            "No sequence codes detected.".to_string(),
        ));
    }

    let sequences_size =
        (py_round_isize((y_max as f64 - y_min as f64) / daemons_gap_size) + 1).max(0) as usize;
    let mut data: Vec<Vec<i8>> = vec![Vec::new(); sequences_size];

    for (code_index, points) in all_sequence_points.iter().enumerate() {
        for &(x, y) in points {
            let seq_idx = py_round_isize((y as f64 - y_min as f64) / daemons_gap_size);
            let code_pos = py_round_isize((x as f64 - x_min as f64) / CV_SEQUENCES_X_GAP_SIZE);
            if seq_idx < 0 || (seq_idx as usize) >= sequences_size || code_pos < 0 {
                continue;
            }
            let seq = &mut data[seq_idx as usize];
            let pos = code_pos as usize;
            if pos >= seq.len() {
                seq.resize(pos + 1, -1);
            }
            seq[pos] = code_index as i8;
        }
    }

    for (seq_idx, seq) in data.iter().enumerate() {
        if seq.is_empty() {
            return Err(CpahError::SequenceParseFailed(format!(
                "Sequence {} is empty.",
                seq_idx + 1
            )));
        }
        if seq.len() > SEQUENCE_PATH_MAX_SIZE {
            return Err(CpahError::SequenceParseFailed(format!(
                "Sequence {} read to be too long ({}).",
                seq_idx + 1,
                seq.len()
            )));
        }
        if seq.contains(&-1) {
            return Err(CpahError::SequenceParseFailed(format!(
                "Sequence {} could not be parsed correctly.",
                seq_idx + 1
            )));
        }
    }

    let sequences: Vec<Vec<u8>> = data
        .into_iter()
        .map(|row| row.into_iter().map(|c| c as u8).collect())
        .collect();

    let daemon_crop = crop_bounds(img, bounds.daemons);
    let daemons_map = templates.daemons()?;
    let daemon_names_map = templates.daemon_names()?;

    let mut daemons: Vec<Option<Daemon>> = vec![None; sequences_size];
    let mut daemon_names: Vec<String> = vec!["UNKNOWN".to_string(); sequences_size];

    for daemon_enum in Daemon::ALL {
        let Some(tmpl) = daemons_map.get(&daemon_enum) else {
            continue;
        };
        let (confidence, location) = match_template_ccoeff_normed(&daemon_crop, tmpl).max_loc();
        if confidence >= config.daemon_detection_threshold {
            let daemon_idx =
                py_round_isize((location.1 as f64 - y_min as f64) / daemons_gap_size);
            if daemon_idx < 0 || (daemon_idx as usize) >= sequences_size {
                continue;
            }
            let idx = daemon_idx as usize;
            daemons[idx] = Some(daemon_enum);
            daemon_names[idx] = daemon_names_map
                .get(&daemon_enum)
                .cloned()
                .unwrap_or_else(|| "UNKNOWN".to_string());
            if daemons.iter().all(|d| d.is_some()) {
                break;
            }
        }
    }

    Ok((sequences, daemons, daemon_names))
}

/// Runs the full CV pipeline on a raw screenshot and returns `AnalysisData`.
pub fn analyze_screenshot(
    config: &Config,
    raw_img: RgbImage,
    templates: &TemplateBank,
) -> Result<AnalysisData, CpahError> {
    let screenshot = normalize_screenshot(raw_img)?;
    let screen_bounds = parse_screen_bounds(config, &screenshot, templates)?;
    let data = parse_matrix_data(config, &screenshot, &screen_bounds, templates)?;
    let buffer_size = parse_buffer_size_data(config, &screenshot, &screen_bounds, templates)?;
    let (sequences, daemons, daemon_names) =
        parse_daemons_data(config, &screenshot, &screen_bounds, templates)?;
    let matrix_size = data.len();

    Ok(AnalysisData {
        breach_protocol_data: BreachProtocolData {
            data,
            matrix_size,
            buffer_size,
            sequences,
            daemons,
            daemon_names,
        },
        screen_bounds,
        screenshot,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_matches_spatial_on_synthetic_image() {
        let mut img = RgbImage::new(64, 48);
        for y in 0..48 {
            for x in 0..64 {
                img.put_pixel(
                    x,
                    y,
                    Rgb([
                        ((x * 17 + y * 31) % 256) as u8,
                        ((x * 7 + y * 53) % 256) as u8,
                        ((x * 41 + y * 13) % 256) as u8,
                    ]),
                );
            }
        }
        let patch = crop_imm(&img, 19, 11, 15, 12).to_image();
        let mut zero_mean = Vec::with_capacity(15 * 12 * 3);
        let mut sums = [0.0f64; 3];
        for px in patch.as_raw().chunks_exact(3) {
            sums[0] += f64::from(px[0]);
            sums[1] += f64::from(px[1]);
            sums[2] += f64::from(px[2]);
        }
        let n = (15 * 12) as f64;
        let means = [sums[0] / n, sums[1] / n, sums[2] / n];
        let mut sq = 0.0f64;
        for px in patch.as_raw().chunks_exact(3) {
            for c in 0..3 {
                let d = f64::from(px[c]) - means[c];
                sq += d * d;
                zero_mean.push(d as f32);
            }
        }
        let tmpl = PreparedTemplate {
            width: 15,
            height: 12,
            zero_mean_rgb: zero_mean,
            norm: sq.sqrt(),
        };

        let spatial_map = match_template_ccoeff_normed(&img, &tmpl);
        let (val, loc) = spatial_map.max_loc();
        assert_eq!(loc, (19, 11));
        assert!((val - 1.0).abs() < 1e-6);

        let fft_nums = correlate_fft_rgb(img.as_raw(), 64, 48, &tmpl);
        // Check FFT numerator at (19, 11) matches spatial numerator (tmpl.norm^2) within f32 template precision
        assert!((fft_nums[11 * 64 + 19] - sq).abs() / sq < 1e-6);
    }

    #[test]
    fn opencv_yellow_hsv_inrange_check() {
        // BGR (0, 255, 255) == RGB (255, 255, 0) -> OpenCV HSV (30, 255, 255), inside (15..=45, 80..=255, 100..=255)
        assert!(is_yellow_panel_pixel(255, 255, 0));
        // Pure red RGB (255, 0, 0) -> H=0 (outside 15..=45)
        assert!(!is_yellow_panel_pixel(255, 0, 0));
        // Dark yellow RGB (80, 80, 0) -> V=80 < 100
        assert!(!is_yellow_panel_pixel(80, 80, 0));
        // Low saturation RGB (200, 200, 170) -> S=38 < 80
        assert!(!is_yellow_panel_pixel(200, 200, 170));
        // CP2077 lime-yellow border approx RGB (208, 236, 88) -> H ~ 36, S ~ 160, V = 236
        assert!(is_yellow_panel_pixel(208, 236, 88));
    }
}
