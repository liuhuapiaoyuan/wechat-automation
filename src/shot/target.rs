//! 窗口几何与参数解析：CLI（字符串）与 MCP（JSON）共用一套类型和校验。
//!
//! 两种坐标不要混：
//! - [`Frame`]：屏幕坐标矩形，来自窗口句柄；
//! - [`Region`]：窗口内坐标矩形，左上角是 (0, 0)，截图和 `point` 都用它。

use crate::json::Json;

/// 屏幕矩形（`left/top` 为屏幕像素坐标）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}

impl Frame {
    pub fn new(left: i32, top: i32, width: i32, height: i32) -> Frame {
        Frame {
            left,
            top,
            width,
            height,
        }
    }

    pub fn right(&self) -> i32 {
        self.left.saturating_add(self.width)
    }

    pub fn bottom(&self) -> i32 {
        self.top.saturating_add(self.height)
    }

    pub fn to_json(self) -> Json {
        Json::obj(vec![
            ("left", Json::Int(self.left as i64)),
            ("top", Json::Int(self.top as i64)),
            ("width", Json::Int(self.width as i64)),
            ("height", Json::Int(self.height as i64)),
        ])
    }
}

/// 窗口内矩形：截图区域与 `point` 都用这个坐标系。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Region {
    pub fn new(x: i32, y: i32, width: i32, height: i32) -> Region {
        Region {
            x,
            y,
            width,
            height,
        }
    }

    /// 整个窗口。
    pub fn full(frame: &Frame) -> Region {
        Region::new(0, 0, frame.width, frame.height)
    }

    /// 解析 `"x,y,width,height"`（CLI `--region`）。
    pub fn parse(text: &str) -> Result<Region, String> {
        let parts: Vec<&str> = text.split(',').map(|part| part.trim()).collect();
        if parts.len() != 4 {
            return Err(format!(
                "region 需要 \"x,y,width,height\" 四个整数，收到: {}",
                text
            ));
        }
        let mut values = [0i32; 4];
        for (index, part) in parts.iter().enumerate() {
            values[index] = part
                .parse::<i32>()
                .map_err(|_| format!("region 第 {} 个值不是整数: {}", index + 1, part))?;
        }
        let region = Region::new(values[0], values[1], values[2], values[3]);
        region.ensure_positive()?;
        Ok(region)
    }

    /// 解析 `{"x":..,"y":..,"width":..,"height":..}`（MCP `region` 参数）。
    pub fn from_json(value: &Json) -> Result<Region, String> {
        let field = |name: &str| value.get(name).and_then(|item| item.as_i64());
        match (field("x"), field("y"), field("width"), field("height")) {
            (Some(x), Some(y), Some(width), Some(height)) => {
                let region = Region::new(x as i32, y as i32, width as i32, height as i32);
                region.ensure_positive()?;
                Ok(region)
            }
            _ => Err("region 需要整数字段 x / y / width / height（窗口内像素）".to_string()),
        }
    }

    /// 校验区域非空，且完整落在窗口内。
    pub fn validate(&self, frame: &Frame) -> Result<(), String> {
        self.ensure_positive()?;
        if self.x < 0
            || self.y < 0
            || self.x.saturating_add(self.width) > frame.width
            || self.y.saturating_add(self.height) > frame.height
        {
            return Err(format!(
                "region ({}, {}, {}x{}) 超出窗口范围 {}x{}（窗口内坐标从左上角 0,0 开始）",
                self.x, self.y, self.width, self.height, frame.width, frame.height
            ));
        }
        Ok(())
    }

    pub fn to_frame(self, frame: &Frame) -> Frame {
        Frame::new(
            frame.left + self.x,
            frame.top + self.y,
            self.width,
            self.height,
        )
    }

    pub fn to_json(self) -> Json {
        Json::obj(vec![
            ("x", Json::Int(self.x as i64)),
            ("y", Json::Int(self.y as i64)),
            ("width", Json::Int(self.width as i64)),
            ("height", Json::Int(self.height as i64)),
        ])
    }

    fn ensure_positive(&self) -> Result<(), String> {
        if self.width <= 0 || self.height <= 0 {
            return Err(format!(
                "region 宽高必须大于 0（收到 {}x{}）",
                self.width, self.height
            ));
        }
        Ok(())
    }
}

