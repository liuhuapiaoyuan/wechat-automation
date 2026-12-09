//! 独立 OCR 子命令：`wechat-automation ocr`，可对窗口或图片跑识别并输出 JSON/文本。

use super::*;
use crate::image;
use crate::json::Json;
pub fn run_ocr_cli(args: &[String]) -> i32 {
    let mut use_window = true;
    let mut image_path: Option<String> = None;
    let mut region: Option<(u32, u32, u32, u32)> = None;
    let mut scale_arg: Option<f64> = None;
    let mut json_output = false;
    let mut show_words = false;
    let mut engine_arg: Option<String> = None;

    let mut index = 0usize;
    while index < args.len() {
        let arg = args[index].as_str();
        match arg {
            "-h" | "--help" | "help" => {
                print_ocr_help();
                return 0;
            }
            "--window" => {
                use_window = true;
                index += 1;
            }
            "--image" => {
                index += 1;
                match args.get(index) {
                    Some(value) if !value.is_empty() => {
                        image_path = Some(value.clone());
                        use_window = false;
                    }
                    _ => {
                        eprintln!("--image 需要一个图片路径");
                        return 2;
                    }
                }
                index += 1;
            }
            "--region" => {
                index += 1;
                match args.get(index).and_then(|value| parse_region(value)) {
                    Some(value) => region = Some(value),
                    None => {
                        eprintln!("--region 需要 x,y,w,h（正整数）");
                        return 2;
                    }
                }
                index += 1;
            }
            "--scale" => {
                index += 1;
                match args.get(index).and_then(|value| value.parse::<f64>().ok()) {
                    Some(value) if value.is_finite() && value > 0.0 => scale_arg = Some(value),
                    _ => {
                        eprintln!("--scale 需要一个正数");
                        return 2;
                    }
                }
                index += 1;
            }
            "--engine" => {
                index += 1;
                match args.get(index) {
                    Some(value) if ocr::Engine::parse(value).is_some() => {
                        engine_arg = Some(value.clone());
                    }
                    _ => {
                        eprintln!("--engine 需要 auto|wechat|system");
                        return 2;
                    }
                }
                index += 1;
            }
            "--json" => {
                json_output = true;
                index += 1;
            }
            "--lines" | "--words" => {
                show_words = true;
                index += 1;
            }
            other => {
                eprintln!("未知参数: {}", other);
                print_ocr_help();
                return 2;
            }
        }
    }

    let configured = crate::config::load()
        .ok()
        .and_then(|config| ocr::Engine::parse(&config.ocr_engine()))
        .unwrap_or(ocr::Engine::Auto);
    let engine = match engine_arg.as_deref() {
        Some(raw) => match ocr::Engine::parse(raw) {
            Some(value) => value,
            None => {
                eprintln!("--engine 需要 auto|wechat|system");
                return 2;
            }
        },
        None => configured,
    };
    ocr::set_engine_choice(engine);

    let scale = normalize_scale(scale_arg.unwrap_or_else(|| default_scale_for(engine)));
    let mut origin_x = 0i32;
    let mut origin_y = 0i32;
    let mut window_info: Option<(HWND, RECT)> = None;
    let mut source_path: Option<String> = None;
    let mut shot: Image;

    if use_window {
        let hwnd = match win::find_wechat_window() {
            Some(value) => value,
            None => {
                eprintln!("{}", WINDOW_NOT_FOUND_MESSAGE);
                return 1;
            }
        };
        let rect = match win::window_rect(hwnd) {
            Some(value) => value,
            None => {
                eprintln!("{}", WINDOW_NOT_FOUND_MESSAGE);
                return 1;
            }
        };
        let (rx, ry, rw, rh) = match region {
            Some(values) => clamp_region(values, rect),
            None => {
                let (left, top, right, bottom) = (
                    0u32,
                    0u32,
                    rect.width().max(1) as u32,
                    rect.height().max(1) as u32,
                );
                (left, top, right, bottom)
            }
        };
        shot = match capture_rect(
            rect.left + rx as i32,
            rect.top + ry as i32,
            rw as i32,
            rh as i32,
        ) {
            Ok(value) => value,
            Err(error) => {
                eprintln!("截图失败: {}", error);
                return 1;
            }
        };
        origin_x = rect.left + rx as i32;
        origin_y = rect.top + ry as i32;
        window_info = Some((hwnd, rect));
    } else {
        let path = match image_path.clone() {
            Some(value) => value,
            None => {
                eprintln!("缺少 --image 路径");
                return 2;
            }
        };
        let (width, height, pixels) = match image::load_bgra(&path) {
            Ok(value) => value,
            Err(error) => {
                eprintln!("读取图片失败: {}", error);
                return 1;
            }
        };
        shot = Image::new(width, height);
        shot.pixels = pixels;
        if let Some((x, y, w, h)) = region {
            shot = match shot.crop(x, y, w, h) {
                Ok(value) => value,
                Err(error) => {
                    eprintln!("裁剪区域失败: {}", error);
                    return 1;
                }
            };
        }
        source_path = Some(path);
    }

    let scaled = match shot.scale(scale) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("缩放失败: {}", error);
            return 1;
        }
    };
    let text = match ocr::recognize_image(&scaled) {
        Ok(value) => value,
        Err(error) => {
            eprintln!("OCR 识别失败: {}", error);
            return 1;
        }
    };

    let source = if use_window { "window" } else { "image" };
    if json_output {
        let mut fields: Vec<(&str, Json)> = vec![
            ("success", Json::Bool(true)),
            ("source", Json::str_of(source)),
            ("engine", Json::str_of(engine.as_str())),
            ("scale", Json::Float(scale)),
            ("width", Json::Int(scaled.width as i64)),
            ("height", Json::Int(scaled.height as i64)),
            ("text", Json::str_of(text.text.clone())),
            (
                "lines",
                lines_json(&text, origin_x, origin_y, scale, show_words),
            ),
        ];
        if let Some(path) = &source_path {
            fields.push(("image", Json::str_of(path.clone())));
        }
        if let Some((hwnd, rect)) = window_info {
            fields.push(("hwnd", Json::Int(hwnd as i64)));
            fields.push((
                "window_rect",
                Json::obj(vec![
                    ("left", Json::Int(rect.left as i64)),
                    ("top", Json::Int(rect.top as i64)),
                    ("right", Json::Int(rect.right as i64)),
                    ("bottom", Json::Int(rect.bottom as i64)),
                ]),
            ));
        }
        println!("{}", Json::obj(fields).dumps_utf8());
        return 0;
    }

    match (window_info, source_path.as_deref()) {
        (Some((hwnd, rect)), _) => println!(
            "来源: 微信窗口 hwnd={} 窗口=({},{})-({},{}) {}x{} 放大={}x",
            hwnd,
            rect.left,
            rect.top,
            rect.right,
            rect.bottom,
            rect.width(),
            rect.height(),
            scale
        ),
        (None, Some(path)) => println!("来源: 图片 {} 放大={}x", path, scale),
        (None, None) => println!("来源: 未知 放大={}x", scale),
    }
    println!("引擎: {}", engine.display());
    if text.lines.is_empty() {
        println!("(未识别到任何文字)");
        return 0;
    }
    for line in &text.lines {
        println!(
            "[{:>6.1},{:>6.1} {:>5.1}×{:<5.1}] {}",
            origin_x as f64 + line.bounds.x as f64 / scale,
            origin_y as f64 + line.bounds.y as f64 / scale,
            line.bounds.width as f64 / scale,
            line.bounds.height as f64 / scale,
            line.text
        );
        if show_words {
            for word in &line.words {
                println!(
                    "    [{:>6.1},{:>6.1} {:>5.1}×{:<5.1}] {}",
                    origin_x as f64 + word.bounds.x as f64 / scale,
                    origin_y as f64 + word.bounds.y as f64 / scale,
                    word.bounds.width as f64 / scale,
                    word.bounds.height as f64 / scale,
                    word.text
                );
            }
        }
    }
    println!("共 {} 行", text.lines.len());
    0
}

