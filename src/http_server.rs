//! Tiny HTTP/1.1 server on raw Winsock (no external crates).
//!
//! 每条连接交给一个工作线程处理，响应一律携带 Connection: close，写完即关闭。
//! 所有异常输入都会转换成 4xx 响应或静默关闭，任何路径都不会 panic，
//! accept 循环也不会空转。

use std::mem::size_of;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::json::Json;
use crate::win;
use crate::win::{SOCKADDR_IN, SOCKET};

// win 模块没有导出 getsockname，这里就近声明，用于取回 bind 后实际分配的地址。
#[cfg_attr(windows, link(name = "ws2_32"))]
extern "system" {
    fn getsockname(s: SOCKET, name: *mut SOCKADDR_IN, len: *mut i32) -> i32;
}

/// 请求行允许的最大长度（不含结尾的 CRLF）。
const MAX_REQUEST_LINE: usize = 8 * 1024;
/// 请求头区允许的最大长度（不含请求行，含结尾空行）。
const MAX_HEADER_BYTES: usize = 64 * 1024;
/// 请求头允许的最大行数。
const MAX_HEADER_LINES: usize = 100;
/// 请求体（解码后）允许的最大长度。
const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
/// 同时处理的连接数上限。
const MAX_CONNECTIONS: usize = 128;
/// 单次 recv 使用的栈缓冲区大小。
const RECV_BUFFER: usize = 16 * 1024;
/// 收/发超时时间（毫秒）。
const SOCKET_TIMEOUT_MS: u32 = 30_000;
/// 工作线程栈大小。
const WORKER_STACK_SIZE: usize = 256 * 1024;
/// chunk 长度行或尾部头行允许的最大长度。
const MAX_CHUNK_LINE: usize = 1024;
/// 已消费缓冲区超过该长度时压缩一次，避免长期占用内存。
const COMPACT_THRESHOLD: usize = 64 * 1024;
/// accept 连续出现瞬时错误的次数上限，达到后短暂休眠以避免空转。
const TRANSIENT_ERROR_SPINS: usize = 16;

// win.rs 没有导出这些 socket 选项常量，这里按 Windows 头文件的取值本地定义。
const SO_RCVTIMEO: i32 = 0x1006;
const SO_SNDTIMEO: i32 = 0x1005;
const SO_EXCLUSIVEADDRUSE: i32 = -5;

// WSA 错误码。
const WSAEINTR: u32 = 10004;
const WSAEWOULDBLOCK: u32 = 10035;

/// 活跃连接计数，用于并发上限控制。
static ACTIVE_CONNECTIONS: AtomicUsize = AtomicUsize::new(0);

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

    /// 追加一个自定义响应头，返回自身以便链式调用。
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

/// 读取请求过程中的失败：要么写回一个 4xx 响应，要么静默关闭连接。
struct RequestError {
    status: u16,
    message: String,
    respond: bool,
}

impl RequestError {
    fn new(status: u16, message: String) -> RequestError {
        RequestError { status, message, respond: true }
    }

    fn quiet(message: String) -> RequestError {
        RequestError { status: 0, message, respond: false }
    }
}

fn find_crlf(data: &[u8]) -> Option<usize> {
    if data.len() < 2 {
        return None;
    }
    let mut index = 0;
    while index + 1 < data.len() {
        if data[index] == b'\r' && data[index + 1] == b'\n' {
            return Some(index);
        }
        index += 1;
    }
    None
}

fn find_header_end(data: &[u8]) -> Option<usize> {
    let mut index = 0;
    while index + 4 <= data.len() {
        if &data[index..index + 4] == b"\r\n\r\n" {
            return Some(index);
        }
        index += 1;
    }
    None
}

