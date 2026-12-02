//! Minimal JSON parser + serializer (Python json.dumps compatible output).

#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    pub fn parse(text: &str) -> Result<Json, String> {
        let mut parser = Parser {
            bytes: text.as_bytes(),
            pos: 0,
            depth: 0,
        };
        parser.skip_ws();
        let value = parser.value()?;
        parser.skip_ws();
        if parser.pos != parser.bytes.len() {
            return Err("多余的数据".to_string());
        }
        Ok(value)
    }

    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            // 与 Python json 一致：重复键以最后一次出现的值为准。
            Json::Obj(items) => items.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn at(&self, keys: &[&str]) -> Option<&Json> {
        let mut cur = self;
        for key in keys {
            cur = cur.get(key)?;
        }
        Some(cur)
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Json::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Json::Int(i) => Some(*i),
            Json::Float(f) if f.is_finite() => Some(*f as i64),
            Json::Bool(b) => Some(if *b { 1 } else { 0 }),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Json::Int(i) => Some(*i as f64),
            Json::Float(f) => Some(*f),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&Vec<Json>> {
        match self {
            Json::Arr(items) => Some(items),
            _ => None,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Json::Null)
    }

    pub fn is_falsy(&self) -> bool {
        match self {
            Json::Null => true,
            Json::Bool(b) => !*b,
            Json::Int(i) => *i == 0,
            Json::Float(f) => *f == 0.0,
            Json::Str(s) => s.is_empty(),
            Json::Arr(items) => items.is_empty(),
            Json::Obj(items) => items.is_empty(),
        }
    }

    pub fn dumps(&self) -> String {
        let mut out = String::new();
        self.write_json_mode(&mut out, true);
        out
    }

    /// 与 dumps 相同，但中文等非 ASCII 字符不转义（对应 Python 的 ensure_ascii=False）。
    pub fn dumps_utf8(&self) -> String {
        let mut out = String::new();
        self.write_json_mode(&mut out, false);
        out
    }

    fn write_json_mode(&self, out: &mut String, escape: bool) {
        match self {
            Json::Null => out.push_str("null"),
            Json::Bool(true) => out.push_str("true"),
            Json::Bool(false) => out.push_str("false"),
            Json::Int(i) => out.push_str(&i.to_string()),
            Json::Float(f) => out.push_str(&format_float(*f)),
            Json::Str(s) => write_json_string_mode(s, out, escape),
            Json::Arr(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    item.write_json_mode(out, escape);
                }
                out.push(']');
            }
            Json::Obj(items) => {
                let mut sorted: Vec<&(String, Json)> = items.iter().collect();
                sorted.sort_by(|a, b| a.0.cmp(&b.0));
                out.push('{');
                for (i, (key, value)) in sorted.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    write_json_string_mode(key, out, escape);
                    out.push_str(": ");
                    value.write_json_mode(out, escape);
                }
                out.push('}');
            }
        }
    }

    pub fn obj(items: Vec<(&str, Json)>) -> Json {
        Json::Obj(items.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    }

    pub fn str_of(s: impl Into<String>) -> Json {
        Json::Str(s.into())
    }
}

pub const BACKSLASH: char = '\\';