fn lines_json(text: &OcrText, origin_x: i32, origin_y: i32, scale: f64, show_words: bool) -> Json {
    let mut items: Vec<Json> = Vec::new();
    for line in &text.lines {
        let mut fields: Vec<(&str, Json)> = vec![
            ("text", Json::str_of(line.text.clone())),
            (
                "x",
                Json::Float(origin_x as f64 + line.bounds.x as f64 / scale),
            ),
            (
                "y",
                Json::Float(origin_y as f64 + line.bounds.y as f64 / scale),
            ),
            ("width", Json::Float(line.bounds.width as f64 / scale)),
            ("height", Json::Float(line.bounds.height as f64 / scale)),
        ];
        if show_words {
            let words: Vec<Json> = line
                .words
                .iter()
                .map(|word| {
                    Json::obj(vec![
                        ("text", Json::str_of(word.text.clone())),
                        (
                            "x",
                            Json::Float(origin_x as f64 + word.bounds.x as f64 / scale),
                        ),
                        (
                            "y",
                            Json::Float(origin_y as f64 + word.bounds.y as f64 / scale),
                        ),
                        ("width", Json::Float(word.bounds.width as f64 / scale)),
                        ("height", Json::Float(word.bounds.height as f64 / scale)),
                    ])
                })
                .collect();
            fields.push(("words", Json::Arr(words)));
        }
        items.push(Json::obj(fields));
    }
    Json::Arr(items)
}