fn split_crlf_lines(block: &[u8]) -> Vec<&[u8]> {
    let mut lines: Vec<&[u8]> = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while index + 1 < block.len() {
        if block[index] == b'\r' && block[index + 1] == b'\n' {
            lines.push(&block[start..index]);
            start = index + 2;
            index += 2;
        } else {
            index += 1;
        }
    }
    if start < block.len() {
        lines.push(&block[start..]);
    }
    lines
}

fn sanitize_header_value(value: &str) -> String {
    let mut cleaned = String::with_capacity(value.len());
    for character in value.chars() {
        if character == '\r' || character == '\n' {
            continue;
        }
        cleaned.push(character);
    }
    cleaned
}

fn parse_host(host: &str) -> Result<u32, String> {
    if host.eq_ignore_ascii_case("localhost") {
        // sin_addr 按内存字节序解释，inet_addr 的数值在 x86 上是 from_ne_bytes。
        return Ok(u32::from_ne_bytes([127, 0, 0, 1]));
    }
    let parts: Vec<&str> = host.split('.').collect();
    if parts.len() == 4 {
        let mut octets = [0u8; 4];
        for (index, part) in parts.iter().enumerate() {
            match part.parse::<u8>() {
                Ok(value) => octets[index] = value,
                Err(_) => return Err(format!("无法解析监听地址: {}", host)),
            }
        }
        return Ok(u32::from_ne_bytes(octets));
    }
    Err(format!("无法解析监听地址: {}", host))
}

/// 把 sin_addr 的数值还原成点分十进制加端口的形式。
fn address_text(address: u32, port: u16) -> String {
    let octets = address.to_ne_bytes();
    format!(
        "{}.{}.{}.{}:{}",
        octets[0], octets[1], octets[2], octets[3], port
    )
}

/// socket 调用的错误码：优先 WSAGetLastError，为 0 时退回 GetLastError。
fn socket_error() -> u32 {
    let code = unsafe { win::WSAGetLastError() };
    if code != 0 {
        code as u32
    } else {
        win::last_error()
    }
}

/// 给已接受的连接设置收发超时，超时的连接随后会被静默关闭。
fn set_socket_timeouts(socket: SOCKET) {
    // Windows 头文件中 SO_RCVTIMEO / SO_SNDTIMEO 的入参是 DWORD 毫秒数。
    let timeout: i32 = SOCKET_TIMEOUT_MS as i32;
    let value = &timeout as *const i32 as *const u8;
    let length = size_of::<i32>() as i32;
    let _ = unsafe { win::setsockopt(socket, win::SOL_SOCKET, SO_RCVTIMEO, value, length) };
    let _ = unsafe { win::setsockopt(socket, win::SOL_SOCKET, SO_SNDTIMEO, value, length) };
}

fn write_all(socket: SOCKET, mut data: &[u8]) -> bool {
    while !data.is_empty() {
        let chunk = data.len().min(i32::MAX as usize) as i32;
        let sent = unsafe { win::send(socket, data.as_ptr(), chunk, 0) };
        if sent <= 0 {
            return false;
        }
        data = &data[sent as usize..];
    }
    true
}

