//! Minimal HTTP client on top of WinHTTP (system library, no external crates).

use std::ffi::c_void;

use crate::win;
use crate::win::HINTERNET;

/// 响应体上限：8 MiB，超出即报错，避免恶意/异常服务端把内存吃光。
const MAX_RESPONSE_BODY: usize = 8 * 1024 * 1024;

/// WinHttpOpen 的访问类型：不使用代理。
/// 等价于 WinHTTP 的 WINHTTP_ACCESS_TYPE_NO_PROXY（值为 1）；win.rs 目前未导出该常量。
const ACCESS_TYPE_NO_PROXY: u32 = 1;

/// 判断主机名是否为本机回环地址（localhost、127.0.0.0/8、::1）。
fn is_loopback_host(host: &str) -> bool {
    let host = host.trim();
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        return ip.is_loopback();
    }
    if let Ok(ip) = host.parse::<std::net::Ipv6Addr>() {
        return ip.is_loopback();
    }
    false
}

#[derive(Debug, Clone)]
pub struct Url {
    pub secure: bool,
    pub host: String,
    pub port: u16,
    pub object: String,
}

impl Url {
    pub fn parse(url: &str) -> Result<Url, String> {
        // 前缀只和原始字符串比较、按字面前缀长度切片：先 to_lowercase 再回切，
        // 遇到 U+0130 这类转小写后字节长度变化的字符会切错位置（甚至 panic）。
        let (secure, rest) = if url
            .get(..8)
            .map_or(false, |head| head.eq_ignore_ascii_case("https://"))
        {
            (true, &url[8..])
        } else if url
            .get(..7)
            .map_or(false, |head| head.eq_ignore_ascii_case("http://"))
        {
            (false, &url[7..])
        } else {
            return Err(format!("URL 必须以 http:// 或 https:// 开头: {}", url));
        };
        let (authority, object) = match rest.find(|c| c == '/' || c == '?' || c == '#') {
            Some(index) => (&rest[..index], &rest[index..]),
            None => (rest, "/"),
        };
        if authority.is_empty() {
            return Err(format!("URL 缺少主机名: {}", url));
        }
        let (host, port_text) = match authority.rfind(':') {
            Some(index) if !authority[index..].contains(']') => {
                (&authority[..index], Some(&authority[index + 1..]))
            }
            _ => (authority, None),
        };
        let host = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_string();
        let mut port = if secure { 443u16 } else { 80u16 };
        if let Some(text) = port_text {
            if !text.is_empty() {
                port = text
                    .parse::<u16>()
                    .map_err(|_| format!("URL 端口无效: {}", url))?;
            }
        }
        // 请求目标里不能带片段标识（#fragment），按 RFC 3986 直接去掉。
        let object = match object.find('#') {
            Some(index) => &object[..index],
            None => object,
        };
        let mut object = object.to_string();
        if object.is_empty() {
            object.push('/');
        }
        Ok(Url {
            secure,
            host,
            port,
            object,
        })
    }
}

#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        let wanted = name.to_lowercase();
        self.headers
            .iter()
            .find(|(key, _)| key.to_lowercase() == wanted)
            .map(|(_, value)| value.as_str())
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).to_string()
    }

    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

