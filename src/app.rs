//! HTTP API 服务，移植自 scripts/app.py（Flask）。
//!
//! 请求/响应契约、校验顺序和中文错误文案与原版逐字一致；HTTP 层用 Winsock
//! 手写实现，不使用任何第三方 crate。

use crate::bootstrap;
use crate::config::{self, Config};
use crate::http_server::{Request, Response};
use crate::json::Json;
use crate::log;
use crate::queue::{Action, MessageQueue};
use crate::util;
use crate::win;
use std::process::Child;
use std::sync::Arc;

pub const TARGET: &str = "app";

/// 服务入口，返回值作为进程退出码。
///
/// 这是「一条命令跑起来」的入口：缺少 config.json 时会自动生成一份并打印
/// token，随后启动 HTTP 服务，不需要手工复制 config.json.example。
pub fn run() -> i32 {
    crate::win::set_console_utf8();

    let ensured = match bootstrap::ensure() {
        Ok(ensured) => ensured,
        Err(err) => {
            println!("加载配置失败: {}", err);
            return 1;
        }
    };
    if ensured.created {
        println!("已自动生成配置文件: {}", ensured.path.display());
        if let Some(token) = ensured.token.as_deref() {
            println!("API token: {}", token);
        }
        println!("该 token 用于 HTTP API 与 send --api 模式，请妥善保存（可在配置文件中修改）。");
        println!();
    }

    let config = match config::load_from(&ensured.path) {
        Ok(config) => config,
        Err(err) => {
            println!("加载配置失败: {}", err);
            return 1;
        }
    };
    println!("配置加载成功");

    setup_logging(&config);
    log_info!(TARGET, "日志系统已初始化");

    let queue = Arc::new(MessageQueue::new(
        config.message_interval(),
        Some(config.lock_mouse_during_send()),
    ));
    if config.visual() {
        queue.set_visual(true);
        log_info!(
            TARGET,
            "已启用视觉兜底模式（截图 + OCR），将不使用 UI Automation"
        );
    }
    queue.start();
    log_info!(TARGET, "消息队列已启动");

    let host = config.host();
    let port = config.port();

    let mut monitor_child = spawn_monitor(&config);
    // 监控子进程加入「父进程退出即一起结束」的 Job Object，避免反复启动服务
    // 后遗留一堆 monitor 进程；Windows 下句柄在进程结束时自动关闭。
    let _monitor_job = assign_monitor_to_job(monitor_child.as_ref());

    let server = match crate::http_server::Server::bind(&host, port) {
        Ok(server) => server,
        Err(err) => {
            log_error!(TARGET, "服务启动失败: {}", err);
            println!("服务启动失败: {}", err);
            queue.stop();
            kill_monitor(&mut monitor_child);
            return 1;
        }
    };
    let address = server.local_addr();

    log_info!(TARGET, "微信自动化服务启动在 http://{}", address);
    println!();
    println!("========================================");
    println!("微信自动化服务已启动");
    println!("监听地址: http://{}", address);
    println!("API 端点: POST http://{}/", address);
    println!("状态查询: GET http://{}/status", address);
    println!("健康检查: GET http://{}/health", address);
    println!("========================================");
    println!();

    // Ctrl+C / 关闭控制台时直接退出；monitor 子进程由 Job Object 一并结束。
    if !win::install_ctrl_handler() {
        log_warn!(TARGET, "无法注册控制台中断处理程序");
    }

    let queue_for_handler = Arc::clone(&queue);
    let config_token = config.token();
    let handler = move |request: &Request| -> Response {
        handle_request(request, &queue_for_handler, config_token.as_deref())
    };

    let result = server.serve(handler);

    log_info!(TARGET, "正在停止消息队列...");
    queue.stop();
    kill_monitor(&mut monitor_child);

    match result {
        Ok(()) => {
            log_info!(TARGET, "服务已停止");
            0
        }
        Err(err) => {
            log_error!(TARGET, "服务异常退出: {}", err);
            println!("服务异常退出: {}", err);
            1
        }
    }
}

/// 配置日志：格式与 Flask 版一致，日志文件写在配置所在目录。
fn setup_logging(config: &Config) {
    log::set_level(log::level_from_name(&config.log_level_name()));
    let path = config.log_file_path();
    if let Err(err) = log::install_file_handler(&path) {
        eprintln!("无法打开日志文件: {}", err);
    }
}