/// 序列化并写回响应。include_body 为 false 时只写响应头（HEAD 请求）。
fn respond(socket: SOCKET, response: &Response, include_body: bool) {
    let mut head = String::with_capacity(160);
    head.push_str("HTTP/1.1 ");
    head.push_str(&response.status.to_string());
    head.push(' ');
    head.push_str(reason_phrase(response.status));
    head.push_str("\r\nContent-Type: ");
    head.push_str(&sanitize_header_value(&response.content_type));
    head.push_str("\r\nContent-Length: ");
    head.push_str(&response.body.len().to_string());
    head.push_str("\r\nConnection: close\r\n");
    for (name, value) in &response.headers {
        let clean_name = sanitize_header_value(name);
        if clean_name.is_empty() {
            continue;
        }
        let clean_value = sanitize_header_value(value);
        head.push_str(&clean_name);
        head.push_str(": ");
        head.push_str(&clean_value);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    if !write_all(socket, head.as_bytes()) {
        return;
    }
    if include_body {
        write_all(socket, &response.body);
    }
}

/// 并发数达到上限时回一个 503，然后由调用方关闭连接。
fn send_overload(socket: SOCKET) {
    let response = Response::json(
        503,
        &Json::obj(vec![
            ("success", Json::Bool(false)),
            ("error", Json::str_of("服务器繁忙：并发连接数已达上限")),
        ]),
    );
    respond(socket, &response, true);
}

#[derive(Clone, Copy)]
enum ChunkState {
    Size,
    Body(usize),
    Trailers,
    Done,
}

/// 增量 chunked 解码器：每段数据只解析一次，不会整段反复解码。
struct ChunkedDecoder {
    raw: Vec<u8>,
    pos: usize,
    body: Vec<u8>,
    state: ChunkState,
    error: Option<u16>,
}

impl ChunkedDecoder {
    fn new() -> ChunkedDecoder {
        ChunkedDecoder {
            raw: Vec::new(),
            pos: 0,
            body: Vec::new(),
            state: ChunkState::Size,
            error: None,
        }
    }

    fn feed(&mut self, data: &[u8]) {
        if self.error.is_some() || matches!(self.state, ChunkState::Done) {
            return;
        }
        self.raw.extend_from_slice(data);
        self.advance();
        self.compact();
    }

    fn advance(&mut self) {
        loop {
            if self.error.is_some() {
                return;
            }
            match self.state {
                ChunkState::Size => {
                    let scan = match find_crlf(&self.raw[self.pos..]) {
                        Some(value) => value,
                        None => {
                            let pending = self.raw.len() - self.pos;
                            if pending > MAX_CHUNK_LINE {
                                self.fail(400);
                            }
                            return;
                        }
                    };
                    if scan > MAX_CHUNK_LINE {
                        self.fail(400);
                        return;
                    }
                    let line = String::from_utf8_lossy(&self.raw[self.pos..self.pos + scan]).to_string();
                    let hex = match line.find(';') {
                        Some(index) => &line[..index],
                        None => line.as_str(),
                    };
                    let hex = hex.trim();
                    if hex.is_empty() || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                        self.fail(400);
                        return;
                    }
                    let size = match usize::from_str_radix(hex, 16) {
                        Ok(value) => value,
                        Err(_) => {
                            self.fail(400);
                            return;
                        }
                    };
                    self.pos += scan + 2;
                    if size == 0 {
                        self.state = ChunkState::Trailers;
                        continue;
                    }
                    if size > MAX_BODY_BYTES || self.body.len() > MAX_BODY_BYTES - size {
                        self.fail(413);
                        return;
                    }
                    self.state = ChunkState::Body(size);
                }
                ChunkState::Body(size) => {
                    let available = self.raw.len() - self.pos;
                    if available < size + 2 {
                        return;
                    }
                    let start = self.pos;
                    let end = start + size;
                    self.body.extend_from_slice(&self.raw[start..end]);
                    let terminated = &self.raw[end..end + 2] == b"\r\n";
                    self.pos = end + 2;
                    if !terminated {
                        self.fail(400);
                        return;
                    }
                    self.state = ChunkState::Size;
                }
                ChunkState::Trailers => {
                    let scan = match find_crlf(&self.raw[self.pos..]) {
                        Some(value) => value,
                        None => {
                            let pending = self.raw.len() - self.pos;
                            if pending > MAX_CHUNK_LINE {
                                self.fail(400);
                            }
                            return;
                        }
                    };
                    if scan > MAX_CHUNK_LINE {
                        self.fail(400);
                        return;
                    }
                    self.pos += scan + 2;
                    if scan == 0 {
                        self.state = ChunkState::Done;
                        return;
                    }
                }
                ChunkState::Done => return,
            }
        }
    }

    fn compact(&mut self) {
        if self.pos >= COMPACT_THRESHOLD {
            self.raw.drain(..self.pos);
            self.pos = 0;
        }
    }

    fn fail(&mut self, status: u16) {
        self.error = Some(status);
    }

    fn is_complete(&self) -> bool {
        matches!(self.state, ChunkState::Done) && self.error.is_none()
    }

    fn error(&self) -> Option<u16> {
        self.error
    }

    fn into_body(self) -> Vec<u8> {
        self.body
    }
}

