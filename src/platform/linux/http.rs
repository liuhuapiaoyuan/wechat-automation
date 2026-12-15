//! 最小 HTTP/1.1 服务端（std::net，无第三方 crate）。
//!
//! 与 Windows 版 http_server.rs 的 Request/Response 形状、Connection: close、
//! HEAD 无响应体、4xx JSON 错误保持一致；只接受 Content-Length 与 chunked 请求体。

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::json::Json;

const MAX_REQUEST_LINE: usize = 8 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_HEADER_LINES: usize = 100;
const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
const MAX_CONNECTIONS: usize = 128;
const MAX_CHUNK_LINE: usize = 1024;
const SOCKET_TIMEOUT: Duration = Duration::from_secs(30);

pub struct Request {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
    pub fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).to_string()
    }
}

pub struct Response {
    pub status: u16,
    pub content_type: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn json(status: u16, value: &Json) -> Response {
        Response {
            status,
            content_type: "application/json".to_string(),
            headers: Vec::new(),
            body: value.dumps().into_bytes(),
        }
    }
    pub fn text(status: u16, body: &str) -> Response {
        Response {
            status,
            content_type: "text/plain; charset=utf-8".to_string(),
            headers: Vec::new(),
            body: body.as_bytes().to_vec(),
        }
    }
    pub fn with_header(mut self, name: &str, value: &str) -> Response {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "OK",
    }
}

#[derive(Debug)]
struct HttpError {
    status: u16,
    message: String,
    respond: bool,
}

impl HttpError {
    fn new(status: u16, message: impl Into<String>) -> HttpError {
        HttpError {
            status,
            message: message.into(),
            respond: true,
        }
    }
    fn quiet(message: impl Into<String>) -> HttpError {
        HttpError {
            status: 0,
            message: message.into(),
            respond: false,
        }
    }
}

fn trim_line_end(line: &[u8]) -> &[u8] {
    let mut end = line.len();
    while end > 0 && (line[end - 1] == b'\n' || line[end - 1] == b'\r') {
        end -= 1;
    }
    &line[..end]
}

fn read_limited_line<R: BufRead>(reader: &mut R, limit: usize) -> Result<Vec<u8>, HttpError> {
    let mut line = Vec::new();
    let n = reader
        .read_until(b'\n', &mut line)
        .map_err(|err| HttpError::quiet(format!("读取请求失败: {}", err)))?;
    if n == 0 {
        return Err(HttpError::quiet("客户端未发送任何数据"));
    }
    if line.len() > limit {
        return Err(HttpError::new(431, "请求行/头过大"));
    }
    Ok(line)
}

fn read_chunked<R: BufRead>(
    reader: &mut R,
    mut body_limit_error: impl FnMut() -> HttpError,
) -> Result<Vec<u8>, HttpError> {
    let mut body: Vec<u8> = Vec::new();
    loop {
        let line = read_limited_line(reader, MAX_CHUNK_LINE)?;
        let text = String::from_utf8_lossy(trim_line_end(&line)).to_string();
        let size_text = text.split(';').next().unwrap_or("").trim();
        if size_text.is_empty() {
            return Err(HttpError::new(400, "chunk 长度缺失"));
        }
        let size = usize::from_str_radix(size_text, 16)
            .map_err(|_| HttpError::new(400, "chunk 长度无效"))?;
        if size == 0 {
            let mut count = 0usize;
            loop {
                let trailer = read_limited_line(reader, MAX_CHUNK_LINE)?;
                count += 1;
                if count > MAX_HEADER_LINES {
                    return Err(HttpError::new(431, "尾部头过多"));
                }
                if trim_line_end(&trailer).is_empty() {
                    break;
                }
            }
            return Ok(body);
        }
        if body.len().saturating_add(size) > MAX_BODY_BYTES {
            return Err(body_limit_error());
        }
        let start = body.len();
        body.resize(start + size, 0);
        reader
            .read_exact(&mut body[start..])
            .map_err(|_| HttpError::new(400, "chunk 数据不完整"))?;
        let mut crlf = [0u8; 2];
        reader
            .read_exact(&mut crlf)
            .map_err(|_| HttpError::new(400, "chunk 结尾缺失"))?;
        if crlf != *b"\r\n" {
            return Err(HttpError::new(400, "chunk 结尾格式错误"));
        }
    }
}

