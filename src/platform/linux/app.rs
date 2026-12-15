//! Linux HTTP API 服务（M4）：std::net HTTP + 串行发送 worker。
//!
//! POST / 的校验顺序和文案对齐 Windows/Flask 版本；请求体里的 action 仅
//! sendtext 在 Linux 上可执行，sendpic/sendfile 会由发送层返回 SEND_KIND_UNSUPPORTED。
//! 非环回地址监听必须配置非空 token。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;

use crate::bootstrap;
use crate::config::{self, Config};
use crate::json::Json;
use crate::log;
use crate::platform::linux::http::{Request, Response, Server};
use crate::platform::linux::send::dispatch;
use crate::send::{Kind, Mode};

pub const TARGET: &str = "app";

#[derive(Clone, Copy, Debug)]
pub(crate) enum Action {
    Text,
    Image,
    File,
}

impl Action {
    fn parse(text: &str) -> Option<Action> {
        match text {
            "sendtext" => Some(Action::Text),
            "sendpic" => Some(Action::Image),
            "sendfile" => Some(Action::File),
            _ => None,
        }
    }
    fn kind(self) -> Kind {
        match self {
            Action::Text => Kind::Text,
            Action::Image => Kind::Image,
            Action::File => Kind::File,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Action::Text => "sendtext",
            Action::Image => "sendpic",
            Action::File => "sendfile",
        }
    }
}

struct Job {
    action: Action,
    to: String,
    content: String,
}

/// 轻量队列：队列长度 = 尚未由 worker 处理完的收件人任务数。
pub(crate) struct LinuxQueue {
    tx: Mutex<mpsc::Sender<Job>>,
    rx: Mutex<Option<mpsc::Receiver<Job>>>,
    pending: Arc<AtomicUsize>,
}

impl LinuxQueue {
    pub(crate) fn new() -> LinuxQueue {
        let (tx, rx) = mpsc::channel();
        LinuxQueue {
            tx: Mutex::new(tx),
            rx: Mutex::new(Some(rx)),
            pending: Arc::new(AtomicUsize::new(0)),
        }
    }
    pub(crate) fn start(self: &Arc<Self>) -> Result<(), String> {
        let rx = self
            .rx
            .lock()
            .map_err(|_| "消息队列锁已损坏".to_string())?
            .take();
        let Some(rx) = rx else {
            return Err("消息队列已经启动".to_string());
        };
        let queue = Arc::clone(self);
        thread::Builder::new()
            .name("linux-send-worker".to_string())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    let (result, backend) = dispatch(
                        job.action.kind(),
                        &job.to,
                        &job.content,
                        Mode::Auto,
                        false,
                        None,
                    );
                    if result.success {
                        log_info!(
                            TARGET,
                            "发送成功: to={} action={} backend={}",
                            job.to,
                            job.action.name(),
                            backend
                        );
                    } else {
                        log_warn!(
                            TARGET,
                            "发送失败: to={} action={} code={} message={}",
                            job.to,
                            job.action.name(),
                            result.code,
                            result.message
                        );
                    }
                    queue.pending.fetch_sub(1, Ordering::SeqCst);
                }
            })
            .map(|_| ())
            .map_err(|err| format!("启动发送 worker 失败: {}", err))
    }
    pub(crate) fn add_message(&self, to: &[String], content: &str, action: Action) -> usize {
        let Ok(tx) = self.tx.lock() else {
            return 0;
        };
        let mut queued = 0usize;
        for recipient in to {
            self.pending.fetch_add(1, Ordering::SeqCst);
            let job = Job {
                action,
                to: recipient.clone(),
                content: content.to_string(),
            };
            if tx.send(job).is_ok() {
                queued += 1;
            } else {
                self.pending.fetch_sub(1, Ordering::SeqCst);
            }
        }
        queued
    }
    pub(crate) fn queue_size(&self) -> usize {
        self.pending.load(Ordering::SeqCst)
    }
}

pub(crate) fn host_is_loopback(host: &str) -> bool {
    let trimmed = host.trim();
    if trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    trimmed
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<std::net::IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or(false)
}

fn setup_logging(config: &Config) {
    log::set_level(log::level_from_name(&config.log_level_name()));
    let path = config.log_file_path();
    if let Err(err) = log::install_file_handler(&path) {
        eprintln!("无法打开日志文件: {}", err);
    }
}