struct Handle(HINTERNET);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                win::WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn request(
    method: &str,
    url: &str,
    body: Option<&[u8]>,
    content_type: Option<&str>,
    extra_headers: &[(&str, &str)],
    timeout_secs: u32,
    user_agent: Option<&str>,
) -> Result<Response, String> {
    let parsed = Url::parse(url)?;
    let agent = win::wide(user_agent.unwrap_or("wechat-automation/0.1"));
    unsafe {
        // 访问本机回环地址时绕过系统代理，避免代理配置把 localhost 请求带偏。
        let access_type = if is_loopback_host(&parsed.host) {
            ACCESS_TYPE_NO_PROXY
        } else {
            win::WINHTTP_ACCESS_TYPE_DEFAULT_PROXY
        };
        let session = Handle(win::WinHttpOpen(
            agent.as_ptr(),
            access_type,
            std::ptr::null(),
            std::ptr::null(),
            0,
        ));
        if session.0.is_null() {
            return Err("WinHttpOpen 失败".to_string());
        }
        let timeout = (timeout_secs.max(1) * 1000) as i32;
        win::WinHttpSetTimeouts(session.0, timeout, timeout, timeout, timeout);

        let host = win::wide(&parsed.host);
        let connect = Handle(win::WinHttpConnect(
            session.0,
            host.as_ptr(),
            parsed.port,
            0,
        ));
        if connect.0.is_null() {
            return Err(format!(
                "WinHttpConnect 失败: {}:{}",
                parsed.host, parsed.port
            ));
        }
        let verb = win::wide(method);
        let object = win::wide(&parsed.object);
        let mut flags = 0u32;
        if parsed.secure {
            flags |= win::WINHTTP_FLAG_SECURE;
        }
        let request_handle = Handle(win::WinHttpOpenRequest(
            connect.0,
            verb.as_ptr(),
            object.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            flags,
        ));
        if request_handle.0.is_null() {
            return Err("WinHttpOpenRequest 失败".to_string());
        }
        let mut policy = win::WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
        win::WinHttpSetOption(
            request_handle.0,
            win::WINHTTP_OPTION_REDIRECT_POLICY,
            &mut policy as *mut u32 as *mut c_void,
            4,
        );
        let mut header_text = String::new();
        if let Some(value) = content_type {
            header_text.push_str(&format!("Content-Type: {}\r\n", value));
        }
        for (name, value) in extra_headers {
            header_text.push_str(&format!("{}: {}\r\n", name, value));
        }
        let headers_wide: Vec<u16> = if header_text.is_empty() {
            Vec::new()
        } else {
            win::wide(&header_text)
        };
        let (header_ptr, header_len) = if headers_wide.is_empty() {
            (std::ptr::null(), 0u32)
        } else {
            (headers_wide.as_ptr(), u32::MAX)
        };
        let (body_ptr, body_len) = match body {
            Some(bytes) => (bytes.as_ptr() as *mut c_void, bytes.len() as u32),
            None => (std::ptr::null_mut(), 0u32),
        };
        let ok = win::WinHttpSendRequest(
            request_handle.0,
            header_ptr,
            header_len,
            body_ptr,
            body_len,
            body_len,
            0,
        );
        if ok == 0 {
            return Err(format!(
                "WinHttpSendRequest 失败 (错误码 {})",
                win::last_error()
            ));
        }
        if win::WinHttpReceiveResponse(request_handle.0, std::ptr::null_mut()) == 0 {
            return Err(format!(
                "WinHttpReceiveResponse 失败 (错误码 {})",
                win::last_error()
            ));
        }
        let mut status: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        win::WinHttpQueryHeaders(
            request_handle.0,
            win::WINHTTP_QUERY_STATUS_CODE | win::WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            &mut status as *mut u32 as *mut c_void,
            &mut status_len,
            std::ptr::null_mut(),
        );
        let mut raw_len: u32 = 0;
        win::WinHttpQueryHeaders(
            request_handle.0,
            win::WINHTTP_QUERY_RAW_HEADERS_CRLF,
            std::ptr::null(),
            std::ptr::null_mut(),
            &mut raw_len,
            std::ptr::null_mut(),
        );
        let mut headers: Vec<(String, String)> = Vec::new();
        if raw_len > 2 {
            let mut buffer: Vec<u16> = vec![0u16; (raw_len as usize / 2) + 2];
            let mut buffer_len = (buffer.len() * 2) as u32;
            if win::WinHttpQueryHeaders(
                request_handle.0,
                win::WINHTTP_QUERY_RAW_HEADERS_CRLF,
                std::ptr::null(),
                buffer.as_mut_ptr() as *mut c_void,
                &mut buffer_len,
                std::ptr::null_mut(),
            ) != 0
            {
                let raw = win::from_wide(buffer.as_ptr());
                for line in raw.split("\r\n").skip(1) {
                    if line.is_empty() {
                        continue;
                    }
                    if let Some(index) = line.find(':') {
                        let key = line[..index].trim().to_string();
                        let value = line[index + 1..].trim().to_string();
                        headers.push((key, value));
                    }
                }
            }
        }
        let mut collected: Vec<u8> = Vec::new();
        loop {
            let mut available: u32 = 0;
            if win::WinHttpQueryDataAvailable(request_handle.0, &mut available) == 0 {
                // 查询失败是真实错误；available == 0 才是正常的流结束。
                return Err(format!("读取响应失败 (错误码 {})", win::last_error()));
            }
            if available == 0 {
                break;
            }
            if collected.len() + available as usize > MAX_RESPONSE_BODY {
                return Err(format!("响应体过大 (>8MB): {}", url));
            }
            let mut chunk: Vec<u8> = vec![0u8; available as usize];
            let mut read: u32 = 0;
            if win::WinHttpReadData(
                request_handle.0,
                chunk.as_mut_ptr() as *mut c_void,
                available,
                &mut read,
            ) == 0
            {
                // 读取失败同样要往上抛，不能把截断的 body 当成功返回。
                return Err(format!("读取响应失败 (错误码 {})", win::last_error()));
            }
            if read == 0 {
                break;
            }
            chunk.truncate(read as usize);
            if collected.len() + chunk.len() > MAX_RESPONSE_BODY {
                return Err(format!("响应体过大 (>8MB): {}", url));
            }
            collected.extend_from_slice(&chunk);
        }
        Ok(Response {
            status: status as u16,
            headers,
            body: collected,
        })
    }
}

/// GET 请求，非 2xx 状态也返回 Response（对应 Python requests 不调用 raise_for_status）。
/// 只有网络/协议层失败才返回 Err。
pub fn get_raw(url: &str, timeout_secs: u32, user_agent: Option<&str>) -> Result<Response, String> {
    request("GET", url, None, None, &[], timeout_secs, user_agent)
}

