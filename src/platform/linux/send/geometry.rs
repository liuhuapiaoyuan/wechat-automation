//! AT-SPI 逻辑坐标 → X11 屏幕坐标。
//!
//! 只有当 AT-SPI 主 frame 的 extents 与当前 X11 窗口几何在缩放和原点上同时吻合，
//! 才允许把可访问性控件的中心换算成鼠标点击位置。任何漂移都安全中止，绝不盲点。

use crate::platform::linux::atspi::Rect;
use crate::platform::linux::x11::WindowInfo;

#[derive(Clone, Copy, Debug)]
pub struct GeometryMap {
    frame: Rect,
    win_x: i32,
    win_y: i32,
    win_w: u32,
    win_h: u32,
    sx: f64,
    sy: f64,
}

impl GeometryMap {
    pub fn fit(win: &WindowInfo, frame: Rect) -> Result<Self, String> {
        if frame.width <= 0 || frame.height <= 0 {
            return Err(format!(
                "GEOMETRY_MISMATCH: AT-SPI 主窗口尺寸无效 ({}x{})",
                frame.width, frame.height
            ));
        }
        if win.width == 0 || win.height == 0 {
            return Err(format!(
                "GEOMETRY_MISMATCH: X11 主窗口尺寸无效 ({}x{})",
                win.width, win.height
            ));
        }
        let sx = win.width as f64 / frame.width as f64;
        let sy = win.height as f64 / frame.height as f64;
        if !sx.is_finite() || !sy.is_finite() || sx <= 0.0 || sy <= 0.0 {
            return Err("GEOMETRY_MISMATCH: 缩放比例无效".to_string());
        }
        let scale_err = (sx - sy).abs() * frame.width.max(frame.height) as f64;
        if scale_err > 2.0 {
            return Err(format!(
                "GEOMETRY_MISMATCH: AT-SPI 与 X11 缩放不一致 sx={:.4} sy={:.4} frame={}x{} window={}x{}",
                sx, sy, frame.width, frame.height, win.width, win.height
            ));
        }
        let ox = (frame.x as f64 * sx - win.x as f64).abs();
        let oy = (frame.y as f64 * sy - win.y as f64).abs();
        if ox > 2.0 || oy > 2.0 {
            return Err(format!(
                "GEOMETRY_MISMATCH: AT-SPI 与 X11 窗口原点不一致 dx={:.1} dy={:.1} frame=({}, {}) window=({}, {}) scale=({:.4}, {:.4})",
                ox, oy, frame.x, frame.y, win.x, win.y, sx, sy
            ));
        }
        Ok(Self {
            frame,
            win_x: win.x,
            win_y: win.y,
            win_w: win.width,
            win_h: win.height,
            sx,
            sy,
        })
    }

    /// 把 AT-SPI 屏幕坐标中的点换算到 X11 屏幕坐标；落点不在 X11 窗口内返回 None。
    pub fn screen_point(&self, x: i32, y: i32) -> Option<(i32, i32)> {
        let sx = self.win_x as f64 + (x as f64 - self.frame.x as f64) * self.sx;
        let sy = self.win_y as f64 + (y as f64 - self.frame.y as f64) * self.sy;
        if !sx.is_finite() || !sy.is_finite() {
            return None;
        }
        let px = sx.round() as i64;
        let py = sy.round() as i64;
        let left = self.win_x as i64;
        let top = self.win_y as i64;
        if px < left || py < top || px >= left + self.win_w as i64 || py >= top + self.win_h as i64
        {
            return None;
        }
        Some((px as i32, py as i32))
    }

    pub fn rect_center(&self, rect: Rect) -> Option<(i32, i32)> {
        if rect.width <= 0 || rect.height <= 0 {
            return None;
        }
        let cx = rect.x + rect.width / 2;
        let cy = rect.y + rect.height / 2;
        self.screen_point(cx, cy)
    }

    pub fn scale(&self) -> (f64, f64) {
        (self.sx, self.sy)
    }
    pub fn frame(&self) -> Rect {
        self.frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(x: i32, y: i32, width: u32, height: u32) -> WindowInfo {
        WindowInfo {
            id: 7,
            pid: 42,
            title: "微信".to_string(),
            x,
            y,
            width,
            height,
            visible: true,
            override_redirect: false,
        }
    }

    fn rect(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn fits_and_maps_at_unit_scale() {
        let frame = rect(100, 50, 800, 600);
        let map = GeometryMap::fit(&win(100, 50, 800, 600), frame).expect("should fit");
        assert_eq!(map.rect_center(rect(120, 80, 100, 30)), Some((170, 95)));
        assert_eq!(map.screen_point(100, 50), Some((100, 50)));
        assert_eq!(map.screen_point(99, 50), None);
        assert_eq!(map.screen_point(900, 650), None);
    }

    #[test]
    fn maps_at_125_and_150_percent_scale() {
        let frame = rect(100, 80, 800, 600);
        let map125 = GeometryMap::fit(&win(125, 100, 1000, 750), frame).expect("1.25x should fit");
        assert_eq!(map125.screen_point(200, 180), Some((250, 225)));
        assert_eq!(map125.rect_center(rect(180, 140, 80, 40)), Some((275, 200)));
        let map150 = GeometryMap::fit(&win(150, 120, 1200, 900), frame).expect("1.5x should fit");
        assert_eq!(map150.screen_point(300, 280), Some((450, 420)));
    }

    #[test]
    fn rejects_scale_drift_or_origin_drift() {
        let frame = rect(100, 80, 800, 600);
        assert!(GeometryMap::fit(&win(125, 100, 1000, 700), frame).is_err());
        assert!(GeometryMap::fit(&win(130, 100, 1000, 750), frame).is_err());
        assert!(GeometryMap::fit(&win(0, 0, 800, 600), frame).is_err());
    }

    #[test]
    fn rejects_degenerate_rectangles() {
        assert!(GeometryMap::fit(&win(0, 0, 800, 600), rect(0, 0, 0, 600)).is_err());
        assert!(GeometryMap::fit(&win(0, 0, 0, 600), rect(0, 0, 800, 600)).is_err());
    }
}