/// 解析 `"x,y"`（CLI `--point`）。
pub fn parse_point(text: &str) -> Result<(i32, i32), String> {
    let parts: Vec<&str> = text.split(',').map(|part| part.trim()).collect();
    if parts.len() != 2 {
        return Err(format!("point 需要 \"x,y\" 两个整数，收到: {}", text));
    }
    let x = parts[0]
        .parse::<i32>()
        .map_err(|_| format!("point 的 x 不是整数: {}", parts[0]))?;
    let y = parts[1]
        .parse::<i32>()
        .map_err(|_| format!("point 的 y 不是整数: {}", parts[1]))?;
    Ok((x, y))
}

/// 解析 MCP 的 `point` 参数：对象 `{"x":..,"y":..}` 或字符串 `"x,y"`。
pub fn point_from_json(value: &Json) -> Result<(i32, i32), String> {
    match value {
        Json::Obj(_) => {
            let x = value.get("x").and_then(|item| item.as_i64());
            let y = value.get("y").and_then(|item| item.as_i64());
            match (x, y) {
                (Some(x), Some(y)) => Ok((x as i32, y as i32)),
                _ => Err("point 对象需要整数字段 x 与 y（窗口内像素，左上角为 0,0）".to_string()),
            }
        }
        Json::Str(text) => {
            parse_point(text).map_err(|error| format!("point 格式不对: 「{}」，{}", text, error))
        }
        _ => Err("point 应为 {\"x\":..,\"y\":..} 或 \"x,y\"".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> Json {
        Json::str_of(value)
    }

    #[test]
    fn parses_point_pairs() {
        assert_eq!(parse_point("12,34").expect("ok"), (12, 34));
        assert_eq!(parse_point(" 0 , 0 ").expect("ok"), (0, 0));
        assert_eq!(parse_point("-5,10").expect("ok"), (-5, 10));
        assert!(parse_point("12").is_err());
        assert!(parse_point("a,b").is_err());
        assert!(parse_point("1,2,3").is_err());
    }

    #[test]
    fn parses_point_json_forms() {
        let object = Json::obj(vec![("x", Json::Int(12)), ("y", Json::Int(34))]);
        assert_eq!(point_from_json(&object).expect("ok"), (12, 34));
        assert_eq!(point_from_json(&text("12,34")).expect("ok"), (12, 34));
        assert!(point_from_json(&text("12")).is_err());
        assert!(point_from_json(&Json::Bool(true)).is_err());
    }

    #[test]
    fn parses_region_quads() {
        assert_eq!(
            Region::parse("0,0,726,1083").expect("ok"),
            Region::new(0, 0, 726, 1083)
        );
        assert!(Region::parse("0,0,0,10").is_err());
        assert!(Region::parse("0,0,0").is_err());
        assert!(Region::parse("x,0,10,10").is_err());
    }

    #[test]
    fn region_must_fit_inside_window() {
        let frame = Frame::new(400, 148, 726, 1083);
        assert!(Region::full(&frame).validate(&frame).is_ok());
        assert!(Region::new(700, 1000, 26, 83).validate(&frame).is_ok());
        assert!(Region::new(-1, 0, 10, 10).validate(&frame).is_err());
        assert!(Region::new(700, 0, 100, 10).validate(&frame).is_err());
        assert!(Region::new(0, 1080, 10, 10).validate(&frame).is_err());
    }

    #[test]
    fn region_maps_into_screen_frame() {
        let window = Frame::new(400, 148, 726, 1083);
        let region = Region::new(10, 20, 100, 200);
        let frame = region.to_frame(&window);
        assert_eq!(frame, Frame::new(410, 168, 100, 200));
        assert_eq!(frame.right(), 510);
        assert_eq!(frame.bottom(), 368);
    }
}
