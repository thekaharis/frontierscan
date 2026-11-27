//! Monotone cubic (Fritsch–Carlson) interpolation for the gradation curves.
//! Monotone splines never overshoot, so a curve can't accidentally invert tones.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Curve {
    /// Control points in 0..1, sorted by x. Always contains at least two points.
    pub points: Vec<(f32, f32)>,
}

impl Default for Curve {
    fn default() -> Self {
        Self { points: vec![(0.0, 0.0), (1.0, 1.0)] }
    }
}

impl Curve {
    pub fn is_identity(&self) -> bool {
        self.points.iter().all(|(x, y)| (x - y).abs() < 1e-4)
    }

    pub fn sort(&mut self) {
        self.points.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    }

    /// Bake the curve into a lookup table of `n` samples over 0..1.
    pub fn bake(&self, n: usize) -> Vec<f32> {
        let mut pts = self.points.clone();
        pts.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        pts.dedup_by(|a, b| (a.0 - b.0).abs() < 1e-5);
        if pts.len() < 2 {
            return (0..n).map(|i| i as f32 / (n - 1) as f32).collect();
        }
        let k = pts.len();
        let xs: Vec<f32> = pts.iter().map(|p| p.0).collect();
        let ys: Vec<f32> = pts.iter().map(|p| p.1).collect();
        let mut d = vec![0f32; k - 1];
        for i in 0..k - 1 {
            d[i] = (ys[i + 1] - ys[i]) / (xs[i + 1] - xs[i]).max(1e-6);
        }
        let mut m = vec![0f32; k];
        m[0] = d[0];
        m[k - 1] = d[k - 2];
        for i in 1..k - 1 {
            m[i] = if d[i - 1] * d[i] <= 0.0 { 0.0 } else { (d[i - 1] + d[i]) * 0.5 };
        }
        for i in 0..k - 1 {
            if d[i].abs() < 1e-9 {
                m[i] = 0.0;
                m[i + 1] = 0.0;
            } else {
                let a = m[i] / d[i];
                let b = m[i + 1] / d[i];
                let s = a * a + b * b;
                if s > 9.0 {
                    let t = 3.0 / s.sqrt();
                    m[i] = t * a * d[i];
                    m[i + 1] = t * b * d[i];
                }
            }
        }
        (0..n)
            .map(|j| {
                let x = j as f32 / (n - 1) as f32;
                if x <= xs[0] {
                    return ys[0];
                }
                if x >= xs[k - 1] {
                    return ys[k - 1];
                }
                let mut i = 0;
                while i < k - 2 && x > xs[i + 1] {
                    i += 1;
                }
                let h = xs[i + 1] - xs[i];
                let t = (x - xs[i]) / h;
                let t2 = t * t;
                let t3 = t2 * t;
                let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
                let h10 = t3 - 2.0 * t2 + t;
                let h01 = -2.0 * t3 + 3.0 * t2;
                let h11 = t3 - t2;
                (h00 * ys[i] + h10 * h * m[i] + h01 * ys[i + 1] + h11 * h * m[i + 1]).clamp(0.0, 1.0)
            })
            .collect()
    }
}