/// 纯函数形式的 chunked 解码：返回 (解码结果, 是否完整, 错误状态码)。
fn decode_chunked_body(raw: &[u8]) -> (Vec<u8>, bool, Option<u16>) {
    let mut decoder = ChunkedDecoder::new();
    decoder.feed(raw);
    let complete = decoder.is_complete();
    let error = decoder.error();
    (decoder.into_body(), complete, error)
}

fn chunked_message(status: u16) -> String {
    if status == 413 {
        "请求体过大".to_string()
    } else {
        "chunked 编码无效".to_string()
    }
}

fn read_chunked_body(socket: SOCKET, leftover: Vec<u8>) -> Result<Vec<u8>, RequestError> {
    let mut decoder = ChunkedDecoder::new();
    if !leftover.is_empty() {
        decoder.feed(&leftover);
        if let Some(status) = decoder.error() {
            return Err(RequestError::new(status, chunked_message(status)));
        }
        if decoder.is_complete() {
            return Ok(decoder.into_body());
        }
    }
    loop {
        let mut buffer = [0u8; RECV_BUFFER];
        let received = unsafe { win::recv(socket, buffer.as_mut_ptr(), RECV_BUFFER as i32, 0) };
        if received > 0 {
            decoder.feed(&buffer[..received as usize]);
            if let Some(status) = decoder.error() {
                return Err(RequestError::new(status, chunked_message(status)));
            }
            if decoder.is_complete() {
                return Ok(decoder.into_body());
            }
        } else if received == 0 {
            return Err(RequestError::new(
                400,
                "chunked 请求体不完整：客户端提前关闭连接".to_string(),
            ));
        } else {
            return Err(RequestError::quiet(format!(
                "读取请求体失败: {}",
                socket_error()
            )));
        }
    }
}

fn read_fixed_body(socket: SOCKET, length: usize, pending: Vec<u8>) -> Result<Vec<u8>, RequestError> {
    let mut body = Vec::with_capacity(length.min(64 * 1024));
    let take = pending.len().min(length);
    body.extend_from_slice(&pending[..take]);
    drop(pending);
    while body.len() < length {
        let mut buffer = [0u8; RECV_BUFFER];
        let received = unsafe { win::recv(socket, buffer.as_mut_ptr(), RECV_BUFFER as i32, 0) };
        if received > 0 {
            let received = received as usize;
            let need = length - body.len();
            let take = received.min(need);
            body.extend_from_slice(&buffer[..take]);
        } else if received == 0 {
            return Err(RequestError::new(
                400,
                "请求体不完整：客户端提前关闭连接".to_string(),
            ));
        } else {
            return Err(RequestError::quiet(format!(
                "读取请求体失败: {}",
                socket_error()
            )));
        }
    }
    Ok(body)
}

