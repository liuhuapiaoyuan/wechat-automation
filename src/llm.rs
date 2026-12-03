//! 可选的大模型决策：搜索出现多个相似候选时，让大模型从候选里挑一个。
//!
//! 纯本地工具遇到「用户输入的名称不完整或有错别字」时只有两种选择：猜一个
//! （可能发错群）或者直接失败。启用本模块后，失败之前会先把候选列表交给
//! OpenAI 兼容接口（例如本机网关或公司内网网关），由模型判断哪个候选才是
//! 用户真正想发的会话。
//!
//! 安全约束：
//! * 只能从工具给出的候选里选，模型不能编造候选之外的名字；
//! * 模型返回 index 0 表示无法确定，此时仍然失败，不做任何点击；
//! * 选定之后仍然要过视觉模式的聊天标题 OCR 核验，核验不过就中止。
//!
//! 配置方式（config.json，全部可选）：
//!
//! "llm": {
//!   "base_url": "http://127.0.0.1:3425/v1",
//!   "api_key": "sk-...",
//!   "model": "group/auto-deepseek-v4-1-flash",
//!   "timeout": 20
//! }
//!
//! 也可以用环境变量 WECHAT_AUTOMATION_LLM_BASE_URL、WECHAT_AUTOMATION_LLM_API_KEY、
//! WECHAT_AUTOMATION_LLM_MODEL、WECHAT_AUTOMATION_LLM_TIMEOUT 覆盖。

use crate::config::Config;
use crate::http_client;
use crate::json::Json;

pub const TARGET: &str = "llm";

const DEFAULT_TIMEOUT_SECS: i64 = 20;
const MAX_OUTPUT_TOKENS: i64 = 200;
const USER_AGENT: &str = "wechat-automation/0.1";

/// 大模型决策配置。缺少 base_url 或 model 视为未配置（返回 None）。
#[derive(Clone, Debug)]
pub struct LlmConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub timeout_secs: u32,
}

impl LlmConfig {
    pub fn from_config(config: &Config) -> Option<LlmConfig> {
        let mut base_url = config.opt_str_at(&["llm", "base_url"]).unwrap_or_default();
        let mut api_key = config.opt_str_at(&["llm", "api_key"]).unwrap_or_default();
        let mut model = config.opt_str_at(&["llm", "model"]).unwrap_or_default();
        let mut timeout_secs = config
            .at(&["llm", "timeout"])
            .and_then(|value| value.as_i64())
            .unwrap_or(DEFAULT_TIMEOUT_SECS)
            .clamp(1, 300) as u32;
        if let Some(value) = env_non_empty("WECHAT_AUTOMATION_LLM_BASE_URL") {
            base_url = value;
        }
        if let Some(value) = env_non_empty("WECHAT_AUTOMATION_LLM_API_KEY") {
            api_key = value;
        }
        if let Some(value) = env_non_empty("WECHAT_AUTOMATION_LLM_MODEL") {
            model = value;
        }
        if let Some(value) = env_non_empty("WECHAT_AUTOMATION_LLM_TIMEOUT") {
            if let Ok(parsed) = value.parse::<i64>() {
                timeout_secs = parsed.clamp(1, 300) as u32;
            }
        }
        let base_url = base_url.trim().trim_end_matches('/').to_string();
        let model = model.trim().to_string();
        if base_url.is_empty() || model.is_empty() {
            return None;
        }
        Some(LlmConfig {
            base_url,
            api_key: api_key.trim().to_string(),
            model,
            timeout_secs,
        })
    }

    /// doctor 用的一行描述。
    pub fn describe(&self) -> String {
        let mut text = format!("已配置（{}，model={}", self.base_url, self.model);
        if self.api_key.is_empty() {
            text.push_str("，未设置 api_key");
        }
        text.push('）');
        text
    }

    fn endpoint(&self) -> String {
        format!("{}/chat/completions", self.base_url)
    }
}