/// 服务入口：缺失 config 时自动生成（会打印一次 token），然后阻塞服务。
pub fn run() -> i32 {
    let ensured = match bootstrap::ensure() {
        Ok(value) => value,
        Err(err) => {
            eprintln!("加载配置失败: {}", err);
            return 1;
        }
    };
    if ensured.created {
        println!("已自动生成配置文件: {}", ensured.path.display());
        if let Some(token) = ensured.token.as_deref() {
            println!("API token: {}", token);
        }
        println!("该 token 用于 HTTP API；请妥善保存（可在配置文件中修改）。");
        println!();
    }
    let config = match config::load_from(&ensured.path) {
        Ok(value) => value,
        Err(err) => {
            eprintln!("加载配置失败: {}", err);
            return 1;
        }
    };
    println!("配置加载成功");
    setup_logging(&config);
    let host = config.host();
    if !host_is_loopback(&host)
        && config
            .token()
            .filter(|token| !token.trim().is_empty())
            .is_none()
    {
        eprintln!(
            "拒绝启动：监听非环回地址 {} 时 config.json 必须包含非空 token。",
            host
        );
        return 1;
    }
    let queue = Arc::new(LinuxQueue::new());
    if let Err(err) = queue.start() {
        eprintln!("服务启动失败: {}", err);
        return 1;
    }
    let port = config.port();
    let server = match Server::bind(&host, port) {
        Ok(value) => value,
        Err(err) => {
            log_error!(TARGET, "服务启动失败: {}", err);
            eprintln!("服务启动失败: {}（请检查 config.json 的 host/port）", err);
            return 1;
        }
    };
    let address = server.local_addr();
    log_info!(TARGET, "微信自动化服务启动在 http://{}", address);
    println!();
    println!("========================================");
    println!("微信自动化服务已启动（Linux，AT-SPI + X11/XTest 文本发送）");
    println!("监听地址: http://{}", address);
    println!("API 端点: POST http://{}/", address);
    println!("状态查询: GET http://{}/status", address);
    println!("健康检查: GET http://{}/health", address);
    println!("========================================");
    println!();
    let token = config.token();
    let worker_queue = Arc::clone(&queue);
    let handler = move |request: &Request| handle_request(request, &worker_queue, token.as_deref());
    let result = server.serve(handler);
    match result {
        Ok(()) => 0,
        Err(err) => {
            log_error!(TARGET, "服务异常退出: {}", err);
            eprintln!("服务异常退出: {}", err);
            1
        }
    }
}

fn json_response(status: u16, value: Json) -> Response {
    Response::json(status, &value)
}
fn error_response(status: u16, message: &str) -> Response {
    json_response(
        status,
        Json::obj(vec![
            ("success", Json::Bool(false)),
            ("error", Json::str_of(message)),
        ]),
    )
}

fn allowed_methods(path: &str) -> Option<&'static str> {
    match path {
        "/" => Some("POST, OPTIONS"),
        "/status" | "/health" => Some("GET, HEAD, OPTIONS"),
        _ => None,
    }
}

pub(crate) fn handle_request(
    request: &Request,
    queue: &LinuxQueue,
    token: Option<&str>,
) -> Response {
    if let Some(allow) = allowed_methods(&request.path) {
        match (request.method.as_str(), request.path.as_str()) {
            ("POST", "/") => return handle_send(request, queue, token),
            ("GET", "/status") | ("HEAD", "/status") => return status_response(queue),
            ("GET", "/health") | ("HEAD", "/health") => {
                return json_response(200, Json::obj(vec![("status", Json::str_of("healthy"))]))
            }
            ("OPTIONS", _) => return Response::text(200, "").with_header("Allow", allow),
            _ => {
                return error_response(405, "The method is not allowed for the requested URL.")
                    .with_header("Allow", allow)
            }
        }
    }
    match request.path.as_str() {
        "/favicon.ico" => Response::text(404, "Not Found"),
        _ => error_response(404, "请求的资源不存在"),
    }
}

fn status_response(queue: &LinuxQueue) -> Response {
    json_response(
        200,
        Json::obj(vec![
            ("status", Json::str_of("running")),
            ("queue_size", Json::Int(queue.queue_size() as i64)),
        ]),
    )
}