fn read_request(socket: SOCKET) -> Result<Request, RequestError> {
    let mut buffer: Vec<u8> = Vec::with_capacity(RECV_BUFFER);
    let header_end = loop {
        if let Some(index) = find_header_end(&buffer) {
            break index;
        }
        if find_crlf(&buffer).is_none() && buffer.len() > MAX_REQUEST_LINE {
            return Err(RequestError::new(431, "请求行过长".to_string()));
        }
        if buffer.len() > MAX_REQUEST_LINE + MAX_HEADER_BYTES + 4 {
            return Err(RequestError::new(431, "请求头过大".to_string()));
        }
        let mut chunk = [0u8; RECV_BUFFER];
        let received = unsafe { win::recv(socket, chunk.as_mut_ptr(), RECV_BUFFER as i32, 0) };
        if received > 0 {
            buffer.extend_from_slice(&chunk[..received as usize]);
        } else if received == 0 {
            if buffer.is_empty() {
                return Err(RequestError::quiet("客户端未发送任何数据".to_string()));
            }
            return Err(RequestError::new(
                400,
                "请求头不完整：客户端提前关闭连接".to_string(),
            ));
        } else {
            return Err(RequestError::quiet(format!(
                "读取请求失败: {}",
                socket_error()
            )));
        }
    };

    let header_block = &buffer[..header_end];
    let lines = split_crlf_lines(header_block);
    if lines.is_empty() {
        return Err(RequestError::new(400, "请求行缺失".to_string()));
    }
    let first_line = lines[0];
    if first_line.iter().all(|byte| byte.is_ascii_whitespace()) {
        return Err(RequestError::new(400, "请求行为空".to_string()));
    }
    if first_line.len() > MAX_REQUEST_LINE {
        return Err(RequestError::new(431, "请求行过长".to_string()));
    }
    let header_lines: &[&[u8]] = &lines[1..];
    if header_lines.len() > MAX_HEADER_LINES {
        return Err(RequestError::new(431, "请求头行数过多".to_string()));
    }
    let header_bytes = header_block.len().saturating_sub(first_line.len() + 2);
    if header_bytes > MAX_HEADER_BYTES {
        return Err(RequestError::new(431, "请求头过大".to_string()));
    }

    let request_line = String::from_utf8_lossy(first_line).to_string();
    let mut parts = request_line.split(' ').filter(|part| !part.is_empty());
    let method = match parts.next() {
        Some(value) => value.to_string(),
        None => return Err(RequestError::new(400, "请求行格式错误".to_string())),
    };
    let target = match parts.next() {
        Some(value) => value.to_string(),
        None => return Err(RequestError::new(400, "请求行缺少请求目标".to_string())),
    };
    let (path, query) = match target.find('?') {
        Some(index) => (target[..index].to_string(), target[index + 1..].to_string()),
        None => (target.clone(), String::new()),
    };

    let mut headers: Vec<(String, String)> = Vec::with_capacity(header_lines.len());
    for line in header_lines.iter().copied() {
        if line.is_empty() {
            continue;
        }
        let colon = match line.iter().position(|byte| *byte == b':') {
            Some(index) => index,
            None => return Err(RequestError::new(400, "请求头格式错误：缺少冒号".to_string())),
        };
        let name = String::from_utf8_lossy(&line[..colon]).trim().to_string();
        if name.is_empty() {
            return Err(RequestError::new(400, "请求头名称为空".to_string()));
        }
        let value = String::from_utf8_lossy(&line[colon + 1..]).trim().to_string();
        headers.push((name, value));
    }

    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    for (name, value) in &headers {
        if name.eq_ignore_ascii_case("content-length") {
            match value.parse::<usize>() {
                Ok(length) => content_length = Some(length),
                Err(_) => return Err(RequestError::new(400, "Content-Length 无效".to_string())),
            }
        } else if name.eq_ignore_ascii_case("transfer-encoding")
            && value.to_ascii_lowercase().contains("chunked")
        {
            chunked = true;
        }
    }
    if chunked && content_length.is_some() {
        return Err(RequestError::new(
            400,
            "同时包含 Transfer-Encoding 与 Content-Length".to_string(),
        ));
    }

    let leftover = buffer[header_end + 4..].to_vec();
    let body = if chunked {
        read_chunked_body(socket, leftover)?
    } else if let Some(length) = content_length {
        if length > MAX_BODY_BYTES {
            return Err(RequestError::new(413, "请求体过大".to_string()));
        }
        read_fixed_body(socket, length, leftover)?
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

fn handle_connection(socket: SOCKET, handler: &(dyn Fn(&Request) -> Response + Send + Sync)) {
    match read_request(socket) {
        Ok(request) => {
            let include_body = !request.method.eq_ignore_ascii_case("HEAD");
            let response = handler(&request);
            respond(socket, &response, include_body);
        }
        Err(error) => {
            if !error.respond {
                return;
            }
            let status = error.status;
            let response = Response::json(
                status,
                &Json::obj(vec![
                    ("success", Json::Bool(false)),
                    ("error", Json::str_of(error.message)),
                ]),
            );
            respond(socket, &response, true);
        }
    }
}

/// 活跃连接计数守卫，Drop 时归还名额。
struct ConnectionGuard;

impl ConnectionGuard {
    fn acquire() -> Option<ConnectionGuard> {
        let mut current = ACTIVE_CONNECTIONS.load(Ordering::SeqCst);
        loop {
            if current >= MAX_CONNECTIONS {
                return None;
            }
            match ACTIVE_CONNECTIONS.compare_exchange(
                current,
                current + 1,
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return Some(ConnectionGuard),
                Err(actual) => current = actual,
            }
        }
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        ACTIVE_CONNECTIONS.fetch_sub(1, Ordering::SeqCst);
    }
}

/// 监听套接字与本地地址。bind 成功即可拿到地址，serve 阻塞直到致命错误。
pub struct Server {
    listener: SOCKET,
    local: String,
}

impl Server {
    pub fn bind(host: &str, port: u16) -> Result<Server, String> {
        let address = parse_host(host)?;
        unsafe {
            let mut data = win::WSADATA { opaque: [0u8; 400], align: 0 };
            if win::WSAStartup(0x0202, &mut data) != 0 {
                return Err("WSAStartup 失败".to_string());
            }
        }
        let listener = unsafe { win::socket(win::AF_INET, win::SOCK_STREAM, win::IPPROTO_TCP) };
        if listener == win::INVALID_SOCKET {
            unsafe {
                win::WSACleanup();
            }
            return Err("创建监听套接字失败".to_string());
        }
        let enable: i32 = 1;
        unsafe {
            win::setsockopt(
                listener,
                win::SOL_SOCKET,
                SO_EXCLUSIVEADDRUSE,
                &enable as *const i32 as *const u8,
                size_of::<i32>() as i32,
            );
        }
        let sockaddr = SOCKADDR_IN {
            sin_family: win::AF_INET as i16,
            sin_port: port.to_be(),
            sin_addr: address,
            sin_zero: [0u8; 8],
        };
        let bind_result = unsafe { win::bind(listener, &sockaddr, size_of::<SOCKADDR_IN>() as i32) };
        if bind_result != 0 {
            let code = unsafe { win::WSAGetLastError() };
            unsafe {
                win::closesocket(listener);
                win::WSACleanup();
            }
            return Err(format!("绑定 {}:{} 失败 (错误码 {})", host, port, code));
        }
        if unsafe { win::listen(listener, 128) } != 0 {
            let code = unsafe { win::WSAGetLastError() };
            unsafe {
                win::closesocket(listener);
                win::WSACleanup();
            }
            return Err(format!("监听失败 (错误码 {})", code));
        }
        // bind 之后回读一次，端口传 0 时才能拿到系统实际分配的端口。
        let local = unsafe {
            let mut bound = SOCKADDR_IN {
                sin_family: 0,
                sin_port: 0,
                sin_addr: 0,
                sin_zero: [0u8; 8],
            };
            let mut bound_len = size_of::<SOCKADDR_IN>() as i32;
            if getsockname(listener, &mut bound, &mut bound_len) == 0 {
                address_text(bound.sin_addr, u16::from_be(bound.sin_port))
            } else {
                address_text(address, port)
            }
        };
        Ok(Server { listener, local })
    }

    /// 返回形如 127.0.0.1:8808 的本地地址；端口传 0 时给出系统实际分配的端口。
    pub fn local_addr(&self) -> String {
        self.local.clone()
    }

    pub fn serve<F>(self, handler: F) -> Result<(), String>
    where
        F: Fn(&Request) -> Response + Send + Sync + 'static,
    {
        let listener = self.listener;
        let shared = Arc::new(handler);
        let mut transient_streak = 0usize;
        loop {
            let mut peer = SOCKADDR_IN {
                sin_family: 0,
                sin_port: 0,
                sin_addr: 0,
                sin_zero: [0u8; 8],
            };
            let mut peer_len = size_of::<SOCKADDR_IN>() as i32;
            let client = unsafe { win::accept(listener, &mut peer, &mut peer_len) };
            if client == win::INVALID_SOCKET {
                // accept 失败时 WSAGetLastError 才有效，GetLastError 作为兜底。
                let code = socket_error();
                if code == WSAEINTR || code == WSAEWOULDBLOCK {
                    transient_streak += 1;
                    if transient_streak > TRANSIENT_ERROR_SPINS {
                        thread::sleep(Duration::from_millis(1));
                    }
                    continue;
                }
                let message = format!("accept 失败: {}", code);
                eprintln!("[http] {}", message);
                unsafe {
                    win::closesocket(listener);
                    win::WSACleanup();
                }
                return Err(message);
            }
            transient_streak = 0;
            let guard = match ConnectionGuard::acquire() {
                Some(guard) => guard,
                None => {
                    send_overload(client);
                    unsafe {
                        win::closesocket(client);
                    }
                    continue;
                }
            };
            set_socket_timeouts(client);
            let worker = Arc::clone(&shared);
            let socket_for_thread = client;
            let spawn = thread::Builder::new()
                .name("http-conn".to_string())
                .stack_size(WORKER_STACK_SIZE)
                .spawn(move || {
                    let _guard = guard;
                    handle_connection(socket_for_thread, &*worker);
                    unsafe {
                        win::closesocket(socket_for_thread);
                    }
                });
            if spawn.is_err() {
                send_overload(client);
                unsafe {
                    win::closesocket(client);
                }
                continue;
            }
        }
    }
}

/// 绑定并持续服务；只在绑定/监听或 accept 出现致命错误时返回 Err。
pub fn serve<F>(host: &str, port: u16, handler: F) -> Result<(), String>
where
    F: Fn(&Request) -> Response + Send + Sync + 'static,
{
    Server::bind(host, port)?.serve(handler)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunked_single_chunk() {
        let (body, complete, error) = decode_chunked_body(b"5\r\nhello\r\n0\r\n\r\n");
        assert_eq!(body, b"hello".to_vec());
        assert!(complete);
        assert_eq!(error, None);
    }

    #[test]
    fn chunked_multiple_chunks() {
        let (body, complete, error) = decode_chunked_body(b"1\r\na\r\n1\r\nb\r\n0\r\n\r\n");
        assert_eq!(body, b"ab".to_vec());
        assert!(complete);
        assert_eq!(error, None);
    }

    #[test]
    fn chunked_extension() {
        let (body, complete, error) = decode_chunked_body(b"1;x=y\r\na\r\n0\r\n\r\n");
        assert_eq!(body, b"a".to_vec());
        assert!(complete);
        assert_eq!(error, None);
    }

    #[test]
    fn chunked_trailers() {
        let (body, complete, error) = decode_chunked_body(b"1\r\na\r\n0\r\nX-T: 1\r\nX-U: 2\r\n\r\n");
        assert_eq!(body, b"a".to_vec());
        assert!(complete);
        assert_eq!(error, None);
    }

    #[test]
    fn chunked_zero_body() {
        let (body, complete, error) = decode_chunked_body(b"0\r\n\r\n");
        assert!(body.is_empty());
        assert!(complete);
        assert_eq!(error, None);
    }

    #[test]
    fn chunked_malformed_size() {
        let (_, complete, error) = decode_chunked_body(b"z\r\na\r\n0\r\n\r\n");
        assert!(!complete);
        assert_eq!(error, Some(400));
    }

    #[test]
    fn chunked_bad_terminator() {
        let (_, complete, error) = decode_chunked_body(b"1\r\naX\r\n0\r\n\r\n");
        assert!(!complete);
        assert_eq!(error, Some(400));
    }

    #[test]
    fn chunked_over_cap() {
        let (_, complete, error) = decode_chunked_body(b"800001\r\n");
        assert!(!complete);
        assert_eq!(error, Some(413));
    }

    #[test]
    fn chunked_exact_cap() {
        let mut raw = Vec::new();
        raw.extend_from_slice(b"800000\r\n");
        raw.resize(raw.len() + 8 * 1024 * 1024, b'a');
        raw.extend_from_slice(b"\r\n0\r\n\r\n");
        let (body, complete, error) = decode_chunked_body(&raw);
        assert_eq!(body.len(), 8 * 1024 * 1024);
        assert!(complete);
        assert_eq!(error, None);
    }

    #[test]
    fn chunked_incomplete() {
        let (body, complete, error) = decode_chunked_body(b"5\r\nhel");
        assert!(body.is_empty());
        assert!(!complete);
        assert_eq!(error, None);
    }

    #[test]
    fn chunked_decoder_accepts_fragments() {
        let mut decoder = ChunkedDecoder::new();
        decoder.feed(b"1\r\na\r");
        assert!(!decoder.is_complete());
        decoder.feed(b"\n1\r\nb\r\n0\r\n");
        assert!(!decoder.is_complete());
        decoder.feed(b"\r\n");
        assert!(decoder.is_complete());
        assert_eq!(decoder.into_body(), b"ab".to_vec());
    }

    #[test]
    fn parse_host_accepts_localhost_and_ipv4() {
        let loopback = parse_host("127.0.0.1").unwrap();
        assert_eq!(parse_host("localhost").unwrap(), loopback);
        assert_eq!(parse_host("0.0.0.0").unwrap(), 0);
        assert_eq!(address_text(loopback, 8808), "127.0.0.1:8808");
    }

    #[test]
    fn parse_host_rejects_bad_addresses() {
        assert!(parse_host("999.0.0.1").is_err());
        assert!(parse_host("1.2.3").is_err());
        assert!(parse_host("example.com").is_err());
        assert!(parse_host("").is_err());
    }

    #[test]
    fn reason_phrase_covers_hardening_statuses() {
        assert_eq!(reason_phrase(413), "Payload Too Large");
        assert_eq!(reason_phrase(431), "Request Header Fields Too Large");
        assert_eq!(reason_phrase(400), "Bad Request");
    }

    #[test]
    fn response_headers_are_appended_and_sanitized() {
        let response = Response::text(200, "ok").with_header("X-Test", "a\r\nb");
        assert_eq!(response.headers.len(), 1);
        assert_eq!(response.headers[0].0, "X-Test");
        assert_eq!(sanitize_header_value(&response.headers[0].1), "ab");
        assert!(Response::json(200, &Json::Null).headers.is_empty());
    }

    #[test]
    fn find_header_end_locates_terminator() {
        assert_eq!(find_header_end(b"GET / HTTP/1.1\r\n\r\n"), Some(14));
        assert_eq!(find_header_end(b"GET / HTTP/1.1\r\n"), None);
        assert_eq!(find_header_end(b"\r\n\r\n"), Some(0));
    }

    #[test]
    fn split_lines_handles_blank_request_line() {
        let lines = split_crlf_lines(b"\r\n");
        assert_eq!(lines.len(), 1);
        assert!(lines[0].is_empty());
        assert!(split_crlf_lines(b"").is_empty());
    }
}
