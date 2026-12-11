use windows::Win32::Foundation::POINT;

/// Reference-space coordinate mapping scaled uniformly to the shorter axis (1920x1080 base).
#[derive(Debug, Clone, Copy)]
pub struct UiTransform {
    pub width: i32,
    pub height: i32,
    pub scale: f64,
    pub design_w: f64,
    pub design_h: f64,
    pub center_dx: f64,
    pub center_dy: f64,
}

impl UiTransform {
    pub fn new(width: i32, height: i32) -> Self {
        let w = width.max(1) as f64;
        let h = height.max(1) as f64;
        let scale = (w / 1920.0).min(h / 1080.0);
        let design_w = w / scale;
        let design_h = h / scale;
        Self {
            width,
            height,
            scale,
            design_w,
            design_h,
            center_dx: (design_w - 1920.0) * 0.5,
            center_dy: (design_h - 1080.0) * 0.5,
        }
    }

    pub fn px(&self, dx: f64) -> f64 {
        dx * self.scale
    }

    pub fn py(&self, dy: f64) -> f64 {
        dy * self.scale
    }

    pub fn point(&self, dx: f64, dy: f64) -> POINT {
        POINT {
            x: (dx * self.scale)
                .round()
                .clamp(0.0, (self.width - 1) as f64) as i32,
            y: (dy * self.scale)
                .round()
                .clamp(0.0, (self.height - 1) as f64) as i32,
        }
    }
}