fn handle_send(request: &Request, queue: &LinuxQueue, token: Option<&str>) -> Response {
    let content_type = request.header("content-type").unwrap_or("");
    let media_type = content_type.split(';').next().unwrap_or("").trim();
    if !media_type.eq_ignore_ascii_case("application/json") {
        let message = "服务器内部错误: 415 Unsupported Media Type: Did not attempt to load JSON data because the request Content-Type was not 'application/json'.";
        log_error!(TARGET, "处理请求时发生错误: 415 Unsupported Media Type");
        return error_response(500, message);
    }
    let body = match std::str::from_utf8(&request.body) {
        Ok(text) => text,
        Err(err) => {
            let message = format!("服务器内部错误: {}", err);
            return error_response(500, &message);
        }
    };
    let parsed = match Json::parse(body) {
        Ok(value) => value,
        Err(err) => return error_response(500, &format!("服务器内部错误: {}", err)),
    };
    if parsed.is_falsy() {
        return error_response(400, "请求体不能为空");
    }
    if !matches!(parsed, Json::Obj(_)) {
        return error_response(400, "缺少必需字段: token");
    }
    if let Err(message) = validate_request_data(&parsed) {
        log_warn!(TARGET, "请求参数验证失败: {}", message);
        return error_response(400, &message);
    }
    let request_token = parsed.get("token").and_then(|item| item.as_str());
    let token_ok = match (token, request_token) {
        (Some(expected), Some(actual)) => expected == actual,
        (None, None) => true,
        _ => false,
    };
    if !token_ok {
        log_warn!(TARGET, "Token 验证失败");
        return error_response(401, "无效的 token");
    }
    let action = parsed
        .get("action")
        .and_then(|item| item.as_str())
        .and_then(Action::parse);
    let Some(action) = action else {
        return error_response(400, "不支持的操作");
    };
    let content = parsed
        .get("content")
        .and_then(|item| item.as_str())
        .unwrap_or_default()
        .to_string();
    let to_list: Vec<String> = match parsed.get("to") {
        Some(Json::Arr(items)) => items
            .iter()
            .map(|item| item.as_str().unwrap_or_default().to_string())
            .collect(),
        _ => Vec::new(),
    };
    let queued_count = queue.add_message(&to_list, &content, action);
    let queue_size = queue.queue_size();
    log_info!(
        TARGET,
        "消息已加入队列: 接收者数量={}, 队列大小={}",
        queued_count,
        queue_size
    );
    json_response(
        200,
        Json::obj(vec![
            ("success", Json::Bool(true)),
            ("message", Json::str_of("消息已加入队列")),
            ("queued_count", Json::Int(queued_count as i64)),
            ("queue_size", Json::Int(queue_size as i64)),
        ]),
    )
}