/// POST 一个 JSON body，非 2xx 状态也返回 Response（便于 CLI 解析 401/400 的错误 JSON）。
pub fn post_json_raw(url: &str, body: &str, timeout_secs: u32) -> Result<Response, String> {
    request(
        "POST",
        url,
        Some(body.as_bytes()),
        Some("application/json"),
        &[],
        timeout_secs,
        None,
    )
}

/// 带一个额外请求头（例如 Authorization: Bearer ...）的 JSON POST。
///
/// WinHTTP 的 WinHttpSendRequest 只接受一个 header 块，所以这里把
/// Content-Type 和额外头一起拼进同一个块；返回非 2xx 也算 Response。
pub fn post_json_auth(
    url: &str,
    body: &str,
    header_name: &str,
    header_value: &str,
    timeout_secs: u32,
    user_agent: Option<&str>,
) -> Result<Response, String> {
    request(
        "POST",
        url,
        Some(body.as_bytes()),
        Some("application/json"),
        &[(header_name, header_value)],
        timeout_secs,
        user_agent,
    )
}

/// GET request that fails on non-2xx status, mirroring requests raise_for_status.
pub fn get(url: &str, timeout_secs: u32, user_agent: Option<&str>) -> Result<Response, String> {
    let response = get_raw(url, timeout_secs, user_agent)?;
    if !response.is_success() {
        return Err(format!("HTTP {} 错误: {}", response.status, url));
    }
    Ok(response)
}

/// POST a JSON body; fails on non-2xx status.
pub fn post_json(url: &str, body: &str, timeout_secs: u32) -> Result<Response, String> {
    let response = post_json_raw(url, body, timeout_secs)?;
    if !response.is_success() {
        return Err(format!("HTTP {} 错误: {}", response.status, url));
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_https_url() {
        let url = Url::parse("https://api.wpush.cn/api/v1/send").unwrap();
        assert!(url.secure);
        assert_eq!(url.host, "api.wpush.cn");
        assert_eq!(url.port, 443);
        assert_eq!(url.object, "/api/v1/send");
    }

    #[test]
    fn parses_http_url_with_port_and_query() {
        let url = Url::parse("http://127.0.0.1:8808/health?x=1").unwrap();
        assert!(!url.secure);
        assert_eq!(url.host, "127.0.0.1");
        assert_eq!(url.port, 8808);
        assert_eq!(url.object, "/health?x=1");
    }

    #[test]
    fn parses_bare_host() {
        let url = Url::parse("http://example.com").unwrap();
        assert_eq!(url.host, "example.com");
        assert_eq!(url.port, 80);
        assert_eq!(url.object, "/");
    }

    #[test]
    fn parses_uppercase_scheme() {
        let url = Url::parse("HTTP://Example.COM/x").unwrap();
        assert!(!url.secure);
        assert!(url.host.eq_ignore_ascii_case("example.com"));
        assert_eq!(url.port, 80);
        assert_eq!(url.object, "/x");

        let url = Url::parse("HtTpS://api.example.com").unwrap();
        assert!(url.secure);
        assert_eq!(url.port, 443);
        assert_eq!(url.object, "/");
    }

    #[test]
    fn parses_non_ascii_path_without_panic() {
        let url = Url::parse("http://例子.测试/路径?q=值").unwrap();
        assert_eq!(url.host, "例子.测试");
        assert_eq!(url.object, "/路径?q=值");
    }

    #[test]
    fn strips_url_fragment() {
        let url = Url::parse("http://h/p?x=1#frag").unwrap();
        assert_eq!(url.object, "/p?x=1");

        let url = Url::parse("https://api.example.com/v1/send#section-2").unwrap();
        assert_eq!(url.object, "/v1/send");

        let url = Url::parse("http://h#frag").unwrap();
        assert_eq!(url.object, "/");
    }

    #[test]
    fn rejects_invalid_scheme() {
        let err = Url::parse("ftp://example.com/x").unwrap_err();
        assert!(
            err.contains("URL 必须以 http:// 或 https:// 开头"),
            "got {}",
            err
        );
        assert!(Url::parse("example.com/x").is_err());
        assert!(Url::parse("").is_err());
    }

    #[test]
    fn detects_loopback_hosts() {
        assert!(is_loopback_host("localhost"));
        assert!(is_loopback_host("LocalHost"));
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("127.5.5.5"));
        assert!(is_loopback_host("::1"));
        assert!(!is_loopback_host("example.com"));
        assert!(!is_loopback_host("128.0.0.1"));
        assert!(!is_loopback_host("10.0.0.1"));
    }

    #[test]
    fn response_body_cap_is_eight_mib() {
        assert_eq!(MAX_RESPONSE_BODY, 8 * 1024 * 1024);
    }
}
