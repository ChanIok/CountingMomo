#![allow(dead_code)]

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn from_box(bounds: [i32; 4]) -> Self {
        Self {
            x: bounds[0],
            y: bounds[1],
            width: bounds[2] - bounds[0],
            height: bounds[3] - bounds[1],
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MinMaxLoc {
    pub min_val: f64,
    pub max_val: f64,
    pub min_loc: Point,
    pub max_loc: Point,
}

#[derive(Debug, Clone, Default)]
pub struct BgrImage {
    width: usize,
    height: usize,
    data: Vec<u8>,
}

impl BgrImage {
    pub fn from_raw(width: usize, height: usize, data: Vec<u8>) -> Self {
        assert_eq!(data.len(), width * height * 3);
        Self {
            width,
            height,
            data,
        }
    }

    pub fn from_bgra_pitched(width: usize, height: usize, src: &[u8], row_pitch: usize) -> Self {
        let mut data = vec![0u8; width * height * 3];
        for y in 0..height {
            let src_row = &src[y * row_pitch..y * row_pitch + width * 4];
            let dst_row = &mut data[y * width * 3..(y + 1) * width * 3];
            for (s, d) in src_row
                .as_chunks::<4>()
                .0
                .iter()
                .zip(dst_row.as_chunks_mut::<3>().0.iter_mut())
            {
                d[0] = s[0];
                d[1] = s[1];
                d[2] = s[2];
            }
        }
        Self {
            width,
            height,
            data,
        }
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0 || self.data.is_empty()
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.data
    }

    pub fn crop(&self, rect: Rect) -> Self {
        assert!(rect.x >= 0 && rect.y >= 0 && rect.width >= 0 && rect.height >= 0);
        let x0 = rect.x as usize;
        let y0 = rect.y as usize;
        let w = rect.width as usize;
        let h = rect.height as usize;
        assert!(x0 + w <= self.width && y0 + h <= self.height);

        let mut data = vec![0u8; w * h * 3];
        let row_bytes = w * 3;
        for row in 0..h {
            let src_start = ((y0 + row) * self.width + x0) * 3;
            let dst_start = row * row_bytes;
            data[dst_start..dst_start + row_bytes]
                .copy_from_slice(&self.data[src_start..src_start + row_bytes]);
        }
        Self {
            width: w,
            height: h,
            data,
        }
    }

    pub fn fill_rect(&mut self, rect: Rect, bgr: [u8; 3]) {
        assert!(rect.x >= 0 && rect.y >= 0 && rect.width >= 0 && rect.height >= 0);
        let x0 = rect.x as usize;
        let y0 = rect.y as usize;
        let w = rect.width as usize;
        let h = rect.height as usize;
        assert!(x0 + w <= self.width && y0 + h <= self.height);

        for row in y0..y0 + h {
            let start = (row * self.width + x0) * 3;
            for pixel in self.data[start..start + w * 3].as_chunks_mut::<3>().0 {
                pixel.copy_from_slice(&bgr);
            }
        }
    }

    /// Matches OpenCV `COLOR_BGR2GRAY` fixed-point BT.601 conversion.
    pub fn to_gray(&self) -> GrayImage {
        let mut out = vec![0u8; self.width * self.height];
        for (src, dst) in self.data.as_chunks::<3>().0.iter().zip(out.iter_mut()) {
            let b = src[0] as u32;
            let g = src[1] as u32;
            let r = src[2] as u32;
            *dst = ((b * 1868 + g * 9617 + r * 4899 + 8192) >> 14) as u8;
        }
        GrayImage::from_raw(self.width, self.height, out)
    }

    /// Mean of all three BGR channels averaged together along one row inside `rect`.
    pub fn row_mean_bgr_avg(&self, rect: Rect, rel_y: usize) -> f64 {
        let x0 = rect.x as usize;
        let y = rect.y as usize + rel_y;
        let w = rect.width as usize;
        let start = (y * self.width + x0) * 3;
        let slice = &self.data[start..start + w * 3];
        let mut sum = 0u64;
        for &byte in slice {
            sum += byte as u64;
        }
        sum as f64 / (w * 3) as f64
    }
}

#[derive(Debug, Clone, Default)]
pub struct GrayImage {
    width: usize,
    height: usize,
    data: Vec<u8>,
}

impl GrayImage {
    pub fn from_raw(width: usize, height: usize, data: Vec<u8>) -> Self {
        assert_eq!(data.len(), width * height);
        Self {
            width,
            height,
            data,
        }
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0 || self.data.is_empty()
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.data
    }

    pub fn row(&self, y: usize) -> &[u8] {
        let start = y * self.width;
        &self.data[start..start + self.width]
    }

    pub fn crop(&self, rect: Rect) -> Self {
        assert!(rect.x >= 0 && rect.y >= 0 && rect.width >= 0 && rect.height >= 0);
        let x0 = rect.x as usize;
        let y0 = rect.y as usize;
        let w = rect.width as usize;
        let h = rect.height as usize;
        assert!(x0 + w <= self.width && y0 + h <= self.height);

        let mut data = vec![0u8; w * h];
        for row in 0..h {
            let src_start = (y0 + row) * self.width + x0;
            let dst_start = row * w;
            data[dst_start..dst_start + w].copy_from_slice(&self.data[src_start..src_start + w]);
        }
        Self {
            width: w,
            height: h,
            data,
        }
    }

    pub fn sample_f32(&self, rect: Rect) -> Vec<f32> {
        let x0 = rect.x as usize;
        let y0 = rect.y as usize;
        let w = rect.width as usize;
        let h = rect.height as usize;
        let mut pixels = Vec::with_capacity(w * h);
        for row in y0..y0 + h {
            let start = row * self.width + x0;
            for &v in &self.data[start..start + w] {
                pixels.push(v as f32);
            }
        }
        pixels
    }

    pub fn to_f32(&self) -> FloatImage {
        let data = self.data.iter().map(|&v| v as f32).collect();
        FloatImage::from_raw(self.width, self.height, data)
    }

    /// Population mean and standard deviation (matches `cv::meanStdDev`).
    pub fn mean_std_dev(&self) -> (f64, f64) {
        if self.data.is_empty() {
            return (0.0, 0.0);
        }
        let n = self.data.len() as f64;
        let mut sum = 0u64;
        let mut sq_sum = 0u64;
        for &v in &self.data {
            let x = v as u64;
            sum += x;
            sq_sum += x * x;
        }
        let mean = sum as f64 / n;
        let variance = (sq_sum as f64 / n - mean * mean).max(0.0);
        (mean, variance.sqrt())
    }
}

#[derive(Debug, Clone, Default)]
pub struct FloatImage {
    width: usize,
    height: usize,
    data: Vec<f32>,
}

impl FloatImage {
    pub fn new(width: usize, height: usize, value: f32) -> Self {
        Self {
            width,
            height,
            data: vec![value; width * height],
        }
    }

    pub fn from_raw(width: usize, height: usize, data: Vec<f32>) -> Self {
        assert_eq!(data.len(), width * height);
        Self {
            width,
            height,
            data,
        }
    }

    pub fn width(&self) -> usize {
        self.width
    }

    pub fn height(&self) -> usize {
        self.height
    }

    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0 || self.data.is_empty()
    }

    pub fn as_slice(&self) -> &[f32] {
        &self.data
    }

    pub fn as_mut_slice(&mut self) -> &mut [f32] {
        &mut self.data
    }

    pub fn get(&self, x: usize, y: usize) -> f32 {
        self.data[y * self.width + x]
    }

    pub fn set(&mut self, x: usize, y: usize, value: f32) {
        self.data[y * self.width + x] = value;
    }

    pub fn row(&self, y: usize) -> &[f32] {
        let start = y * self.width;
        &self.data[start..start + self.width]
    }

    pub fn row_mut(&mut self, y: usize) -> &mut [f32] {
        let start = y * self.width;
        &mut self.data[start..start + self.width]
    }

    pub fn fill_rect(&mut self, rect: Rect, value: f32) {
        let x0 = rect.x as usize;
        let y0 = rect.y as usize;
        let w = rect.width as usize;
        let h = rect.height as usize;
        for row in y0..y0 + h {
            let start = row * self.width + x0;
            self.data[start..start + w].fill(value);
        }
    }

    pub fn l2_norm(&self) -> f64 {
        let sum: f64 = self.data.iter().map(|&v| (v as f64) * (v as f64)).sum();
        sum.sqrt()
    }

    pub fn min_max_loc(&self) -> MinMaxLoc {
        let mut min_val = f64::INFINITY;
        let mut max_val = f64::NEG_INFINITY;
        let mut min_loc = Point::default();
        let mut max_loc = Point::default();

        for y in 0..self.height {
            let row = self.row(y);
            for (x, &v) in row.iter().enumerate() {
                let val = v as f64;
                if val < min_val {
                    min_val = val;
                    min_loc = Point::new(x as i32, y as i32);
                }
                if val > max_val {
                    max_val = val;
                    max_loc = Point::new(x as i32, y as i32);
                }
            }
        }

        MinMaxLoc {
            min_val,
            max_val,
            min_loc,
            max_loc,
        }
    }

    /// Average down each column within `rect` (OpenCV `cv::reduce(..., dim=0, REDUCE_AVG)`).
    pub fn reduce_avg_cols(&self, rect: Rect) -> Vec<f32> {
        let x0 = rect.x as usize;
        let y0 = rect.y as usize;
        let w = rect.width as usize;
        let h = rect.height as usize;
        let mut sums = vec![0.0f64; w];
        for y in y0..y0 + h {
            let row = &self.row(y)[x0..x0 + w];
            for (acc, &v) in sums.iter_mut().zip(row.iter()) {
                *acc += v as f64;
            }
        }
        let inv = 1.0 / h as f64;
        sums.into_iter().map(|s| (s * inv) as f32).collect()
    }

    /// Average across each row within `rect` (OpenCV `cv::reduce(..., dim=1, REDUCE_AVG)`).
    pub fn reduce_avg_rows(&self, rect: Rect) -> Vec<f32> {
        let x0 = rect.x as usize;
        let y0 = rect.y as usize;
        let w = rect.width as usize;
        let h = rect.height as usize;
        let inv = 1.0 / w as f64;
        let mut out = Vec::with_capacity(h);
        for y in y0..y0 + h {
            let sum: f64 = self.row(y)[x0..x0 + w].iter().map(|&v| v as f64).sum();
            out.push((sum * inv) as f32);
        }
        out
    }
}