/// monitor_interval > 0 时拉起本二进制的 monitor 子命令。
fn spawn_monitor(config: &Config) -> Option<Child> {
    let interval = config.monitor_interval();
    if interval <= 0.0 {
        log_info!(TARGET, "监控间隔为 0，不启动独立监控进程。");
        return None;
    }

    log_info!(
        TARGET,
        "准备启动微信监控进程 (间隔: {}s)...",
        fmt_number(interval)
    );

    let exe = std::env::current_exe().ok()?;
    match std::process::Command::new(exe).arg("monitor").spawn() {
        Ok(child) => {
            log_info!(TARGET, "监控进程已成功启动，PID: {}", child.id());
            Some(child)
        }
        Err(err) => {
            log_error!(TARGET, "监控进程启动失败: {}", err);
            None
        }
    }
}

#[cfg(windows)]
fn assign_monitor_to_job(child: Option<&Child>) -> Option<win::HANDLE> {
    use std::os::windows::io::AsRawHandle;

    let child = child?;
    let job = win::create_kill_on_close_job()?;
    if win::assign_process_to_job(job, child.as_raw_handle() as win::HANDLE) {
        Some(job)
    } else {
        log_warn!(
            TARGET,
            "无法把监控进程加入 Job Object（关闭服务时需手动结束）"
        );
        win::close_handle(job);
        None
    }
}

/// Linux 版 v1 不启动后台 monitor；Windows 的 Job Object 边界保持原样。
#[cfg(not(windows))]
fn assign_monitor_to_job(_child: Option<&Child>) -> Option<()> {
    None
}