fn parse_region(text: &str) -> Option<(u32, u32, u32, u32)> {
    let parts: Vec<&str> = text
        .split(|ch: char| ch == ',' || ch == 'x' || ch == 'X' || ch.is_whitespace())
        .filter(|part| !part.is_empty())
        .collect();
    if parts.len() != 4 {
        return None;
    }
    let x = parts[0].parse::<u32>().ok()?;
    let y = parts[1].parse::<u32>().ok()?;
    let w = parts[2].parse::<u32>().ok()?;
    let h = parts[3].parse::<u32>().ok()?;
    if w == 0 || h == 0 {
        return None;
    }
    Some((x, y, w, h))
}

fn clamp_region(region: (u32, u32, u32, u32), rect: RECT) -> (u32, u32, u32, u32) {
    let width = rect.width().max(1) as u32;
    let height = rect.height().max(1) as u32;
    let x = region.0.min(width.saturating_sub(1));
    let y = region.1.min(height.saturating_sub(1));
    let w = region.2.max(1).min(width - x);
    let h = region.3.max(1).min(height - y);
    (x, y, w, h)
}

fn print_ocr_help() {
    println!("用法: wechat-automation ocr [选项]");
    println!();
    println!("对微信窗口或图片执行 OCR，输出每行文字及其屏幕坐标，供视觉模式调参与排障。");
    println!("引擎：wechat = 微信自带的 OCR（微信 4.x 的 wxocr 组件，精度更高）；");
    println!(
        "      system = Windows 系统自带的 Windows.Media.Ocr；auto = 微信优先，失败回退系统。"
    );
    println!();
    println!("选项:");
    println!("  --window             识别微信窗口（默认）");
    println!("  --image <路径>       识别指定图片文件");
    println!("  --region x,y,w,h     只识别指定区域（窗口模式为窗口内像素，图片模式为图片像素）");
    println!("  --scale <倍数>       OCR 前放大倍数（默认：微信 OCR 1.0、系统 OCR 4.0，范围 1-6）");
    println!("  --engine <引擎>      auto（默认，微信优先）/ wechat / system");
    println!("  --lines              同时输出每个词的坐标");
    println!("  --json               以 JSON 输出");
    println!("  -h, --help           显示本帮助");
    println!();
    println!("示例:");
    println!("  wechat-automation ocr --window");
    println!("  wechat-automation ocr --window --region 0,0,360,900 --scale 4 --json");
    println!("  wechat-automation ocr --image shot.png --scale 3 --lines");
    println!("  wechat-automation ocr --window --engine wechat --lines");
}

pub(super) fn engine_from_config(config: &crate::config::Config) -> ocr::Engine {
    let raw = config.ocr_engine();
    match ocr::Engine::parse(&raw) {
        Some(engine) => engine,
        None => {
            crate::log_warn!(TARGET, "ocr_engine 配置无效: {}，将使用 auto", raw);
            ocr::Engine::Auto
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_region_accepts_common_separators() {
        assert_eq!(parse_region("0,0,100,50"), Some((0, 0, 100, 50)));
        assert_eq!(parse_region("10 20 30 40"), Some((10, 20, 30, 40)));
        // 'x' 也是分隔符，因此 "0x0x100x50" 会被解析成四个数字。
        assert_eq!(parse_region("0x0x100x50"), Some((0, 0, 100, 50)));
        assert_eq!(parse_region("1,2,3"), None);
        assert_eq!(parse_region("1,2,0,4"), None);
        assert_eq!(parse_region("a,b,c,d"), None);
    }

    #[test]
    fn clamp_region_keeps_crop_inside_window() {
        let rect = RECT::new(100, 200, 500, 600);
        assert_eq!(clamp_region((0, 0, 400, 400), rect), (0, 0, 400, 400));
        assert_eq!(clamp_region((350, 350, 200, 200), rect), (350, 350, 50, 50));
        assert_eq!(clamp_region((900, 900, 10, 10), rect), (399, 399, 1, 1));
    }
}