fn parse_request<R: BufRead>(reader: &mut R) -> Result<Request, HttpError> {
    let request_line = read_limited_line(reader, MAX_REQUEST_LINE)?;
    let request_line_text = String::from_utf8_lossy(trim_line_end(&request_line)).to_string();
    let mut parts = request_line_text.split(' ').filter(|part| !part.is_empty());
    let method = parts
        .next()
        .ok_or_else(|| HttpError::new(400, "请求行格式错误"))?
        .to_string();
    let target = parts
        .next()
        .ok_or_else(|| HttpError::new(400, "请求行缺少请求目标"))?
        .to_string();
    let (path, query) = match target.find('?') {
        Some(index) => (target[..index].to_string(), target[index + 1..].to_string()),
        None => (target, String::new()),
    };
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut header_bytes = 0usize;
    loop {
        let line = read_limited_line(reader, MAX_HEADER_BYTES)?;
        header_bytes = header_bytes.saturating_add(line.len());
        if header_bytes > MAX_HEADER_BYTES {
            return Err(HttpError::new(431, "请求头过大"));
        }
        let trimmed = trim_line_end(&line);
        if trimmed.is_empty() {
            break;
        }
        if headers.len() >= MAX_HEADER_LINES {
            return Err(HttpError::new(431, "请求头行数过多"));
        }
        let text = String::from_utf8_lossy(trimmed);
        let (name, value) = text
            .split_once(':')
            .ok_or_else(|| HttpError::new(400, "请求头格式错误：缺少冒号"))?;
        let name = name.trim();
        if name.is_empty() {
            return Err(HttpError::new(400, "请求头名称为空"));
        }
        headers.push((name.to_string(), value.trim().to_string()));
    }
    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    for (name, value) in &headers {
        if name.eq_ignore_ascii_case("content-length") {
            let length = value
                .parse::<usize>()
                .map_err(|_| HttpError::new(400, "Content-Length 无效"))?;
            content_length = Some(length);
        } else if name.eq_ignore_ascii_case("transfer-encoding")
            && value.to_ascii_lowercase().contains("chunked")
        {
            chunked = true;
        }
    }
    if chunked && content_length.is_some() {
        return Err(HttpError::new(
            400,
            "同时包含 Transfer-Encoding 与 Content-Length",
        ));
    }
    let body = if chunked {
        read_chunked(reader, || HttpError::new(413, "请求体过大"))?
    } else if let Some(length) = content_length {
        if length > MAX_BODY_BYTES {
            return Err(HttpError::new(413, "请求体过大"));
        }
        let mut body = vec![0u8; length];
        reader
            .read_exact(&mut body)
            .map_err(|_| HttpError::new(400, "请求体不完整"))?;
        body
    } else {
        Vec::new()
    };
    Ok(Request {
        method,
        path,
        query,
        headers,
        body,
    })
}

fn sanitize_header(value: &str) -> String {
    value
        .chars()
        .filter(|ch| *ch != '\r' && *ch != '\n')
        .collect()
}

fn respond(stream: &mut TcpStream, response: &Response, include_body: bool) {
    let mut head = String::with_capacity(160);
    head.push_str("HTTP/1.1 ");
    head.push_str(&response.status.to_string());
    head.push(' ');
    head.push_str(reason_phrase(response.status));
    head.push_str("\r\nContent-Type: ");
    head.push_str(&sanitize_header(&response.content_type));
    head.push_str("\r\nContent-Length: ");
    head.push_str(&response.body.len().to_string());
    head.push_str("\r\nConnection: close\r\n");
    for (name, value) in &response.headers {
        let clean_name = sanitize_header(name);
        if clean_name.is_empty() {
            continue;
        }
        head.push_str(&clean_name);
        head.push_str(": ");
        head.push_str(&sanitize_header(value));
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    if stream.write_all(head.as_bytes()).is_err() {
        return;
    }
    if include_body {
        let _ = stream.write_all(&response.body);
    }
    let _ = stream.flush();
}

fn handle_connection(stream: TcpStream, handler: &(dyn Fn(&Request) -> Response + Send + Sync)) {
    let _ = stream.set_read_timeout(Some(SOCKET_TIMEOUT));
    let _ = stream.set_write_timeout(Some(SOCKET_TIMEOUT));
    let mut reader = BufReader::new(stream);
    match parse_request(&mut reader) {
        Ok(request) => {
            let include_body = !request.method.eq_ignore_ascii_case("HEAD");
            let response = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                handler(&request)
            })) {
                Ok(response) => response,
                Err(_) => Response::json(
                    500,
                    &Json::obj(vec![
                        ("success", Json::Bool(false)),
                        ("error", Json::str_of("服务器内部错误")),
                    ]),
                ),
            };
            respond(reader.get_mut(), &response, include_body);
        }
        Err(error) => {
            if error.respond {
                let response = Response::json(
                    error.status,
                    &Json::obj(vec![
                        ("success", Json::Bool(false)),
                        ("error", Json::str_of(error.message)),
                    ]),
                );
                respond(reader.get_mut(), &response, true);
            }
        }
    }
}