/// 按 Python json.dumps（即 repr(float)）的规则格式化浮点数：
/// 十进制指数落在 [-4, 16) 内用定点写法，否则用科学计数法（指数带符号且至少两位）。
pub fn format_float(f: f64) -> String {
    if !f.is_finite() {
        if f.is_nan() {
            return "NaN".to_string();
        }
        return if f > 0.0 { "Infinity".to_string() } else { "-Infinity".to_string() };
    }
    // Rust 的 {:e} 给出最短可回读的尾数与十进制指数，例如 8808.0 -> "8.808e3"。
    let sci = format!("{:e}", f);
    let (mantissa, exponent_text) = match sci.split_once('e') {
        Some(parts) => parts,
        None => return sci,
    };
    let exponent: i32 = exponent_text.parse().unwrap_or(0);
    let negative = mantissa.starts_with('-');
    let mantissa = mantissa.trim_start_matches('-');
    let digits: String = mantissa.chars().filter(|c| *c != '.').collect();
    if digits.is_empty() {
        return if negative { "-0.0".to_string() } else { "0.0".to_string() };
    }
    let mut out = String::new();
    if negative {
        out.push('-');
    }
    let len = digits.len() as i32;
    if (-4..16).contains(&exponent) {
        if exponent >= len - 1 {
            // 整数结尾（或指数更大）：补 0 后加 ".0"，对应 Python 的 8808.0 / 1e15 输出。
            out.push_str(&digits);
            for _ in 0..(exponent - (len - 1)) {
                out.push('0');
            }
            out.push_str(".0");
        } else if exponent >= 0 {
            let split = (exponent + 1) as usize;
            out.push_str(&digits[..split]);
            out.push('.');
            out.push_str(&digits[split..]);
        } else {
            out.push_str("0.");
            for _ in 0..(-exponent - 1) {
                out.push('0');
            }
            out.push_str(&digits);
        }
    } else {
        out.push_str(&digits[..1]);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        out.push('e');
        out.push(if exponent < 0 { '-' } else { '+' });
        out.push_str(&format!("{:02}", exponent.abs()));
    }
    out
}

pub fn write_json_string(s: &str, out: &mut String) {
    write_json_string_mode(s, out, true);
}

pub fn write_json_string_mode(s: &str, out: &mut String, escape: bool) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c if (c as u32) < 0x7f => out.push(c),
            c if !escape => out.push(c),
            c => {
                let code = c as u32;
                if code <= 0xFFFF {
                    out.push_str(&format!("\\u{:04x}", code));
                } else {
                    let v = code - 0x10000;
                    let hi = 0xD800 + (v >> 10);
                    let lo = 0xDC00 + (v & 0x3FF);
                    out.push_str(&format!("\\u{:04x}\\u{:04x}", hi, lo));
                }
            }
        }
    }
    out.push('"');
}

/// 解析允许的最大嵌套层数（对象与数组都计数），防止恶意深嵌套把栈打爆。
const MAX_DEPTH: u32 = 128;

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
    depth: u32,
}