fn env_non_empty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// 让大模型从候选里选一个会话。
///
/// candidates 是 (候选文本, 分区名) 列表。返回 Some(i) 表示选中第 i 个候选，
/// None 表示模型认为没有合适的候选（或不确定）。返回 Err 表示调用失败，
/// 调用方应当退回到「直接失败」而不是盲目点击。
pub fn choose_contact(
    config: &LlmConfig,
    target: &str,
    candidates: &[(String, String)],
) -> Result<Option<usize>, String> {
    if candidates.is_empty() {
        return Ok(None);
    }
    let mut list = String::new();
    for (index, (text, section)) in candidates.iter().enumerate() {
        if index > 0 {
            list.push('\n');
        }
        list.push_str(&format!("{}. [{}] {}", index + 1, section, text));
    }
    let user_prompt = format!("用户输入：{}\n候选列表：\n{}", target, list);
    let messages = Json::Arr(vec![
        Json::obj(vec![
            ("role", Json::str_of("system")),
            ("content", Json::str_of(SYSTEM_PROMPT)),
        ]),
        Json::obj(vec![
            ("role", Json::str_of("user")),
            ("content", Json::str_of(user_prompt)),
        ]),
    ]);
    let request = Json::obj(vec![
        ("model", Json::str_of(config.model.clone())),
        ("temperature", Json::Float(0.0)),
        ("max_tokens", Json::Int(MAX_OUTPUT_TOKENS)),
        ("messages", messages),
    ]);
    let body = request.dumps();
    let url = config.endpoint();
    log_debug!(
        TARGET,
        "请求大模型决策: url={}, 候选 {} 个",
        url,
        candidates.len()
    );
    let response = if config.api_key.is_empty() {
        http_client::post_json_raw(&url, &body, config.timeout_secs)
    } else {
        let header_value = format!("Bearer {}", config.api_key);
        http_client::post_json_auth(
            &url,
            &body,
            "Authorization",
            &header_value,
            config.timeout_secs,
            Some(USER_AGENT),
        )
    }
    .map_err(|error| format!("调用大模型接口失败: {}", error))?;
    if !response.is_success() {
        return Err(format!(
            "大模型接口返回 HTTP {}: {}",
            response.status,
            clip(&response.text(), 200)
        ));
    }
    let text = response.text();
    let payload =
        Json::parse(&text).map_err(|error| format!("大模型接口返回的不是 JSON: {}", error))?;
    let content = completion_content(&payload).ok_or_else(|| {
        format!(
            "大模型接口返回里没有 choices[0].message.content: {}",
            clip(&text, 200)
        )
    })?;
    let choice = parse_choice(&content, candidates.len())?;
    match choice {
        Some(index) => log_info!(
            TARGET,
            "大模型选定候选 #{}: {}",
            index + 1,
            candidates[index].0
        ),
        None => log_warn!(TARGET, "大模型认为没有合适的候选（返回 index 0）"),
    }
    Ok(choice)
}

fn completion_content(payload: &Json) -> Option<String> {
    payload
        .get("choices")
        .and_then(|value| value.as_array())
        .and_then(|choices| choices.first())
        .and_then(|choice| choice.get("message"))
        .and_then(|message| message.get("content"))
        .and_then(|value| value.as_str())
        .map(|value| value.to_string())
}

const SYSTEM_PROMPT: &str = concat!(
    "你是微信消息发送工具的会话选择器。用户想给某个联系人或群发消息，",
    "但输入的名称可能不完整、有错别字，或者微信里存在多个相似会话。",
    "请从候选列表里选出用户最可能想发的那个会话。\n",
    "规则：\n",
    "1. 只能从候选列表里选，绝对不能编造候选之外的名字。\n",
    "2. 只有当候选与用户输入明显指同一个会话时才选；只是字面相似但明显是",
    "不同对象（不同公司、不同人、不同群）时不要选。\n",
    "3. 有多个候选都可能，或者都不像时，返回 0。\n",
    "4. 只输出一行 JSON，不要输出任何解释文字，格式为 ",
    "{\"index\": 1, \"reason\": \"简短中文理由\"}，index 为 0 表示无法确定。"
);