fn validate_request_data(data: &Json) -> Result<(), String> {
    for field in ["token", "action", "to", "content"] {
        if data.get(field).is_none() {
            return Err(format!("缺少必需字段: {}", field));
        }
    }
    let action = data
        .get("action")
        .and_then(|item| item.as_str())
        .unwrap_or_default();
    if !matches!(action, "sendtext" | "sendpic" | "sendfile") {
        let shown = match data.get("action") {
            Some(Json::Str(text)) => text.clone(),
            Some(other) => other.dumps(),
            None => String::new(),
        };
        return Err(format!("不支持的操作: {}", shown));
    }
    match data.get("to") {
        Some(Json::Arr(items)) => {
            if items.is_empty() {
                return Err("'to' 字段不能为空".to_string());
            }
        }
        Some(_) => return Err("'to' 字段必须是数组".to_string()),
        None => return Err("缺少必需字段: to".to_string()),
    }
    match data.get("content") {
        Some(Json::Str(text)) if !text.is_empty() => {}
        _ => return Err("'content' 字段必须是非空字符串".to_string()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request(method: &str, path: &str, body: &str) -> Request {
        Request {
            method: method.to_string(),
            path: path.to_string(),
            query: String::new(),
            headers: vec![
                ("Content-Type".to_string(), "application/json".to_string()),
                ("Content-Length".to_string(), body.len().to_string()),
            ],
            body: body.as_bytes().to_vec(),
        }
    }
    fn body_json(response: &Response) -> Json {
        Json::parse(&String::from_utf8_lossy(&response.body)).expect("response body is JSON")
    }
    fn header_value<'a>(response: &'a Response, name: &str) -> Option<&'a str> {
        response
            .headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
    fn new_queue() -> LinuxQueue {
        LinuxQueue::new()
    }

    #[test]
    fn validate_reports_fields_in_python_order() {
        let cases = [
            ("{}", "缺少必需字段: token"),
            (r#"{"token": "t"}"#, "缺少必需字段: action"),
            (
                r#"{"token": "t", "action": "zzz", "to": ["a"], "content": "hi"}"#,
                "不支持的操作: zzz",
            ),
            (
                r#"{"token": "t", "action": "sendtext", "to": "a", "content": "hi"}"#,
                "'to' 字段必须是数组",
            ),
            (
                r#"{"token": "t", "action": "sendtext", "to": [], "content": "hi"}"#,
                "'to' 字段不能为空",
            ),
            (
                r#"{"token": "t", "action": "sendtext", "to": ["a"], "content": ""}"#,
                "'content' 字段必须是非空字符串",
            ),
        ];
        for (payload, expected) in cases {
            let data = Json::parse(payload).unwrap();
            assert_eq!(validate_request_data(&data).unwrap_err(), expected);
        }
    }

    #[test]
    fn wrong_token_returns_401_without_enqueueing() {
        let queue = new_queue();
        let response = handle_request(
            &request(
                "POST",
                "/",
                r#"{"token":"bad","action":"sendtext","to":["a"],"content":"hi"}"#,
            ),
            &queue,
            Some("good"),
        );
        assert_eq!(response.status, 401);
        assert_eq!(
            body_json(&response).get("error").and_then(|v| v.as_str()),
            Some("无效的 token")
        );
        assert_eq!(queue.queue_size(), 0);
    }

    #[test]
    fn enqueues_one_message_per_recipient() {
        let queue = new_queue();
        let response = handle_request(
            &request(
                "POST",
                "/",
                r#"{"token":"good","action":"sendtext","to":["a","b"],"content":"hi"}"#,
            ),
            &queue,
            Some("good"),
        );
        assert_eq!(response.status, 200);
        assert_eq!(queue.queue_size(), 2);
        let payload = body_json(&response);
        assert_eq!(
            payload.get("queued_count").and_then(|v| v.as_i64()),
            Some(2)
        );
        assert_eq!(
            payload.get("message").and_then(|v| v.as_str()),
            Some("消息已加入队列")
        );
    }

    #[test]
    fn status_health_options_and_405_match_contract() {
        let queue = new_queue();
        assert_eq!(
            String::from_utf8_lossy(
                &handle_request(&request("GET", "/status", ""), &queue, Some("good")).body
            ),
            r#"{"queue_size": 0, "status": "running"}"#
        );
        assert_eq!(
            String::from_utf8_lossy(
                &handle_request(&request("GET", "/health", ""), &queue, Some("good")).body
            ),
            r#"{"status": "healthy"}"#
        );
        let options = handle_request(&request("OPTIONS", "/status", ""), &queue, Some("good"));
        assert_eq!(options.status, 200);
        assert!(options.body.is_empty());
        assert_eq!(header_value(&options, "allow"), Some("GET, HEAD, OPTIONS"));
        let wrong = handle_request(&request("GET", "/", ""), &queue, Some("good"));
        assert_eq!(wrong.status, 405);
        assert_eq!(header_value(&wrong, "allow"), Some("POST, OPTIONS"));
        assert_eq!(
            handle_request(&request("GET", "/nope", ""), &queue, Some("good")).status,
            404
        );
        assert_eq!(
            handle_request(&request("GET", "/favicon.ico", ""), &queue, Some("good")).status,
            404
        );
    }

    #[test]
    fn rejects_wrong_content_type_and_falsy_body() {
        let queue = new_queue();
        let mut req = request(
            "POST",
            "/",
            r#"{"token":"good","action":"sendtext","to":["a"],"content":"hi"}"#,
        );
        req.headers = vec![("Content-Type".to_string(), "text/plain".to_string())];
        let response = handle_request(&req, &queue, Some("good"));
        assert_eq!(response.status, 500);
        assert!(String::from_utf8_lossy(&response.body).contains("415 Unsupported Media Type"));
        for body in ["null", "{}", "[]", "false", "0", r#""""#] {
            assert_eq!(
                handle_request(&request("POST", "/", body), &queue, Some("good")).status,
                400
            );
        }
        assert_eq!(
            body_json(&handle_request(
                &request("POST", "/", "true"),
                &queue,
                Some("good")
            ))
            .get("error")
            .and_then(|v| v.as_str()),
            Some("缺少必需字段: token")
        );
    }

    #[test]
    fn loopback_detection_is_narrow() {
        assert!(host_is_loopback("127.0.0.1"));
        assert!(host_is_loopback("localhost"));
        assert!(host_is_loopback("::1"));
        assert!(!host_is_loopback("0.0.0.0"));
        assert!(!host_is_loopback("192.168.1.5"));
        assert!(!host_is_loopback("example.com"));
    }
}