pub struct Server {
    listener: TcpListener,
    local: String,
}

impl Server {
    pub fn bind(host: &str, port: u16) -> Result<Server, String> {
        let listener = TcpListener::bind((host, port))
            .map_err(|err| format!("绑定 {}:{} 失败: {}", host, port, err))?;
        let local = listener
            .local_addr()
            .map(|addr| addr.to_string())
            .unwrap_or_else(|_| format!("{}:{}", host, port));
        Ok(Server { listener, local })
    }
    pub fn local_addr(&self) -> String {
        self.local.clone()
    }
    pub fn serve<F>(self, handler: F) -> Result<(), String>
    where
        F: Fn(&Request) -> Response + Send + Sync + 'static,
    {
        let handler: Arc<dyn Fn(&Request) -> Response + Send + Sync> = Arc::new(handler);
        let active = Arc::new(AtomicUsize::new(0));
        loop {
            let (stream, _peer) = match self.listener.accept() {
                Ok(pair) => pair,
                Err(err) => {
                    // 临时资源不足（EMFILE/ENFILE）时短暂退避，避免 accept 空转。
                    eprintln!("[http] accept 失败: {}", err);
                    thread::sleep(Duration::from_millis(20));
                    continue;
                }
            };
            if active.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
                drop(stream);
                continue;
            }
            let counter = Arc::clone(&active);
            let worker = Arc::clone(&handler);
            let spawn = thread::Builder::new()
                .name("http-conn".to_string())
                .stack_size(256 * 1024)
                .spawn(move || {
                    counter.fetch_add(1, Ordering::SeqCst);
                    struct Guard(Arc<AtomicUsize>);
                    impl Drop for Guard {
                        fn drop(&mut self) {
                            self.0.fetch_sub(1, Ordering::SeqCst);
                        }
                    }
                    let _guard = Guard(counter);
                    handle_connection(stream, &*worker);
                });
            let _ = spawn;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn reader(text: &str) -> BufReader<Cursor<Vec<u8>>> {
        BufReader::new(Cursor::new(text.as_bytes().to_vec()))
    }

    #[test]
    fn parses_get_with_query_and_headers() {
        let mut r =
            reader("GET /status?verbose=1 HTTP/1.1\r\nHost: localhost\r\nX-Test: yes\r\n\r\n");
        let req = parse_request(&mut r).unwrap();
        assert_eq!(req.method, "GET");
        assert_eq!(req.path, "/status");
        assert_eq!(req.query, "verbose=1");
        assert_eq!(req.header("x-test"), Some("yes"));
        assert!(req.body.is_empty());
    }

    #[test]
    fn parses_content_length_body() {
        let mut r = reader("POST / HTTP/1.1\r\nContent-Type: application/json\r\nContent-Length: 7\r\n\r\n{\"a\":1}");
        let req = parse_request(&mut r).unwrap();
        assert_eq!(req.body_text(), "{\"a\":1}");
    }

    #[test]
    fn parses_chunked_body_and_rejects_overflow() {
        let mut r = reader(
            "POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n",
        );
        assert_eq!(parse_request(&mut r).unwrap().body_text(), "abcde");
        let mut huge = format!(
            "POST / HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            MAX_BODY_BYTES + 1
        );
        huge.push('x');
        let mut overflow = reader(&huge);
        assert_eq!(parse_request(&mut overflow).err().unwrap().status, 413);
    }

    #[test]
    fn responses_have_length_and_status_line() {
        let r = Response::json(
            401,
            &Json::obj(vec![("error", Json::str_of("无效的 token"))]),
        );
        assert_eq!(r.status, 401);
        assert_eq!(r.content_type, "application/json");
        assert!(String::from_utf8_lossy(&r.body).contains("invalid") == false);
        assert_eq!(reason_phrase(405), "Method Not Allowed");
    }
}