/// 从模型回复里取出第一个括号平衡的 JSON 对象（模型可能把 JSON 包在
/// markdown 代码块或解释文字里）。
fn first_json_object(text: &str) -> Option<&str> {
    let start = text.find('{')?;
    let mut depth = 0i64;
    let mut in_string = false;
    let mut escaped = false;
    for (offset, ch) in text[start..].char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    let end = start + offset + ch.len_utf8();
                    return Some(&text[start..end]);
                }
            }
            _ => {}
        }
    }
    None
}

/// 解析模型返回的 {"index": N}。index 从 1 开始，0 表示无法确定。
fn parse_choice(content: &str, candidate_count: usize) -> Result<Option<usize>, String> {
    let object = first_json_object(content)
        .ok_or_else(|| format!("大模型返回内容里没有 JSON: {}", clip(content, 200)))?;
    let value =
        Json::parse(object).map_err(|error| format!("大模型返回的 JSON 解析失败: {}", error))?;
    let index = value
        .get("index")
        .and_then(|value| value.as_i64())
        .ok_or_else(|| format!("大模型返回缺少 index 字段: {}", clip(content, 200)))?;
    if index <= 0 {
        return Ok(None);
    }
    let index = index as usize;
    if index > candidate_count {
        return Err(format!(
            "大模型返回的 index={} 超出候选范围（共 {} 个）",
            index, candidate_count
        ));
    }
    Ok(Some(index - 1))
}

fn clip(text: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (count, ch) in text.chars().enumerate() {
        if count >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 真机联调用：默认忽略，需要本机网关在 127.0.0.1:3425 时手动跑
    /// cargo test --offline -- --ignored live_gateway_picks_candidate
    #[test]
    #[ignore]
    fn live_gateway_picks_candidate() {
        let config = LlmConfig {
            base_url: "http://127.0.0.1:3425/v1".to_string(),
            api_key: String::new(),
            model: "group/auto-deepseek-v4-1-flash".to_string(),
            timeout_secs: 30,
        };
        // 真实场景：用户把「陈伟鹏」打成「陈伟朋」，候选里混着几个同名前缀的会话，
        // 字面相似度都不到强候选阈值，需要大模型挑出同音的那个。
        let candidates = vec![
            ("陈伟鹏".to_string(), "搜索结果".to_string()),
            ("陈伟鹏图片".to_string(), "搜索结果".to_string()),
            ("陈伟鹏science".to_string(), "搜索结果".to_string()),
        ];
        let choice = choose_contact(&config, "陈伟朋", &candidates).expect("llm call");
        assert_eq!(choice, Some(0), "应选中同音的「陈伟鹏」");
    }

    #[test]
    fn endpoint_joins_chat_completions() {
        let config = LlmConfig {
            base_url: "http://127.0.0.1:3425/v1".to_string(),
            api_key: String::new(),
            model: "group/auto-deepseek-v4-1-flash".to_string(),
            timeout_secs: 20,
        };
        assert_eq!(
            config.endpoint(),
            "http://127.0.0.1:3425/v1/chat/completions"
        );
        assert!(config.describe().contains("未设置 api_key"));
    }

    #[test]
    fn first_json_object_skips_prose_and_braces_in_strings() {
        let text = "好的，我选第一个。\n{\"index\": 1, \"reason\": \"名称包含目标\"}";
        assert_eq!(
            first_json_object(text),
            Some("{\"index\": 1, \"reason\": \"名称包含目标\"}")
        );
        assert_eq!(first_json_object("没有 json"), None);
        assert_eq!(first_json_object("{\"a\": \"}\"}"), Some("{\"a\": \"}\"}"));
    }

    #[test]
    fn parse_choice_handles_ranges() {
        assert_eq!(parse_choice("{\"index\": 2}", 3).unwrap(), Some(1));
        assert_eq!(parse_choice("{\"index\": 0}", 3).unwrap(), None);
        assert!(parse_choice("{\"index\": 9}", 3).is_err());
        assert!(parse_choice("{\"reason\": \"x\"}", 3).is_err());
        assert!(parse_choice("no json here", 3).is_err());
    }

    #[test]
    fn clip_keeps_short_text_and_truncates_long_text() {
        assert_eq!(clip("abc", 10), "abc");
        assert_eq!(clip("abcdef", 3), "abc…");
    }
}