fn kill_monitor(child: &mut Option<Child>) {
    if let Some(child) = child.as_mut() {
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn fmt_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        format!("{}", value)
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

/// 已注册路由允许的方法（与 Flask 自动生成的 OPTIONS/HEAD 行为对齐）。
fn allowed_methods(path: &str) -> Option<&'static str> {
    match path {
        "/" => Some("POST, OPTIONS"),
        "/status" | "/health" => Some("GET, HEAD, OPTIONS"),
        _ => None,
    }
}

fn handle_request(request: &Request, queue: &MessageQueue, token: Option<&str>) -> Response {
    let path = request.path.as_str();

    if let Some(allow) = allowed_methods(path) {
        match (request.method.as_str(), path) {
            ("POST", "/") => return handle_send(request, queue, token),
            ("GET", "/status") | ("HEAD", "/status") => return status_response(queue),
            ("GET", "/health") | ("HEAD", "/health") => {
                return json_response(200, Json::obj(vec![("status", Json::str_of("healthy"))]))
            }
            ("OPTIONS", _) => {
                return Response::text(200, "").with_header("Allow", allow);
            }
            _ => {
                return error_response(405, "The method is not allowed for the requested URL.")
                    .with_header("Allow", allow);
            }
        }
    }

    match path {
        "/favicon.ico" => Response::text(404, "Not Found"),
        _ => error_response(404, "请求的资源不存在"),
    }
}

fn status_response(queue: &MessageQueue) -> Response {
    json_response(
        200,
        Json::obj(vec![
            ("status", Json::str_of("running")),
            ("queue_size", Json::Int(queue.get_queue_size() as i64)),
        ]),
    )
}

fn handle_send(request: &Request, queue: &MessageQueue, token: Option<&str>) -> Response {
    // Flask 3 的 request.get_json() 先检查 Content-Type，不匹配就抛 415，
    // 被 app.py 的 except 捕获后返回 500；这里保持同样的行为。
    let content_type = request.header("content-type").unwrap_or("");
    let media_type = content_type.split(';').next().unwrap_or("").trim();
    if !media_type.eq_ignore_ascii_case("application/json") {
        let message = "服务器内部错误: 415 Unsupported Media Type: Did not attempt to load JSON data because the request Content-Type was not 'application/json'.";
        log_error!(TARGET, "处理请求时发生错误: 415 Unsupported Media Type");
        return error_response(500, message);
    }

    // Python 的 Flask 会先把请求体按 UTF-8 解码，非法字节会抛异常 -> 500。
    let body = match std::str::from_utf8(&request.body) {
        Ok(text) => text,
        Err(err) => {
            let message = format!("服务器内部错误: {}", err);
            log_error!(TARGET, "处理请求时发生错误: {}", err);
            return error_response(500, &message);
        }
    };

    let parsed = match Json::parse(body) {
        Ok(value) => value,
        Err(err) => {
            // Flask 的 request.get_json() 解析失败会落进 except，返回 500。
            let message = format!("服务器内部错误: {}", err);
            log_error!(TARGET, "处理请求时发生错误: {}", err);
            return error_response(500, &message);
        }
    };

    // Python: data = request.get_json(); if not data -> 400 请求体不能为空。
    // 因此 {} / [] / null / false / 0 / 空字符串都按空请求处理。
    if parsed.is_falsy() {
        return error_response(400, "请求体不能为空");
    }
    if !matches!(parsed, Json::Obj(_)) {
        // 非对象但为真的请求体：Python 会在校验里因缺 token 报
        // 缺少必需字段: token，这里统一按该错误返回。
        return error_response(400, "缺少必需字段: token");
    }

    // 与 Python 一致：先记录请求日志，再校验参数。
    let to_repr = match parsed.get("to") {
        Some(Json::Arr(items)) => util::repr_str_list(
            &items
                .iter()
                .map(|item| match item {
                    Json::Str(text) => text.clone(),
                    other => other.dumps(),
                })
                .collect::<Vec<String>>(),
        ),
        Some(other) => other.dumps(),
        None => "[]".to_string(),
    };
    let content_length = match parsed.get("content") {
        Some(Json::Str(text)) => text.chars().count(),
        _ => 0,
    };
    log_info!(
        TARGET,
        "收到消息发送请求: to={}, content_length={}",
        to_repr,
        content_length
    );

    if let Err(message) = validate_request_data(&parsed) {
        log_warn!(TARGET, "请求参数验证失败: {}", message);
        return error_response(400, &message);
    }

    // Python 直接比较 data['token'] == config.get('token')：配置里没有 token
    // 时两边都是 None，请求 token 为 null 也会通过；字符串必须完全一致。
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
        .unwrap_or("sendtext")
        .to_string();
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

    let queued_count = queue.add_message(&to_list, &content, Action::parse(&action));
    let queue_size = queue.get_queue_size();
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

/// 参数校验：顺序与文案与 validate_request_data 完全一致。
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

    fn body_text(response: &Response) -> String {
        String::from_utf8_lossy(&response.body).to_string()
    }

    /// 响应体是 Flask 风格的 JSON（中文按 \uXXXX 转义），断言请解码后比较。
    fn body_json(response: &Response) -> Json {
        Json::parse(&body_text(response)).expect("response body is JSON")
    }

    fn header_value<'a>(response: &'a Response, name: &str) -> Option<&'a str> {
        response
            .headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn new_queue() -> MessageQueue {
        MessageQueue::new(1.0, Some(false))
    }

    #[test]
    fn validate_reports_fields_in_python_order() {
        let cases: Vec<(&str, &str)> = vec![
            ("{}", "缺少必需字段: token"),
            (r#"{"token": "t"}"#, "缺少必需字段: action"),
            (
                r#"{"token": "t", "action": "sendtext"}"#,
                "缺少必需字段: to",
            ),
            (
                r#"{"token": "t", "action": "sendtext", "to": ["a"]}"#,
                "缺少必需字段: content",
            ),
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
            (
                r#"{"token": "t", "action": "sendtext", "to": ["a"], "content": 5}"#,
                "'content' 字段必须是非空字符串",
            ),
        ];
        for (payload, expected) in cases {
            let data = Json::parse(payload).expect("payload parses");
            let error = validate_request_data(&data).expect_err(payload);
            assert_eq!(error, expected, "payload {}", payload);
        }
    }

    #[test]
    fn validate_accepts_all_three_actions() {
        for action in ["sendtext", "sendpic", "sendfile"] {
            let payload = format!(
                r#"{{"token": "t", "action": "{}", "to": ["a"], "content": "hi"}}"#,
                action
            );
            let data = Json::parse(&payload).expect("payload parses");
            assert!(validate_request_data(&data).is_ok(), "action {}", action);
        }
    }

    #[test]
    fn rejects_wrong_token_with_401() {
        let queue = new_queue();
        let response = handle_request(
            &request(
                "POST",
                "/",
                r#"{"token": "bad", "action": "sendtext", "to": ["a"], "content": "hi"}"#,
            ),
            &queue,
            Some("good"),
        );
        assert_eq!(response.status, 401);
        let payload = body_json(&response);
        assert!(matches!(payload.get("success"), Some(Json::Bool(false))));
        assert_eq!(
            payload.get("error").and_then(|item| item.as_str()),
            Some("无效的 token")
        );
        assert_eq!(queue.get_queue_size(), 0);
    }

    #[test]
    fn enqueues_one_message_per_contact() {
        let queue = new_queue();
        let response = handle_request(
            &request(
                "POST",
                "/",
                r#"{"token": "good", "action": "sendtext", "to": ["a", "b"], "content": "hi"}"#,
            ),
            &queue,
            Some("good"),
        );
        assert_eq!(response.status, 200);
        assert_eq!(queue.get_queue_size(), 2);
        let text = body_text(&response);
        assert!(text.contains(r#""queued_count": 2"#), "{}", text);
        assert!(text.contains(r#""queue_size": 2"#), "{}", text);
        assert_eq!(
            body_json(&response)
                .get("message")
                .and_then(|item| item.as_str()),
            Some("消息已加入队列")
        );
    }

    #[test]
    fn status_and_health_routes() {
        let queue = new_queue();
        let status = handle_request(&request("GET", "/status", ""), &queue, Some("good"));
        assert_eq!(status.status, 200);
        assert_eq!(
            body_text(&status),
            r#"{"queue_size": 0, "status": "running"}"#
        );
        let health = handle_request(&request("GET", "/health", ""), &queue, Some("good"));
        assert_eq!(health.status, 200);
        assert_eq!(body_text(&health), r#"{"status": "healthy"}"#);
    }

    #[test]
    fn options_and_405_expose_allow_header() {
        let queue = new_queue();
        let options = handle_request(&request("OPTIONS", "/status", ""), &queue, Some("good"));
        assert_eq!(options.status, 200);
        assert_eq!(header_value(&options, "allow"), Some("GET, HEAD, OPTIONS"));
        assert!(options.body.is_empty());

        let wrong = handle_request(&request("GET", "/", ""), &queue, Some("good"));
        assert_eq!(wrong.status, 405);
        assert_eq!(header_value(&wrong, "allow"), Some("POST, OPTIONS"));

        let unknown = handle_request(&request("OPTIONS", "/nope", ""), &queue, Some("good"));
        assert_eq!(unknown.status, 404);
    }

    #[test]
    fn post_requires_json_content_type() {
        let queue = new_queue();
        let mut req = request(
            "POST",
            "/",
            r#"{"token": "good", "action": "sendtext", "to": ["a"], "content": "hi"}"#,
        );
        req.headers = vec![(
            "Content-Type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        )];
        let response = handle_request(&req, &queue, Some("good"));
        assert_eq!(response.status, 500);
        assert!(body_text(&response).contains("415 Unsupported Media Type"));
        assert_eq!(queue.get_queue_size(), 0);
    }

    #[test]
    fn falsy_bodies_are_empty_requests() {
        let queue = new_queue();
        for body in ["null", "{}", "[]", "false", "0", r#""""#] {
            let response = handle_request(&request("POST", "/", body), &queue, Some("good"));
            assert_eq!(response.status, 400, "body {}", body);
            assert_eq!(
                body_json(&response)
                    .get("error")
                    .and_then(|item| item.as_str()),
                Some("请求体不能为空"),
                "body {}",
                body
            );
        }
    }

    #[test]
    fn truthy_non_object_body_reports_missing_token() {
        let queue = new_queue();
        for body in ["true", "1", "[1]", r#""x""#] {
            let response = handle_request(&request("POST", "/", body), &queue, Some("good"));
            assert_eq!(response.status, 400, "body {}", body);
            assert_eq!(
                body_json(&response)
                    .get("error")
                    .and_then(|item| item.as_str()),
                Some("缺少必需字段: token"),
                "body {}",
                body
            );
        }
    }

    #[test]
    fn invalid_utf8_body_is_500() {
        let queue = new_queue();
        let mut req = request("POST", "/", "");
        req.body = vec![0xff, 0xfe, 0x00];
        let response = handle_request(&req, &queue, Some("good"));
        assert_eq!(response.status, 500);
        let payload = body_json(&response);
        let error = payload
            .get("error")
            .and_then(|item| item.as_str())
            .unwrap_or_default();
        assert!(error.starts_with("服务器内部错误"), "{}", error);
    }

    #[test]
    fn missing_config_token_accepts_null_token_like_python() {
        // Python: data['token'] == config.get('token') -> None == None -> True。
        let queue = new_queue();
        let response = handle_request(
            &request(
                "POST",
                "/",
                r#"{"token": null, "action": "sendtext", "to": ["a"], "content": "hi"}"#,
            ),
            &queue,
            None,
        );
        assert_eq!(response.status, 200);
        assert_eq!(queue.get_queue_size(), 1);
    }

    #[test]
    fn unknown_route_is_404() {
        let queue = new_queue();
        let response = handle_request(&request("GET", "/nope", ""), &queue, Some("good"));
        assert_eq!(response.status, 404);
    }
}