impl<'a> Parser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b' ' | b'\t' | b'\n' | b'\r' => self.pos += 1,
                _ => break,
            }
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn value(&mut self) -> Result<Json, String> {
        self.skip_ws();
        let c = match self.peek() {
            Some(c) => c,
            None => return Err("意外的输入结束".to_string()),
        };
        match c {
            b'{' => {
                self.depth += 1;
                if self.depth > MAX_DEPTH {
                    return Err("JSON 嵌套过深".to_string());
                }
                let value = self.object()?;
                self.depth -= 1;
                Ok(value)
            }
            b'[' => {
                self.depth += 1;
                if self.depth > MAX_DEPTH {
                    return Err("JSON 嵌套过深".to_string());
                }
                let value = self.array()?;
                self.depth -= 1;
                Ok(value)
            }
            b'"' => Ok(Json::Str(self.string()?)),
            b't' => {
                self.expect_literal("true")?;
                Ok(Json::Bool(true))
            }
            b'f' => {
                self.expect_literal("false")?;
                Ok(Json::Bool(false))
            }
            b'n' => {
                self.expect_literal("null")?;
                Ok(Json::Null)
            }
            b'-' | b'0'..=b'9' => self.number(),
            _ => Err("非法字符".to_string()),
        }
    }

    fn expect_literal(&mut self, literal: &str) -> Result<(), String> {
        let end = self.pos + literal.len();
        if end <= self.bytes.len() && &self.bytes[self.pos..end] == literal.as_bytes() {
            self.pos = end;
            Ok(())
        } else {
            Err("非法的字面量".to_string())
        }
    }

    fn object(&mut self) -> Result<Json, String> {
        self.pos += 1;
        let mut items: Vec<(String, Json)> = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Json::Obj(items));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err("对象的键必须是字符串".to_string());
            }
            let key = self.string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err("缺少冒号".to_string());
            }
            self.pos += 1;
            let value = self.value()?;
            items.push((key, value));
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Json::Obj(items));
                }
                _ => return Err("缺少逗号或右花括号".to_string()),
            }
        }
    }

    fn array(&mut self) -> Result<Json, String> {
        self.pos += 1;
        let mut items: Vec<Json> = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Json::Arr(items));
        }
        loop {
            let value = self.value()?;
            items.push(value);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Json::Arr(items));
                }
                _ => return Err("缺少逗号或右方括号".to_string()),
            }
        }
    }

    fn string(&mut self) -> Result<String, String> {
        self.pos += 1;
        let mut out = String::new();
        loop {
            let c = match self.peek() {
                Some(c) => c,
                None => return Err("字符串未闭合".to_string()),
            };
            match c {
                b'"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.pos += 1;
                    let esc = match self.peek() {
                        Some(e) => e,
                        None => return Err("转义序列未完成".to_string()),
                    };
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push(BACKSLASH),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{08}'),
                        b'f' => out.push('\u{0c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let hi = self.hex4()?;
                            if (0xD800..0xDC00).contains(&hi) {
                                // 高位代理后必须紧跟一个 \uDC00-\uDFFF 形式的低位代理转义。
                                if self.peek() != Some(b'\\') {
                                    return Err("孤立的代理项转义".to_string());
                                }
                                self.pos += 1;
                                if self.peek() != Some(b'u') {
                                    return Err("孤立的代理项转义".to_string());
                                }
                                self.pos += 1;
                                let lo = self.hex4()?;
                                if !(0xDC00..0xE000).contains(&lo) {
                                    return Err("非法的代理项对".to_string());
                                }
                                let code = 0x10000u32
                                    + (((hi - 0xD800) as u32) << 10)
                                    + ((lo - 0xDC00) as u32);
                                out.push(char::from_u32(code).unwrap_or('\u{FFFD}'));
                            } else if (0xDC00..0xE000).contains(&hi) {
                                // 单独的低位代理同样不构成合法字符。
                                return Err("孤立的代理项转义".to_string());
                            } else {
                                out.push(char::from_u32(hi as u32).unwrap_or('\u{FFFD}'));
                            }
                        }
                        _ => return Err("未知转义".to_string()),
                    }
                }
                _ => {
                    let start = self.pos;
                    while self.pos < self.bytes.len()
                        && self.bytes[self.pos] != b'"'
                        && self.bytes[self.pos] != b'\\'
                    {
                        // JSON 字符串里不允许出现未转义的控制字符（< 0x20）；多字节 UTF-8 都 >= 0x80，不受影响。
                        if self.bytes[self.pos] < 0x20 {
                            return Err("字符串中包含未转义的控制字符".to_string());
                        }
                        self.pos += 1;
                    }
                    let chunk = std::str::from_utf8(&self.bytes[start..self.pos])
                        .map_err(|_| "非法 UTF-8".to_string())?;
                    out.push_str(chunk);
                }
            }
        }
    }

    fn hex4(&mut self) -> Result<u16, String> {
        if self.pos + 4 > self.bytes.len() {
            return Err("unicode 转义不完整".to_string());
        }
        let mut value: u16 = 0;
        for index in 0..4 {
            let digit = match self.bytes[self.pos + index] {
                b'0'..=b'9' => self.bytes[self.pos + index] - b'0',
                b'a'..=b'f' => self.bytes[self.pos + index] - b'a' + 10,
                b'A'..=b'F' => self.bytes[self.pos + index] - b'A' + 10,
                // 只接受 4 个 ASCII 十六进制字符（u16::from_str_radix 会放过 "+123" 这类输入）。
                _ => return Err("unicode 转义非法".to_string()),
            };
            value = (value << 4) | digit as u16;
        }
        self.pos += 4;
        Ok(value)
    }

    fn number(&mut self) -> Result<Json, String> {
        // 严格按 JSON 数字文法：-?(0|[1-9][0-9]*)(\.[0-9]+)?([eE][+-]?[0-9]+)?
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => {
                self.pos += 1;
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    // 前导零不合法：01
                    return Err("非法数字".to_string());
                }
            }
            Some(b'1'..=b'9') => {
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err("非法数字".to_string()),
        }
        let mut is_float = false;
        if self.peek() == Some(b'.') {
            is_float = true;
            self.pos += 1;
            let digits_start = self.pos;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == digits_start {
                // 小数点后必须有数字：1.
                return Err("非法数字".to_string());
            }
        }
        if matches!(self.peek(), Some(b'e') | Some(b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+') | Some(b'-')) {
                self.pos += 1;
            }
            let digits_start = self.pos;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == digits_start {
                // 指数必须有数字：1e / 1e+
                return Err("非法数字".to_string());
            }
        }
        let text = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "非法数字".to_string())?;
        if !is_float {
            if let Ok(i) = text.parse::<i64>() {
                return Ok(Json::Int(i));
            }
        }
        text.parse::<f64>()
            .map(Json::Float)
            .map_err(|_| "非法数字".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_dump() {
        let v = Json::parse(r#"{"token":"abc","port":8808,"flag":true,"to":["a","b"]}"#).unwrap();
        assert_eq!(v.get("port").unwrap().as_i64(), Some(8808));
        assert_eq!(v.get("flag").unwrap().as_bool(), Some(true));
        assert_eq!(v.get("to").unwrap().as_array().unwrap().len(), 2);
        let s = v.dumps();
        assert!(s.starts_with("{\"flag\": true, \"port\": 8808,"), "got {}", s);
    }

    #[test]
    fn escapes_non_ascii() {
        let v = Json::obj(vec![("error", Json::str_of("\u{65e0}\u{6548}"))]);
        assert_eq!(v.dumps(), "{\"error\": \"\\u65e0\\u6548\"}");
    }

    #[test]
    fn rejects_trailing() {
        assert!(Json::parse("{}x").is_err());
    }

    #[test]
    fn rejects_deep_nesting() {
        let deep = format!("{}1{}", "[".repeat(200), "]".repeat(200));
        let err = Json::parse(&deep).unwrap_err();
        assert!(err.contains("JSON 嵌套过深"), "got {}", err);

        let mut deep_obj = String::new();
        for _ in 0..200 {
            deep_obj.push_str("{\"a\":");
        }
        deep_obj.push('1');
        for _ in 0..200 {
            deep_obj.push('}');
        }
        let err = Json::parse(&deep_obj).unwrap_err();
        assert!(err.contains("JSON 嵌套过深"), "got {}", err);
    }

    #[test]
    fn allows_nesting_up_to_limit() {
        let ok = format!("{}1{}", "[".repeat(128), "]".repeat(128));
        assert!(Json::parse(&ok).is_ok());
        assert!(Json::parse(&format!("{}1{}", "[".repeat(129), "]".repeat(129))).is_err());
    }

    #[test]
    fn rejects_raw_control_chars_in_strings() {
        assert!(Json::parse("\"a\u{1}b\"").is_err());
        assert!(Json::parse("\"a\nb\"").is_err());
        assert!(Json::parse("\"a\tb\"").is_err());
        assert!(Json::parse("\"a\rb\"").is_err());
        // 转义后的控制字符仍然合法。
        let v = Json::parse(r#""a\tb\nc""#).unwrap();
        assert_eq!(v, Json::Str("a\tb\nc".to_string()));
        assert_eq!(Json::parse(r#""\u0000""#).unwrap(), Json::Str("\u{0}".to_string()));
    }

    #[test]
    fn rejects_invalid_numbers() {
        for text in ["01", "-01", "-", "1.", ".5", "+1", "1e", "1e+", "1e-", "--1", "1.2.3"] {
            assert!(Json::parse(text).is_err(), "should reject {}", text);
        }
        assert!(Json::parse("[01]").is_err());
        assert!(Json::parse("{\"a\":1.}").is_err());
        assert!(Json::parse("[1e]").is_err());
    }

    #[test]
    fn accepts_valid_numbers() {
        assert_eq!(Json::parse("0").unwrap(), Json::Int(0));
        assert_eq!(Json::parse("-0").unwrap(), Json::Int(0));
        assert_eq!(Json::parse("1").unwrap(), Json::Int(1));
        assert_eq!(Json::parse("-12").unwrap(), Json::Int(-12));
        assert_eq!(Json::parse("1.5").unwrap(), Json::Float(1.5));
        assert_eq!(Json::parse("1e5").unwrap(), Json::Float(1e5));
        assert_eq!(Json::parse("1E+5").unwrap(), Json::Float(1e5));
        assert_eq!(Json::parse("-2.5e-3").unwrap(), Json::Float(-2.5e-3));
        assert_eq!(Json::parse("0.0001").unwrap(), Json::Float(0.0001));
        assert_eq!(Json::parse("123456789012345").unwrap(), Json::Int(123456789012345));
    }

    #[test]
    fn duplicate_keys_last_wins() {
        let v = Json::parse(r#"{"a":1,"a":2}"#).unwrap();
        assert_eq!(v.get("a"), Some(&Json::Int(2)));
        let v = Json::parse(r#"{"a":{"b":1},"a":{"b":2}}"#).unwrap();
        assert_eq!(v.at(&["a", "b"]), Some(&Json::Int(2)));
    }

    #[test]
    fn decodes_surrogate_pairs_and_rejects_bad_escapes() {
        assert_eq!(
            Json::parse(r#""\ud83d\ude00""#).unwrap(),
            Json::Str("\u{1F600}".to_string())
        );
        assert_eq!(Json::parse(r#""\u4e2d""#).unwrap(), Json::Str("中".to_string()));
        // 输入以一个孤立的高代理结尾，必须报错而不是静默补一个 0xDC00。
        assert!(Json::parse(r#""\ud83d""#).is_err());
        // 高位代理后面不是低位代理。
        assert!(Json::parse(r#""\ud83dabc""#).is_err());
        assert!(Json::parse(r#""\ud83d\u0041""#).is_err());
        // 孤立的低位代理同样非法。
        assert!(Json::parse(r#""\udc00""#).is_err());
        // 非法十六进制 / 长度不足。
        assert!(Json::parse(r#""\u12g4""#).is_err());
        assert!(Json::parse(r#""\u+123""#).is_err());
        assert!(Json::parse(r#""\u12""#).is_err());
    }

    #[test]
    fn formats_floats_like_python() {
        assert_eq!(format_float(1e16), "1e+16");
        assert_eq!(format_float(1e-7), "1e-07");
        assert_eq!(format_float(8808.0), "8808.0");
        assert_eq!(format_float(1.5), "1.5");
        assert_eq!(format_float(0.0001), "0.0001");
        assert_eq!(format_float(1e-5), "1e-05");
        assert_eq!(format_float(-0.0), "-0.0");
        assert_eq!(format_float(0.0), "0.0");
        assert_eq!(format_float(1.0), "1.0");
        assert_eq!(format_float(1234.5), "1234.5");
        assert_eq!(format_float(1e15), "1000000000000000.0");
        assert_eq!(format_float(1.5e300), "1.5e+300");
        assert_eq!(format_float(-2.25), "-2.25");
        assert_eq!(format_float(f64::NAN), "NaN");
        assert_eq!(format_float(f64::INFINITY), "Infinity");
        assert_eq!(format_float(f64::NEG_INFINITY), "-Infinity");
        assert_eq!(Json::Float(1e16).dumps(), "1e+16");
        assert_eq!(Json::Float(-0.0).dumps(), "-0.0");
    }
}
