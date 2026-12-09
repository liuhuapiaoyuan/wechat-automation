//! 视觉兜底模式（OCR）：截图 + 中文 OCR（微信内置优先）+ 键鼠操作。
//!
//! Python 原版依赖 UI Automation 控制微信，但微信 4.1+ 对「从未开启过
//! 无障碍模式」的账号不再暴露 UI 树（整个窗口只有 2 个 Pane），此时
//! search_contact_result / send_message_result 必然失败。本模块提供一条
//! 纯视觉的兜底链路：
//!
//! 1. 用 capture 截取微信窗口（可裁剪 + 放大）；
//! 2. 优先用微信 4.x 自带的 OCR（wxocr，原图识别），不可用时回退系统
//!    Windows.Media.Ocr（中文 zh-Hans-CN）；
//! 3. 在搜索结果里找「与目标完全一致」的那一行，点击它；
//! 4. 用 OCR 复核聊天标题，确认无误后才粘贴内容并回车。
//!
//! 任何一步核验失败都会按 Esc 取消，绝不把消息发到错误的会话。

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::capture::{capture_rect, Image};
use crate::clipboard;
use crate::http_client;
use crate::image;
use crate::json::Json;
use crate::keys;
use crate::llm::{self, LlmConfig};
use crate::ocr::{self, OcrText};
use crate::util;
use crate::wechat::{Controller, MatchInfo, SendResult};
use crate::win::{self, HWND, RECT};

const TARGET: &str = "visual";

/// 系统 OCR 默认把截图放大 4 倍（实测 1080p 窗口下中文识别率从
/// 「微启 / 测」提升到完全正确）；微信内置 OCR 用自己的 1x 默认值。
pub const DEFAULT_SCALE: f64 = 4.0;

/// 允许的缩放范围（上限同时受 capture::MAX_OCR_DIMENSION 约束）。
const MIN_SCALE: f64 = 1.0;
const MAX_SCALE: f64 = 6.0;

/// 左侧聊天列表（含搜索浮层）的宽度占窗口宽度的比例。
const CONTENT_LEFT: f64 = 0.30;
/// 搜索浮层的文字行所在纵向范围（避开顶部搜索框）。
const SEARCH_RESULT_TOP: f64 = 0.075;
const SEARCH_RESULT_BOTTOM: f64 = 0.95;
/// 只识别左侧列，避免命中主聊天区里的同名文字。
const SEARCH_COLUMN_WIDTH: f64 = 0.35;
/// 主聊天区顶部标题条的纵向范围。
const TITLE_BOTTOM: f64 = 0.11;
/// 标题裁剪从比正文左边界再往左一点开始：标题文字正好压在窗格左边缘上，
/// 从 0.30W 开始裁会把第一个字切掉一半导致 OCR 丢字。
const TITLE_LEFT: f64 = 0.28;
/// 标题 OCR 允许的相似度：中文 OCR 偶尔会把个别字识别成形近字
/// （实测“文件传输助手”的“输”被识别成“蝓”，5/6 正确），因此不能要求逐字相等。
const TITLE_MATCH_RATIO: f64 = 0.7;
/// 搜索结果模糊匹配阈值：只在没有逐字相等的行时才启用。
const SEARCH_MATCH_RATIO: f64 = 0.8;
/// 本地会话结果行相对窗口左边界的横向范围。分区标题与「搜索网络结果」里的
/// 网页建议更靠左（实测 0.121W / 0.133W），本地结果行缩进到 0.1625W，
/// 这个区间能把搜索框回显、分区标题和网页建议一起排除。
const SEARCH_ROW_LEFT: f64 = 0.145;
const SEARCH_ROW_RIGHT: f64 = 0.30;
/// 候选打分：唯一的强候选直接点击，弱候选交给大模型或明确失败。
const PICK_MIN: f64 = 0.80;
const STRONG_SCORE: f64 = 0.88;
/// 低于 PICK_MIN 但仍有可能是错别字的候选（如「陈伟朋」↔「陈伟鹏」约 0.67）。
/// 只有配置了大模型时才会把它们交给模型判断，本地逻辑绝不直接选。
const SUGGEST_MIN: f64 = 0.45;
/// 交给大模型的最多候选数。
const MAX_LLM_CANDIDATES: usize = 8;
/// 输入框区域（微信 4.x 输入框在窗口下方，长文本会向上撑开）。
/// 输入框上边框距窗口底部的距离（像素）。输入框高度基本固定，
/// 按比例裁剪会随窗口高度漂移，所以用「距底部偏移」定位。
const INPUT_TOP_OFFSET: f64 = 195.0;
/// 输入框底部工具栏距窗口底部的距离（像素），用于把工具栏排除出 OCR 区域。
const INPUT_BOTTOM_OFFSET: f64 = 40.0;
/// 粘贴前点击输入框的位置：窗口宽度比例 + 距窗口底部像素（落在文本区内，避开工具栏）。
const INPUT_CLICK_X: f64 = 0.55;
const INPUT_CLICK_OFFSET: f64 = 120.0;
/// 搜索框点击位置（OCR 认不出「搜索」占位符时的兜底）：
/// 微信 4.x 搜索框在左侧聊天列表顶部，横向约 1/3 窗口宽，纵向贴顶。
const SEARCH_BOX_CLICK_X: f64 = 0.325;
const SEARCH_BOX_CLICK_Y: f64 = 0.05;
/// OCR 复核输入框内容时允许的最小字符覆盖率。
const INPUT_MATCH_RATIO: f64 = 0.5;
const IMAGE_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36";

const WINDOW_NOT_FOUND_MESSAGE: &str = "未找到微信窗口，请确认微信 PC 客户端已启动并登录；如使用精简版或 Ghost 系统，请先开启一次 Windows“讲述人”以激活辅助功能。";

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// 一次截图（已按 scale 放大）及其在屏幕上的位置。
pub struct Frame {
    pub image: Image,
    pub scale: f64,
    pub screen_x: i32,
    pub screen_y: i32,
}

impl Frame {
    pub fn window_width(&self) -> f64 {
        self.image.width as f64 / self.scale
    }

    pub fn window_height(&self) -> f64 {
        self.image.height as f64 / self.scale
    }

    /// 把截图内的坐标（放大后的像素）换算成屏幕物理像素坐标。
    pub fn screen_point(&self, x: f32, y: f32) -> (i32, i32) {
        (
            self.screen_x + (x as f64 / self.scale).round() as i32,
            self.screen_y + (y as f64 / self.scale).round() as i32,
        )
    }
}

/// 微信搜索结果的分区。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Section {
    MostUsed,
    Group,
    Contact,
    /// 「功能」分组：微信把文件传输助手、公众号入口等放在这里，点开同样是会话，
    /// 必须可选中，否则搜索「文件传输助手」只能匹配到聊天记录行。
    Function,
    ChatRecord,
    Web,
    Other,
    Unknown,
}

impl Section {
    fn label(self) -> &'static str {
        match self {
            Section::MostUsed => "最常用",
            Section::Group => "群聊",
            Section::Contact => "联系人",
            Section::Function => "功能",
            Section::ChatRecord => "聊天记录",
            Section::Web => "网络结果",
            Section::Other => "公众号/收藏",
            Section::Unknown => "搜索结果",
        }
    }

    fn priority(self) -> u8 {
        match self {
            Section::MostUsed => 0,
            Section::Group => 1,
            Section::Contact => 2,
            Section::Function => 3,
            // 分区标题可能被截图顶部裁掉，导致真实会话行落进 Unknown；
            // 它必须排在“聊天记录”之前，否则同名候选会被记录行顶掉。
            Section::Unknown => 4,
            Section::ChatRecord => 5,
            Section::Other => 6,
            Section::Web => 7,
        }
    }

    fn is_local(self) -> bool {
        matches!(
            self,
            Section::MostUsed
                | Section::Group
                | Section::Contact
                | Section::Function
                | Section::ChatRecord
        )
    }

    /// 能否作为候选。Unknown 也算：截图区域固定是搜索结果列，分区标题
    /// 可能被截掉或没被 OCR 认出来，不能因此丢掉整段结果。
    fn is_candidate_section(self) -> bool {
        self.is_local() || self == Section::Unknown
    }
}

/// 搜索结果里的一个本地会话候选（已排除主聊天区与网络搜索结果）。
#[derive(Clone, Debug)]
struct Candidate {
    text: String,
    normalized: String,
    section: Section,
    score: f64,
    center: (f32, f32),
    top: f32,
    left: f32,
}

impl Candidate {
    fn info(&self) -> MatchInfo {
        MatchInfo {
            text: self.text.clone(),
            section: self.section.label().to_string(),
            score: (self.score * 1000.0).round() / 1000.0,
        }
    }
}

/// 识别分区标题行（「群聊」「联系人」「聊天记录」「搜索网络结果」等）。
///
/// OCR 常把分区前面的小图标读成额外字符（如「六 搜索网络结果」），
/// 因此用 contains + 长度上限判定，而不是逐字相等。
fn section_header(text: &str) -> Option<Section> {
    let normalized = ocr::normalize(text);
    if normalized.is_empty() || normalized.chars().count() > 12 {
        return None;
    }
    const RULES: &[(&str, Section)] = &[
        ("搜索网络结果", Section::Web),
        ("搜索网络", Section::Web),
        ("网络查找", Section::Web),
        ("最常用", Section::MostUsed),
        ("常用", Section::MostUsed),
        ("群聊", Section::Group),
        ("联系人", Section::Contact),
        ("聊天记录", Section::ChatRecord),
        ("功能", Section::Function),
        ("公众号", Section::Other),
        ("服务号", Section::Other),
        ("小程序", Section::Other),
        ("收藏", Section::Other),
    ];
    for (keyword, section) in RULES {
        if !normalized.contains(keyword) {
            continue;
        }
        if normalized.chars().count() <= keyword.chars().count() + 2 {
            return Some(*section);
        }
    }
    None
}

/// 去掉候选文本尾部的 UI 噪声（时间戳、条数、省略号）。
fn clean_candidate_text(raw: &str) -> String {
    let mut text = raw.trim();
    for _ in 0..3 {
        let before = text;
        text = trim_trailing_token(text, looks_like_time);
        text = trim_trailing_token(text, looks_like_count);
        text = text.trim_end_matches(['…', '·', '.', '。']);
        if text == before {
            break;
        }
    }
    text.trim().to_string()
}

fn trim_trailing_token<'a>(text: &'a str, predicate: fn(&str) -> bool) -> &'a str {
    let trimmed = text.trim_end();
    let Some(position) = trimmed.rfind(char::is_whitespace) else {
        return trimmed;
    };
    let (head, tail) = trimmed.split_at(position);
    if predicate(tail.trim()) {
        head.trim_end()
    } else {
        trimmed
    }
}

fn looks_like_time(token: &str) -> bool {
    if token.is_empty() {
        return false;
    }
    if token.chars().any(|ch| ch.is_ascii_digit()) {
        return token
            .chars()
            .all(|ch| ch.is_ascii_digit() || matches!(ch, '/' | ':' | '-' | '.' | '+'));
    }
    matches!(
        token,
        "昨天"
            | "前天"
            | "今天"
            | "星期一"
            | "星期二"
            | "星期三"
            | "星期四"
            | "星期五"
            | "星期六"
            | "星期日"
            | "星期天"
    )
}

fn looks_like_count(token: &str) -> bool {
    token.contains('条') || (token.starts_with('共') && token.chars().any(|ch| ch.is_ascii_digit()))
}

/// 明显不是会话名的行（提示、预览、省略文本等）。
fn is_noise_line(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    if trimmed.contains("查看全部") {
        return true;
    }
    if trimmed.starts_with('共') && trimmed.contains('条') {
        return true;
    }
    if trimmed.starts_with('【') || trimmed.starts_with('[') {
        return true;
    }
    if trimmed.ends_with("...") || trimmed.ends_with('…') {
        return true;
    }
    if trimmed.contains("没有找到") || trimmed.contains("无搜索结果") {
        return true;
    }
    // 纯时间/日期行（11/21、15:30、2024-11-21）不是会话名。
    if trimmed.chars().any(|ch| ch.is_ascii_digit())
        && trimmed
            .chars()
            .all(|ch| ch.is_ascii_digit() || matches!(ch, '/' | ':' | '-' | '.'))
    {
        return true;
    }
    !trimmed.chars().any(|ch| ch.is_alphanumeric())
}

/// 搜索框回显 / 网页建议行。
///
/// OCR 会把放大镜图标识别成 q、六 等字符；去掉这个图标字符后正好等于
/// 用户输入的行就是它们。这类行点下去会打开浏览器，必须排除。
fn is_web_echo(normalized: &str, target: &str) -> bool {
    if target.is_empty() || normalized == target {
        return false;
    }
    ['q', '六'].iter().any(|prefix| {
        normalized
            .strip_prefix(*prefix)
            .is_some_and(|rest| rest == target)
    })
}

/// 给候选打分：逐字相等最高；「输入是候选的前缀」次之（双源-ERP → 双源-ERP/WMS开发）；
/// 包含与形近再次；其余为 0。
fn score_candidate(target: &str, candidate: &str) -> f64 {
    if target.is_empty() || candidate.is_empty() {
        return 0.0;
    }
    if candidate == target {
        return 1.0;
    }
    let target_len = target.chars().count() as f64;
    let candidate_len = candidate.chars().count() as f64;
    if let Some(rest) = candidate.strip_prefix(target) {
        if !rest.is_empty() && target_len / candidate_len >= 0.34 {
            return 0.88 + 0.10 * (target_len / candidate_len);
        }
    }
    if (candidate.starts_with(target) || candidate.contains(target))
        && target_len / candidate_len >= 0.34
    {
        return 0.86;
    }
    let similarity = similarity(target, candidate);
    if similarity >= SEARCH_MATCH_RATIO {
        return similarity;
    }
    0.0
}

/// 从 OCR 结果里抽取本地会话候选（按 (y,x) 排序后按分区归属过滤）。
fn parse_candidates(
    text: &OcrText,
    scale: f64,
    row_left: f64,
    row_right: f64,
    target: &str,
) -> Vec<Candidate> {
    let mut lines: Vec<&ocr::OcrLine> = text
        .lines
        .iter()
        .filter(|line| !line.text.trim().is_empty())
        .collect();
    lines.sort_by(|a, b| {
        a.bounds
            .y
            .partial_cmp(&b.bounds.y)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(
                a.bounds
                    .x
                    .partial_cmp(&b.bounds.x)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
    });
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut section = Section::Unknown;
    let mut web_boundary: Option<f32> = None;
    for line in lines {
        if let Some(boundary) = web_boundary {
            if line.bounds.y > boundary {
                continue;
            }
        }
        if let Some(header) = section_header(&line.text) {
            section = header;
            if header == Section::Web {
                web_boundary = Some(line.bounds.y);
            }
            continue;
        }
        if !section.is_candidate_section() {
            continue;
        }
        let left = line.bounds.x as f64 / scale;
        if left < row_left || left > row_right {
            continue;
        }
        let value = clean_candidate_text(&line.text);
        if is_noise_line(&value) {
            continue;
        }
        let normalized = ocr::normalize(&value);
        if normalized.is_empty() {
            continue;
        }
        if is_web_echo(&normalized, target) {
            log_debug!(TARGET, "忽略疑似搜索框回显/网页建议行: \"{}\"", value);
            continue;
        }
        let score = score_candidate(target, &normalized);
        let (x, y) = line.center();
        candidates.push(Candidate {
            text: value,
            normalized,
            section,
            score,
            center: (x, y),
            top: line.bounds.y,
            left: line.bounds.x,
        });
    }
    candidates.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.section.priority().cmp(&b.section.priority()))
            .then(
                a.top
                    .partial_cmp(&b.top)
                    .unwrap_or(std::cmp::Ordering::Equal),
            )
    });
    let mut deduped: Vec<Candidate> = Vec::new();
    for candidate in candidates {
        if deduped
            .iter()
            .any(|existing| existing.normalized == candidate.normalized)
        {
            continue;
        }
        log_debug!(
            TARGET,
            "候选: [{}] \"{}\" 相似度={:.2} 位置=({:.0},{:.0})",
            candidate.section.label(),
            candidate.text,
            candidate.score,
            candidate.left,
            candidate.top
        );
        deduped.push(candidate);
    }
    deduped
}

/// 决策结果：选中候选下标 + 选择依据。
#[derive(Debug)]
struct Choice {
    index: usize,
    resolved_by: &'static str,
}

fn format_candidates(candidates: &[Candidate]) -> String {
    candidates
        .iter()
        .take(5)
        .map(|candidate| {
            format!(
                "「{}」（{}，相似度 {:.0}%）",
                candidate.text,
                candidate.section.label(),
                candidate.score * 100.0
            )
        })
        .collect::<Vec<String>>()
        .join("、")
}

/// 从候选里决定要点开哪一个会话。
///
/// 规则：逐字相等直接选；只有一个强候选（前缀/包含/形近）直接选；
/// 否则交给可选的大模型，没有配置大模型就报 AMBIGUOUS_CONTACT。
/// 无论选谁，调用方都必须继续做聊天标题核验。
fn choose_candidate(
    candidates: &[Candidate],
    raw_name: &str,
    llm: &Option<LlmConfig>,
) -> Result<Choice, StepError> {
    if candidates.is_empty() {
        return Err(StepError::new(
            "CONTACT_NOT_FOUND",
            format!(
                "未在微信搜索结果中找到与「{}」匹配的会话（已排除主聊天区与网络搜索结果），为防止误发已安全取消操作。",
                raw_name
            ),
        ));
    }
    // 点“聊天记录”分组的结果打开的是「搜索聊天记录」窗口，不是切换会话；
    // 聊天记录行永不算候选——全被过滤掉时宁可失败，也不点开记录窗口。
    let pool: Vec<usize> = (0..candidates.len())
        .filter(|&index| candidates[index].section != Section::ChatRecord)
        .collect();
    if pool.is_empty() {
        return Err(StepError::new(
            "CONTACT_NOT_FOUND",
            format!(
                "微信搜索结果只返回了「聊天记录」分组（点开是聊天记录搜索窗口，不是会话），没有可直接发送的「{}」。请确认名称，或先在微信里手动打开该会话再重试。",
                raw_name
            ),
        ));
    }
    let best = &candidates[pool[0]];
    if best.score >= 0.999 {
        return Ok(Choice {
            index: pool[0],
            resolved_by: "exact",
        });
    }
    let strong: Vec<usize> = pool
        .iter()
        .copied()
        .filter(|&index| candidates[index].score >= STRONG_SCORE)
        .collect();
    if strong.len() == 1 {
        let index = strong[0];
        let candidate = &candidates[index];
        let resolved_by = if candidate.score >= 0.84 {
            "prefix"
        } else {
            "similar"
        };
        log_info!(
            TARGET,
            "搜索结果没有逐字相等的行，但「{}」是唯一的强候选（相似度 {:.2}），仍会做标题核验",
            candidate.text,
            candidate.score
        );
        return Ok(Choice { index, resolved_by });
    }
    let suggestions: Vec<usize> = pool
        .iter()
        .copied()
        .filter(|&index| candidates[index].score >= PICK_MIN)
        .take(MAX_LLM_CANDIDATES)
        .collect();
    if suggestions.is_empty() {
        // 没有“够像”的候选：名称很可能是错别字（「陈伟朋」↔「陈伟鹏」相似度约
        // 0.67，永远到不了 PICK_MIN）。配置了大模型时把弱候选交给它判断，选中
        // 的名字照样要过标题核验；没配置就照旧失败。
        let weak: Vec<usize> = pool
            .iter()
            .copied()
            .filter(|&index| candidates[index].score >= SUGGEST_MIN)
            .take(MAX_LLM_CANDIDATES)
            .collect();
        if let Some(llm) = llm.as_ref() {
            if !weak.is_empty() {
                let payload: Vec<(String, String)> = weak
                    .iter()
                    .map(|&index| {
                        (
                            candidates[index].text.clone(),
                            candidates[index].section.label().to_string(),
                        )
                    })
                    .collect();
                match llm::choose_contact(llm, raw_name, &payload) {
                    Ok(Some(position)) => {
                        let index = weak[position];
                        log_info!(
                            TARGET,
                            "大模型从 {} 个弱候选里选定「{}」（相似度 {:.2}），仍会做标题核验",
                            weak.len(),
                            candidates[index].text,
                            candidates[index].score
                        );
                        return Ok(Choice {
                            index,
                            resolved_by: "llm",
                        });
                    }
                    Ok(None) => {
                        log_warn!(TARGET, "大模型也无法从弱候选里确定目标（返回 index 0）");
                    }
                    Err(error) => {
                        return Err(StepError::new(
                            "LLM_DECISION_FAILED",
                            format!(
                                "「{}」没有足够接近的搜索结果，调用大模型决策失败（{}），已安全取消。",
                                raw_name, error
                            ),
                        ));
                    }
                }
            }
        }
        return Err(StepError::new(
            "CONTACT_NOT_FOUND",
            format!(
                "未在微信搜索结果中找到与「{}」匹配的会话（最接近的是「{}」，相似度 {:.0}%），为防止误发已安全取消操作。",
                raw_name,
                best.text,
                best.score * 100.0
            ),
        ));
    }
    let listing: String = {
        let listed: Vec<Candidate> = suggestions
            .iter()
            .map(|&index| candidates[index].clone())
            .collect();
        format_candidates(&listed)
    };
    let Some(llm) = llm.as_ref() else {
        return Err(StepError::new(
            "AMBIGUOUS_CONTACT",
            format!(
                "「{}」在微信里匹配到 {} 个相似会话，无法自动确定要发给谁，已安全取消：{}。可以改用完整名称，或在 config.json 配置 llm 段让大模型判断。",
                raw_name,
                suggestions.len(),
                listing
            ),
        ));
    };
    let payload: Vec<(String, String)> = suggestions
        .iter()
        .map(|&index| {
            (
                candidates[index].text.clone(),
                candidates[index].section.label().to_string(),
            )
        })
        .collect();
    match llm::choose_contact(llm, raw_name, &payload) {
        Ok(Some(position)) => Ok(Choice {
            index: suggestions[position],
            resolved_by: "llm",
        }),
        Ok(None) => Err(StepError::new(
            "AMBIGUOUS_CONTACT",
            format!(
                "「{}」在微信里匹配到多个相似会话，大模型也无法确定目标，已安全取消：{}。请改用完整名称。",
                raw_name, listing
            ),
        )),
        Err(error) => Err(StepError::new(
            "LLM_DECISION_FAILED",
            format!(
                "会话候选存在歧义，调用大模型决策失败（{}），已安全取消：{}。",
                error, listing
            ),
        )),
    }
}

/// 视觉模式的微信窗口句柄 + 截图参数。
pub struct Visual {
    pub hwnd: HWND,
    pub rect: RECT,
    pub scale: f64,
    pub lock_mouse: bool,
    /// 可选的大模型决策配置（config.json 的 llm 段），只有候选有歧义时才会用到。
    pub llm: Option<LlmConfig>,
}

impl Visual {
    pub fn attach(scale: f64, lock_mouse: bool) -> Result<Visual, String> {
        // 不要在这里调用 attach_to_default_desktop：把线程切到 "default" 桌面句柄后，
        // mmmojo 的 InitializeMMMojo（微信内置 OCR）会以 0x80000003 直接终止进程。
        // 视觉模式只做截图和 SendInput，本来也不需要桌面句柄。
        let hwnd = win::find_wechat_window().ok_or_else(|| WINDOW_NOT_FOUND_MESSAGE.to_string())?;
        // 微信 4.x 允许把主窗口最小化到托盘：此时窗口句柄仍然存在但是隐藏的，
        // 必须先 ShowWindow 再抢前台，否则后面所有按键都会打到别的窗口上。
        let mut attempt = 0;
        while !win::activate_window(hwnd) && attempt < 4 {
            util::sleep(0.3);
            attempt += 1;
        }
        if win::foreground_window() != hwnd {
            return Err(format!(
                "无法把微信主窗口切换到前台（当前前台窗口句柄 {}，微信窗口 {}）。请先手动点开微信主窗口再重试。",
                win::foreground_window(),
                hwnd
            ));
        }
        util::sleep(0.25);
        let rect = win::window_rect(hwnd).ok_or_else(|| WINDOW_NOT_FOUND_MESSAGE.to_string())?;
        if rect.width() < 120 || rect.height() < 120 {
            return Err(format!(
                "微信窗口尺寸异常（{}x{}），无法进行视觉识别",
                rect.width(),
                rect.height()
            ));
        }
        let scale = normalize_scale(scale);
        log_info!(
            TARGET,
            "视觉模式已绑定微信窗口: hwnd={}, 窗口=({},{})-({},{}), {}x{}, 放大={}x",
            hwnd,
            rect.left,
            rect.top,
            rect.right,
            rect.bottom,
            rect.width(),
            rect.height(),
            scale
        );
        Ok(Visual {
            hwnd,
            rect,
            scale,
            lock_mouse,
            llm: None,
        })
    }

    pub fn from_config() -> Result<Visual, String> {
        let (scale, lock_mouse, llm) = match crate::config::load() {
            Ok(config) => {
                let engine = engine_from_config(&config);
                ocr::set_engine_choice(engine);
                // 微信 OCR 在 1x 下就能稳定识别中文字（放大反而更慢），
                // 系统 OCR 需要 4x 放大才够清楚；显式配置 ocr_scale 时以配置为准。
                let scale = match config.get("ocr_scale").and_then(|value| value.as_f64()) {
                    Some(value) => value,
                    None => default_scale_for(engine),
                };
                (
                    scale,
                    config.bool_or("lock_mouse_during_send", false),
                    LlmConfig::from_config(&config),
                )
            }
            Err(_) => (default_scale_for(ocr::engine_choice()), false, None),
        };
        Ok(Visual::attach(scale, lock_mouse)?.with_llm(llm))
    }

    /// 挂上（或清空）大模型决策配置，供 `--llm` 或调用方覆盖。
    pub fn with_llm(mut self, llm: Option<LlmConfig>) -> Visual {
        self.llm = llm;
        self
    }

    pub fn with_lock_mouse(mut self, value: bool) -> Visual {
        self.lock_mouse = value;
        self
    }

    pub fn activate(&self) -> bool {
        win::activate_window(self.hwnd) || win::foreground_window() == self.hwnd
    }

    /// 输入前确认真的是我们的窗口在前台。否则明确失败，而不是把按键
    /// 发给用户正在使用的其他程序。
    fn require_foreground(&self) -> Result<(), StepError> {
        if self.activate() {
            return Ok(());
        }
        Err(StepError::new(
            "WINDOW_NOT_FOREGROUND",
            format!(
                "微信窗口不在前台（当前前台窗口句柄 {}），已中止操作以免把内容发到其他程序。",
                win::foreground_window()
            ),
        ))
    }

    fn window_rect(&self) -> Result<RECT, String> {
        win::window_rect(self.hwnd).ok_or_else(|| WINDOW_NOT_FOUND_MESSAGE.to_string())
    }

    /// 点击聊天输入框，确保随后的 Ctrl+V 落在输入框里。
    /// 搜索并点击会话之后输入框通常会自己获得焦点，但只要用户动了一下鼠标
    /// 或窗口，焦点就可能跑掉，粘贴内容会进到别处。
    fn focus_input(&self) -> Result<(), StepError> {
        let rect = self
            .window_rect()
            .map_err(|error| StepError::new("WINDOW_NOT_FOUND", error))?;
        let x = rect.left as f64 + rect.width() as f64 * INPUT_CLICK_X;
        let y = rect.top as f64 + rect.height() as f64 - INPUT_CLICK_OFFSET;
        win::click_at(x.round() as i32, y.round() as i32, 0.05);
        util::sleep(0.15);
        self.require_foreground()
    }

    /// 截取窗口内按比例给出的区域，并放大用于 OCR。
    pub fn capture_fraction(&self, fx: f64, fy: f64, fw: f64, fh: f64) -> Result<Frame, String> {
        let rect = self.window_rect()?;
        let width = rect.width() as f64;
        let height = rect.height() as f64;
        if width < 10.0 || height < 10.0 {
            return Err("微信窗口尺寸异常，无法截图".to_string());
        }
        let x = rect.left + (width * fx).round() as i32;
        let y = rect.top + (height * fy).round() as i32;
        let w = ((width * fw).round() as i32).max(1);
        let h = ((height * fh).round() as i32).max(1);
        let raw = capture_rect(x, y, w, h)?;
        let image = raw.scale(self.scale)?;
        Ok(Frame {
            image,
            scale: self.scale,
            screen_x: x,
            screen_y: y,
        })
    }

    pub fn ocr_fraction(
        &self,
        fx: f64,
        fy: f64,
        fw: f64,
        fh: f64,
    ) -> Result<(Frame, OcrText), String> {
        let frame = self.capture_fraction(fx, fy, fw, fh)?;
        let text = ocr::recognize_image(&frame.image)?;
        Ok((frame, text))
    }

    /// Ctrl+F 打开搜索 -> 粘贴联系人名 -> OCR 找最合适的本地会话行 -> 点击 -> 核验标题。
    pub fn search_contact(&self, name: &str) -> SendResult {
        let _guard = InputGuard::new(self.lock_mouse);
        match self.search_contact_step(name) {
            Ok((chosen, resolved_by)) => SendResult::ok(format!("已定位并激活会话「{}」", chosen))
                .with_resolved_by(resolved_by),
            Err(error) => error.fail(),
        }
    }

    /// 只做「搜索 + 定位 + 标题核验」，不发送任何内容（供 --dry-run 使用）。
    pub fn resolve_contact(&self, name: &str) -> SendResult {
        let _guard = InputGuard::new(self.lock_mouse);
        match self.search_contact_step(name) {
            Ok((chosen, resolved_by)) => SendResult::ok(format!(
                "已定位并核验会话「{}」（--dry-run：未发送内容）",
                chosen
            ))
            .with_resolved_by(resolved_by),
            Err(error) => error.fail(),
        }
    }

    /// 微信 4.x 的 Ctrl+F 不会打开搜索浮层；回落到「点击左上角搜索框」。
    ///
    /// 优先按 OCR 找到「搜索」两个字后点它；不少微信版本/主题下这个灰色
    /// 占位符根本识别不出来（实测 4.x 默认主题），这时按几何位置点击——
    /// 搜索框固定在左侧聊天列表顶部，横向位于图标栏右侧约 1/3 窗口宽处。
    /// 返回 false 表示窗口尺寸都拿不到，调用方必须中止，绝不能继续往
    /// 未知焦点里粘贴文字。
    fn click_search_box(&self) -> bool {
        let found = self
            .ocr_fraction(0.0, 0.0, 0.60, 0.10)
            .ok()
            .and_then(|(frame, text)| {
                text.lines
                    .iter()
                    .find(|line| line.normalized().contains("搜索"))
                    .map(|line| {
                        let (cx, cy) = line.center();
                        frame.screen_point(cx, cy)
                    })
            });
        if let Some((sx, sy)) = found {
            log_info!(TARGET, "Ctrl+F 未打开搜索，回落到点击搜索框文字 ({}, {})", sx, sy);
            click_and_restore(sx, sy, 0.45);
            util::sleep(0.25);
            return true;
        }
        let Ok(rect) = self.window_rect() else {
            return false;
        };
        let sx = (rect.left as f64 + rect.width() as f64 * SEARCH_BOX_CLICK_X).round() as i32;
        let sy = (rect.top as f64 + rect.height() as f64 * SEARCH_BOX_CLICK_Y).round() as i32;
        log_info!(TARGET, "搜索框文字未识别，按几何位置点击 ({}, {})", sx, sy);
        click_and_restore(sx, sy, 0.45);
        util::sleep(0.25);
        true
    }

    fn search_contact_step(&self, name: &str) -> Result<(String, String), StepError> {
        let target = ocr::normalize(name);
        if target.is_empty() {
            return Err(StepError::new("INVALID_CONTACT", "接收者名称不能为空"));
        }
        self.require_foreground()?;
        util::sleep(0.25);
        keys::send_keys_default("{Ctrl}f")
            .map_err(|error| StepError::new("SEARCH_BOX_NOT_FOUND", error))?;
        util::sleep(0.4);
        if !self.click_search_box() {
            return Err(StepError::new(
                "SEARCH_BOX_NOT_FOUND",
                "没找到微信搜索框（窗口尺寸获取失败），已中止，避免把联系人名输入到其他位置。",
            ));
        }
        keys::send_keys_default("{Ctrl}a{Back}")
            .map_err(|error| StepError::new("SEARCH_BOX_NOT_FOUND", error))?;
        util::sleep(0.15);
        if !clipboard::set_text(name) {
            return Err(StepError::new(
                "CLIPBOARD_TEXT_FAILED",
                format!("无法把「{}」写入剪贴板", name),
            ));
        }
        keys::send_keys_default("{Ctrl}v")
            .map_err(|error| StepError::new("SEARCH_BOX_NOT_FOUND", error))?;
        util::sleep(0.9);
        let (frame, text) = self
            .ocr_fraction(
                0.0,
                SEARCH_RESULT_TOP,
                SEARCH_COLUMN_WIDTH,
                SEARCH_RESULT_BOTTOM - SEARCH_RESULT_TOP,
            )
            .map_err(|error| StepError::new("OCR_UNAVAILABLE", error))?;
        // 结果列从窗口左边开始裁剪，因此 line.bounds.x / scale 已经是窗口内坐标；
        // 阈值必须用“整个窗口宽度”算，不能用裁剪宽度（那是 0.35W）。
        let window_width = self.rect.width() as f64;
        let row_left = SEARCH_ROW_LEFT * window_width;
        let row_right = SEARCH_ROW_RIGHT * window_width;
        let candidates = parse_candidates(&text, frame.scale, row_left, row_right, &target);
        let infos: Vec<MatchInfo> = candidates.iter().map(Candidate::info).collect();
        let choice = match choose_candidate(&candidates, name, &self.llm) {
            Ok(choice) => choice,
            Err(mut error) => {
                let _ = keys::send_keys_default("{Esc}");
                util::sleep(0.2);
                error.candidates = infos;
                return Err(error);
            }
        };
        let candidate = &candidates[choice.index];
        let (cx, cy) = candidate.center;
        let (sx, sy) = frame.screen_point(cx, cy);
        log_info!(
            TARGET,
            "视觉搜索命中「{}」: OCR 文本行=\"{}\", 分区={}, 相似度={:.2}, 选定方式={}, 屏幕坐标=({}, {})",
            name,
            candidate.text,
            candidate.section.label(),
            candidate.score,
            choice.resolved_by,
            sx,
            sy
        );
        let chosen = candidate.text.clone();
        click_and_restore(sx, sy, 0.7);
        if let Err(mut error) = self.verify_title_step(&chosen) {
            error.candidates = infos;
            error.resolved_by = Some(choice.resolved_by.to_string());
            return Err(error);
        }
        Ok((chosen, choice.resolved_by.to_string()))
    }

    /// OCR 复核主聊天区顶部的会话标题。
    pub fn verify_title(&self, name: &str) -> SendResult {
        let _guard = InputGuard::new(self.lock_mouse);
        match self.verify_title_step(name) {
            Ok(()) => SendResult::ok(format!("会话标题核验通过: 「{}」", name)),
            Err(error) => error.fail(),
        }
    }

    fn verify_title_step(&self, name: &str) -> Result<(), StepError> {
        let wanted = ocr::normalize(name);
        let (_frame, text) = self
            .ocr_fraction(TITLE_LEFT, 0.0, 1.0 - TITLE_LEFT, TITLE_BOTTOM)
            .map_err(|error| StepError::new("OCR_UNAVAILABLE", error))?;
        let matched = text.lines.iter().find(|line| {
            let normalized = line.normalized();
            if normalized.is_empty() || wanted.is_empty() {
                return false;
            }
            if normalized == wanted || normalized.contains(&wanted) {
                return true;
            }
            // 形近字容错：6 个字的标题里错 1 个字仍算通过（5/6 ≈ 0.83）。
            similarity(&wanted, &normalized) >= TITLE_MATCH_RATIO
        });
        if let Some(line) = matched {
            log_info!(
                TARGET,
                "聊天标题核验通过: 目标=「{}」, OCR=「{}」",
                name,
                line.text.trim()
            );
            return Ok(());
        }
        let _ = keys::send_keys_default("{Esc}");
        util::sleep(0.2);
        let seen = text
            .lines
            .iter()
            .map(|line| line.text.trim().to_string())
            .filter(|line| !line.is_empty())
            .collect::<Vec<String>>()
            .join(" / ");
        Err(StepError::new(
            "TARGET_VERIFY_FAILED",
            format!(
                "会话激活核验未通过: 当前聊天标题与目标「{}」不一致（OCR 识别到「{}」），已拦截并拒绝进入发送流程，以防向错误群聊发送内容！",
                name,
                if seen.is_empty() {
                    "未识别到标题".to_string()
                } else {
                    seen
                }
            ),
        ))
    }

    /// 把文本粘贴到输入框，用 OCR 复核后再回车发送。
    pub fn send_text(&self, message: &str) -> SendResult {
        if message.is_empty() {
            return SendResult::fail("EMPTY_CONTENT", "'content' 字段必须是非空字符串");
        }
        let _guard = InputGuard::new(self.lock_mouse);
        match self.send_text_step(message) {
            Ok(()) => SendResult::ok("文本消息发送成功"),
            Err(error) => error.fail(),
        }
    }

    fn send_text_step(&self, message: &str) -> Result<(), StepError> {
        self.require_foreground()?;
        self.focus_input()?;
        if !clipboard::set_text(message) {
            return Err(StepError::new(
                "CLIPBOARD_TEXT_FAILED",
                "无法把消息内容写入剪贴板",
            ));
        }
        keys::send_keys_default("{Ctrl}v")
            .map_err(|error| StepError::new("SEND_TEXT_ERROR", error))?;
        util::sleep(0.5);
        if let Err(error) = self.check_input(message) {
            let _ = keys::send_keys_default("{Ctrl}a{Back}");
            util::sleep(0.1);
            return Err(error);
        }
        keys::send_keys_default("{Enter}")
            .map_err(|error| StepError::new("SEND_TEXT_ERROR", error))?;
        util::sleep(0.6);
        Ok(())
    }

    /// 用 OCR 确认输入框里确实出现了待发送内容（防止粘贴失败却按了回车）。
    fn check_input(&self, expected: &str) -> Result<(), StepError> {
        let height = self.rect.height() as f64;
        let top = ((height - INPUT_TOP_OFFSET) / height).clamp(0.0, 1.0);
        let bottom = ((height - INPUT_BOTTOM_OFFSET) / height).clamp(top + 0.001, 1.0);
        let (_frame, text) = self
            .ocr_fraction(CONTENT_LEFT, top, 1.0 - CONTENT_LEFT, bottom - top)
            .map_err(|error| StepError::new("OCR_UNAVAILABLE", error))?;
        let actual = text.joined_text();
        let actual_normalized = ocr::normalize(&actual);
        let expected_normalized = ocr::normalize(expected);
        if actual_normalized.is_empty() {
            return Err(StepError::new(
                "INPUT_NOT_CONFIRMED",
                "消息未出现在微信输入框（OCR 未识别到内容），已中止发送",
            ));
        }
        let ratio = coverage(&expected_normalized, &actual_normalized);
        if ratio < INPUT_MATCH_RATIO {
            return Err(StepError::new(
                "INPUT_NOT_CONFIRMED",
                format!(
                    "输入框内容与待发送内容不一致（相似度 {:.0}%，OCR 识别到「{}」），已清空草稿并中止发送",
                    ratio * 100.0,
                    clip_text(&actual, 80)
                ),
            ));
        }
        log_info!(TARGET, "输入框内容核验通过: 相似度={:.0}%", ratio * 100.0);
        Ok(())
    }

    /// 图片：http(s) URL 下载后用 CF_DIB 粘贴，本地路径转给 send_file。
    pub fn send_picture(&self, image_url: &str) -> SendResult {
        let value = image_url.trim();
        if !(value.starts_with("http://") || value.starts_with("https://")) {
            return self.send_file(value);
        }
        let _guard = InputGuard::new(self.lock_mouse);
        match self.send_picture_step(value) {
            Ok(()) => SendResult::ok("图片消息发送成功"),
            Err(error) => error.fail(),
        }
    }

    fn send_picture_step(&self, url: &str) -> Result<(), StepError> {
        let dib = download_image_dib(url)?;
        if !clipboard::set_dib(&dib) {
            return Err(StepError::new(
                "IMAGE_CLIPBOARD_FAILED",
                "把图片写入剪贴板失败",
            ));
        }
        self.require_foreground()?;
        self.focus_input()?;
        util::sleep(0.3);
        keys::send_keys_default("{Ctrl}v")
            .map_err(|error| StepError::new("SEND_IMAGE_ERROR", error))?;
        util::sleep(0.8);
        keys::send_keys_default("{Enter}")
            .map_err(|error| StepError::new("SEND_IMAGE_ERROR", error))?;
        util::sleep(0.6);
        Ok(())
    }

    /// 本地文件：CF_HDROP 粘贴后回车。
    pub fn send_file(&self, file_path: &str) -> SendResult {
        let controller = Controller::new(None);
        let (status, resolved) = controller.resolve_local_file(file_path);
        let Some(path) = resolved else {
            return status;
        };
        let _guard = InputGuard::new(self.lock_mouse);
        match self.send_file_step(&path) {
            Ok(()) => SendResult::ok(format!("发送成功: 已发送本地文件「{}」。", path.display())),
            Err(error) => error.fail(),
        }
    }

    fn send_file_step(&self, path: &Path) -> Result<(), StepError> {
        if !clipboard::set_file_list(&[path.to_string_lossy().to_string()]) {
            return Err(StepError::new(
                "FILE_CLIPBOARD_FAILED",
                format!("把文件写入剪贴板失败: {}", path.display()),
            ));
        }
        self.require_foreground()?;
        self.focus_input()?;
        util::sleep(0.3);
        keys::send_keys_default("{Ctrl}v")
            .map_err(|error| StepError::new("SEND_FILE_ERROR", error))?;
        util::sleep(1.0);
        keys::send_keys_default("{Enter}")
            .map_err(|error| StepError::new("SEND_FILE_ERROR", error))?;
        util::sleep(0.6);
        Ok(())
    }
}

/// 搜索 + 发送文本（对外包装，成功文案与原版 wechat.rs 保持一致）。
pub fn search_and_send_text(visual: &Visual, contact: &str, message: &str) -> SendResult {
    let search = visual.search_contact(contact);
    if !search.success {
        return search;
    }
    let send = visual.send_text(message);
    if !send.success {
        return send;
    }
    SendResult::ok(format!("发送成功: 已向「{}」发送文本消息。", contact))
}

/// 搜索 + 发送图片 URL / 本地图片路径。
pub fn search_and_send_picture(visual: &Visual, contact: &str, content: &str) -> SendResult {
    let value = content.trim();
    if !(value.starts_with("http://") || value.starts_with("https://")) {
        return search_and_send_file(visual, contact, value);
    }
    let search = visual.search_contact(contact);
    if !search.success {
        return search;
    }
    let send = visual.send_picture(value);
    if !send.success {
        return send;
    }
    SendResult::ok(format!("发送成功: 已向「{}」发送图片消息。", contact))
}

/// 搜索 + 发送本地文件。
pub fn search_and_send_file(visual: &Visual, contact: &str, content: &str) -> SendResult {
    let controller = Controller::new(None);
    let (status, resolved) = controller.resolve_local_file(content);
    let Some(path) = resolved else {
        return status;
    };
    let resolved_text = path.display().to_string();
    let search = visual.search_contact(contact);
    if !search.success {
        return search;
    }
    let send = visual.send_file(&resolved_text);
    if !send.success {
        return send;
    }
    SendResult::ok(format!(
        "发送成功: 已向「{}」发送本地文件「{}」。",
        contact, resolved_text
    ))
}

/// 视觉模式是否可用（OCR 引擎 + 微信窗口）。
pub fn available() -> bool {
    ocr::ready() && win::find_wechat_window().is_some()
}

/// 给 doctor 子命令输出一行状态。
pub fn describe_status() -> String {
    let window = match win::find_wechat_window() {
        Some(hwnd) => match win::window_rect(hwnd) {
            Some(rect) => format!(
                "微信窗口 hwnd={} ({},{})-({},{}) {}x{}",
                hwnd,
                rect.left,
                rect.top,
                rect.right,
                rect.bottom,
                rect.width(),
                rect.height()
            ),
            None => format!("微信窗口 hwnd={}（无法读取窗口位置）", hwnd),
        },
        None => "未找到微信窗口".to_string(),
    };
    let summary = match ocr::recognizer_summary() {
        Ok(value) => format!("可用（{}）", value),
        Err(error) => format!("不可用（{}）", error),
    };
    let configured = crate::config::load()
        .map(|config| config.ocr_engine())
        .unwrap_or_else(|_| "auto".to_string());
    let engine = format!(
        "{}（配置 ocr_engine={}）",
        ocr::engine_choice().display(),
        configured
    );
    format!(
        "OCR: {}\nOCR 引擎: {}\n{}\n视觉窗口: {}",
        summary,
        engine,
        crate::wxocr::describe(),
        window
    )
}

/// 一步失败（短错误码 + 中文说明）。
#[derive(Debug)]
struct StepError {
    code: &'static str,
    message: String,
    /// 搜索结果里识别到的候选，失败时回传给调用方（Agent 可以据此改名重试）。
    candidates: Vec<MatchInfo>,
    /// 成功/失败时最终是哪种方式确定的目标（exact / prefix / similar / llm）。
    resolved_by: Option<String>,
}

impl StepError {
    fn new(code: &'static str, message: impl Into<String>) -> StepError {
        StepError {
            code,
            message: message.into(),
            candidates: Vec::new(),
            resolved_by: None,
        }
    }

    fn fail(self) -> SendResult {
        let mut result = SendResult::fail(self.code, self.message);
        result.candidates = self.candidates;
        result.resolved_by = self.resolved_by;
        result
    }
}

/// 发送期间的鼠标保护：保存光标位置，可选把光标钉在原地，Drop 时还原。
struct InputGuard {
    original: Option<(i32, i32)>,
    clipped: bool,
}

impl InputGuard {
    fn new(lock_mouse: bool) -> InputGuard {
        if !lock_mouse {
            return InputGuard {
                original: None,
                clipped: false,
            };
        }
        let original = win::get_cursor_pos().map(|point| (point.x, point.y));
        let mut clipped = false;
        if let Some((x, y)) = original {
            let rect = RECT::new(x, y, x + 1, y + 1);
            clipped = win::clip_cursor(Some(&rect));
        }
        InputGuard { original, clipped }
    }
}

impl Drop for InputGuard {
    fn drop(&mut self) {
        if self.clipped {
            win::clip_cursor(None);
        }
        if let Some((x, y)) = self.original {
            win::set_cursor_pos(x, y);
        }
    }
}

fn click_and_restore(x: i32, y: i32, wait_secs: f64) {
    let original = win::get_cursor_pos().map(|point| (point.x, point.y));
    win::click_at(x, y, wait_secs);
    if let Some((ox, oy)) = original {
        win::set_cursor_pos(ox, oy);
    }
}

/// 未显式配置 ocr_scale 时的默认放大倍数：微信 OCR 用原图，系统 OCR 放大 4 倍。
fn default_scale_for(engine: ocr::Engine) -> f64 {
    match engine {
        ocr::Engine::WeChat => 1.0,
        ocr::Engine::System => DEFAULT_SCALE,
        ocr::Engine::Auto => {
            if crate::wxocr::available() {
                1.0
            } else {
                DEFAULT_SCALE
            }
        }
    }
}

fn normalize_scale(scale: f64) -> f64 {
    if !scale.is_finite() || scale <= 0.0 {
        return DEFAULT_SCALE;
    }
    scale.clamp(MIN_SCALE, MAX_SCALE)
}

/// 待发送文本的字符在 OCR 结果里的覆盖率（多重集合匹配）。
pub fn coverage(expected: &str, actual: &str) -> f64 {
    let expected_chars: Vec<char> = expected.chars().collect();
    if expected_chars.is_empty() {
        return 0.0;
    }
    let mut pool: HashMap<char, i64> = HashMap::new();
    for ch in actual.chars() {
        *pool.entry(ch).or_insert(0) += 1;
    }
    let mut matched = 0usize;
    for ch in &expected_chars {
        if let Some(count) = pool.get_mut(ch) {
            if *count > 0 {
                *count -= 1;
                matched += 1;
            }
        }
    }
    matched as f64 / expected_chars.len() as f64
}

/// 对称相似度：匹配字符数 * 2 / (期望长度 + 实际长度)。
///
/// 与 [`coverage`] 的区别：coverage 只看“期望的字是否都出现过”，加长的行
/// （例如搜索历史分组里的「陈伟鹏 11/09」）也能拿满分，会误点；sim 会惩罚
/// 长度差异，因此用于搜索结果和标题的模糊匹配。
pub fn similarity(expected: &str, actual: &str) -> f64 {
    let expected_chars: Vec<char> = expected.chars().collect();
    let actual_chars: Vec<char> = actual.chars().collect();
    let total = expected_chars.len() + actual_chars.len();
    if total == 0 {
        return 0.0;
    }
    let mut pool: HashMap<char, i64> = HashMap::new();
    for ch in &actual_chars {
        *pool.entry(*ch).or_insert(0) += 1;
    }
    let mut matched = 0usize;
    for ch in &expected_chars {
        if let Some(count) = pool.get_mut(ch) {
            if *count > 0 {
                *count -= 1;
                matched += 1;
            }
        }
    }
    matched as f64 * 2.0 / total as f64
}

fn clip_text(text: &str, limit: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= limit {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(limit).collect();
    out.push('…');
    out
}

fn temp_image_path() -> std::path::PathBuf {
    let tick = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_millis())
        .unwrap_or(0);
    let count = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    win::temp_dir().join(format!("wechat_visual_{}_{}.img", tick, count))
}

/// 下载图片 -> 临时文件 -> GDI+ 解码 -> CF_DIB 字节；最多重试 3 次。
fn download_image_dib(url: &str) -> Result<Vec<u8>, StepError> {
    log_info!(TARGET, "开始下载图片: {}", url);
    let mut last_error = String::new();
    for attempt in 0..3 {
        let response = match http_client::get(url, 30, Some(IMAGE_USER_AGENT)) {
            Ok(value) => value,
            Err(error) => {
                last_error = format!("图片下载失败: {}", error);
                if attempt + 1 < 3 {
                    util::sleep(1.0);
                }
                continue;
            }
        };
        if !response.is_success() {
            last_error = format!("图片下载失败: HTTP {}", response.status);
            if attempt + 1 < 3 {
                util::sleep(1.0);
            }
            continue;
        }
        if let Some(content_type) = response.header("content-type") {
            let lower = content_type.to_ascii_lowercase();
            if !lower.starts_with("image/")
                && (lower.contains("text/") || lower.contains("application/json"))
            {
                return Err(StepError::new(
                    "IMAGE_URL_NOT_IMAGE",
                    format!("URL 返回的不是图片类型: {}", content_type),
                ));
            }
        }
        if response.body.is_empty() {
            last_error = "图片下载失败: 响应内容为空".to_string();
            if attempt + 1 < 3 {
                util::sleep(1.0);
            }
            continue;
        }
        let path = temp_image_path();
        if let Err(error) = std::fs::write(&path, &response.body) {
            let _ = std::fs::remove_file(&path);
            last_error = format!("图片下载失败: 无法写入临时文件: {}", error);
            if attempt + 1 < 3 {
                util::sleep(1.0);
            }
            continue;
        }
        let result = image::image_to_dib(&path.to_string_lossy());
        let _ = std::fs::remove_file(&path);
        match result {
            Ok(dib) => {
                log_info!(TARGET, "图片下载并转换为 DIB 成功: {} 字节", dib.len());
                return Ok(dib);
            }
            Err(error) => {
                last_error = format!("图片下载失败: 图片解码失败: {}", error);
                if attempt + 1 < 3 {
                    util::sleep(1.0);
                }
            }
        }
    }
    Err(StepError::new("IMAGE_DOWNLOAD_FAILED", last_error))
}

// ---------------------------------------------------------------------------
// ocr 子命令：把窗口/图片交给系统 OCR，打印文字及其坐标，便于调参。
// ---------------------------------------------------------------------------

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

fn engine_from_config(config: &crate::config::Config) -> ocr::Engine {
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
    fn similarity_penalizes_length_differences() {
        assert_eq!(similarity("文件传输助手", "文件传输助手"), 1.0);
        // 5/6 个字正确：12 个字符里匹配 10 个。
        assert!((similarity("文件传输助手", "文件传输蝓助") - 10.0 / 12.0).abs() < 1e-9);
        // 加长的搜索结果行（“陈伟鹏” + 日期）达不到 0.8 的模糊匹配阈值。
        assert!(similarity("陈伟鹏", "陈伟鹏1109") < 0.8);
        assert_eq!(similarity("", "abc"), 0.0);
        assert_eq!(similarity("abc", ""), 0.0);
    }

    #[test]
    fn coverage_matches_multiset() {
        assert_eq!(coverage("abc", "abc"), 1.0);
        assert_eq!(coverage("abc", "ab"), 2.0 / 3.0);
        assert_eq!(coverage("aa", "a"), 0.5);
        assert_eq!(coverage("abc", "xyz"), 0.0);
        assert_eq!(coverage("", "abc"), 0.0);
    }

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

    #[test]
    fn default_scale_follows_engine() {
        assert_eq!(default_scale_for(ocr::Engine::WeChat), 1.0);
        assert_eq!(default_scale_for(ocr::Engine::System), DEFAULT_SCALE);
    }

    #[test]
    fn normalize_scale_falls_back_and_clamps() {
        assert_eq!(normalize_scale(0.0), DEFAULT_SCALE);
        assert_eq!(normalize_scale(-1.0), DEFAULT_SCALE);
        assert_eq!(normalize_scale(f64::NAN), DEFAULT_SCALE);
        assert_eq!(normalize_scale(0.2), MIN_SCALE);
        assert_eq!(normalize_scale(99.0), MAX_SCALE);
        assert_eq!(normalize_scale(3.0), 3.0);
    }

    #[test]
    fn clip_text_truncates_by_chars() {
        assert_eq!(clip_text("  abc  ", 10), "abc");
        assert_eq!(clip_text("abcdef", 3), "abc…");
        assert_eq!(clip_text("中文测试", 2), "中文…");
    }

    fn ocr_line(text: &str, x: f32, y: f32, width: f32) -> crate::ocr::OcrLine {
        crate::ocr::OcrLine {
            text: text.to_string(),
            bounds: crate::ocr::Bounds {
                x,
                y,
                width,
                height: 14.0,
            },
            words: Vec::new(),
        }
    }

    #[test]
    fn section_header_recognizes_groups_and_web() {
        assert_eq!(section_header("群聊"), Some(Section::Group));
        assert_eq!(section_header("最常用"), Some(Section::MostUsed));
        assert_eq!(section_header("聊天记录:"), Some(Section::ChatRecord));
        assert_eq!(section_header("六 搜索网络结果"), Some(Section::Web));
        assert_eq!(section_header("公众号"), Some(Section::Other));
        // 「功能」分组里是文件传输助手等功能入口，点开就是会话，必须可选中。
        assert_eq!(section_header("功能"), Some(Section::Function));
        // 结果行不是分区标题：太长。
        assert_eq!(section_header("双源-ERP/WMS开发"), None);
        assert_eq!(section_header(""), None);
    }

    #[test]
    fn clean_candidate_text_strips_time_and_trailing_tokens() {
        assert_eq!(clean_candidate_text("文件传输助手。"), "文件传输助手");
        assert_eq!(clean_candidate_text("  陈伟鹏  11/09 "), "陈伟鹏");
        assert_eq!(
            clean_candidate_text("双源-ERP/WMS开发 11:21"),
            "双源-ERP/WMS开发"
        );
        assert_eq!(clean_candidate_text("陈伟鹏 共2条"), "陈伟鹏");
        assert_eq!(clean_candidate_text("黄华彬 星期二"), "黄华彬");
        assert_eq!(clean_candidate_text("文件传输助手 …"), "文件传输助手");
        // 名字里本来就带数字/时间样式的片段，不能被吃光。
        assert_eq!(clean_candidate_text("陈伟鹏1109"), "陈伟鹏1109");
    }

    #[test]
    fn is_noise_line_filters_headers_times_and_previews() {
        assert!(is_noise_line(""));
        assert!(is_noise_line("查看全部(47)"));
        assert!(is_noise_line("共 2 条相关聊天记录"));
        assert!(is_noise_line(
            "【双源 ERP × 门店系统 | 复核请求】feat/gr..."
        ));
        assert!(is_noise_line("没有找到相关的聊天记录"));
        assert!(is_noise_line("11/21"));
        assert!(is_noise_line("15:30"));
        assert!(!is_noise_line("双源-ERP/WMS开发"));
        assert!(!is_noise_line("陈伟鹏"));
    }

    #[test]
    fn is_web_echo_only_matches_magnifier_prefixes() {
        assert!(is_web_echo("q双源erp", "双源erp"));
        assert!(is_web_echo("六双源erp", "双源erp"));
        // 真正的会话名不会被当成回显。
        assert!(!is_web_echo("双源erp", "双源erp"));
        assert!(!is_web_echo("q双源erpwms开发", "双源erp"));
        assert!(!is_web_echo("q双源erp", ""));
    }

    #[test]
    fn score_candidate_rewards_prefix_and_penalizes_unrelated() {
        // 用户输入短名，候选是完整群名：前缀加分，旧版 similarity 只有 0.667。
        let score = score_candidate("双源erp", "双源erpwms开发");
        assert!((score - 0.93).abs() < 1e-9, "score={}", score);
        assert_eq!(score_candidate("双源erp", "双源erp"), 1.0);
        // 候选比用户输入短、只是输入的前缀：故意不当作强候选（“陈伟鹏”是
        // “陈伟鹏science”的前缀，但那是另一个会话），交给相近度/大模型判断。
        assert_eq!(score_candidate("双源erpwms开发", "双源erp"), 0.0);
        // 候选只比输入多一点尾巴（用户少打了字），前缀分支给 0.97。
        let near = score_candidate("双源erpwms开发", "双源erpwms开发x");
        assert!(
            (near - (0.88 + 0.10 * 10.0 / 11.0)).abs() < 1e-9,
            "score={}",
            near
        );
        // 网络搜索建议即便相似度很高也不会超过强候选阈值。
        let web = score_candidate("双源erp", "q双源erp");
        assert!(web < STRONG_SCORE, "score={}", web);
        assert_eq!(score_candidate("", "双源erp"), 0.0);
        assert_eq!(score_candidate("陈伟鹏", "王伟坚"), 0.0);
    }

    #[test]
    fn parse_candidates_keeps_only_result_column_rows() {
        // 复刻 m04086 现场：1066x940 窗口，搜索结果列带分区标题、同名聊天记录、
        // 预览行与“搜索网络结果”，只有 0.145W..0.30W 那一列是本地会话。
        let width = 1066.0;
        let lines = vec![
            ocr_line("双源-ERP", 142.1, 48.8, 120.0), // 搜索框回显
            ocr_line("群聊", 128.8, 79.9, 40.0),      // 分区标题
            ocr_line("双源-ERP/WMS开发", 173.2, 128.7, 160.0),
            ocr_line("聊天记录", 128.8, 177.6, 60.0),
            ocr_line("双源-ERP/WMS开发", 173.2, 213.1, 160.0),
            ocr_line("11/21", 395.0, 213.1, 40.0),
            ocr_line(
                "【双源ERP x 门店系统 | 复核请求】feat/gr...",
                177.7,
                235.3,
                300.0,
            ),
            ocr_line("六 搜索网络结果", 128.8, 275.2, 160.0),
            ocr_line("Q双源-ERP", 128.8, 306.3, 120.0),
            ocr_line("双源ct", 142.1, 341.8, 80.0),
        ];
        let text = crate::ocr::OcrText {
            text: String::new(),
            lines,
        };
        let candidates = parse_candidates(
            &text,
            1.0,
            SEARCH_ROW_LEFT * width,
            SEARCH_ROW_RIGHT * width,
            "双源erp",
        );
        assert_eq!(candidates.len(), 1, "{:?}", candidates);
        assert_eq!(candidates[0].text, "双源-ERP/WMS开发");
        assert_eq!(candidates[0].section, Section::Group);
        assert!(candidates[0].score > STRONG_SCORE);
    }

    #[test]
    fn parse_candidates_accepts_rows_without_section_header() {
        // 分区标题被截图边裁掉时，行仍然是合法候选（Unknown 也算本地结果）。
        let lines = vec![ocr_line("文件传输助手", 173.0, 60.0, 160.0)];
        let text = crate::ocr::OcrText {
            text: String::new(),
            lines,
        };
        let candidates = parse_candidates(&text, 1.0, 150.0, 320.0, "文件传输助手");
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].section, Section::Unknown);
        assert_eq!(candidates[0].score, 1.0);
    }

    fn candidate(text: &str, section: Section, score: f64, y: f32) -> Candidate {
        Candidate {
            text: text.to_string(),
            normalized: ocr::normalize(text),
            section,
            score,
            center: (100.0, y + 7.0),
            top: y,
            left: 173.0,
        }
    }

    #[test]
    fn choose_candidate_prefers_exact_then_unique_strong() {
        let exact = vec![candidate("文件传输助手", Section::Group, 1.0, 100.0)];
        let choice = choose_candidate(&exact, "文件传输助手", &None).expect("exact");
        assert_eq!(choice.index, 0);
        assert_eq!(choice.resolved_by, "exact");

        let strong = vec![candidate("双源-ERP/WMS开发", Section::Group, 0.93, 100.0)];
        let choice = choose_candidate(&strong, "双源-ERP", &None).expect("strong");
        assert_eq!(choice.index, 0);
        assert_eq!(choice.resolved_by, "prefix");
    }

    #[test]
    fn choose_candidate_prefers_real_conversation_over_chat_record() {
        // 同一会话同时出现在「群聊」与「聊天记录」：点记录行会开记录窗口，
        // 必须优先选真正的会话行，哪怕它的分数更低。
        let options = vec![
            candidate("双源-ERP/WMS开发", Section::ChatRecord, 1.0, 220.0),
            candidate("双源-ERP/WMS开发", Section::Group, 0.93, 130.0),
        ];
        let choice = choose_candidate(&options, "双源-ERP", &None).expect("group");
        assert_eq!(choice.index, 1);
        assert_eq!(choice.resolved_by, "prefix");
    }

    #[test]
    fn choose_candidate_refuses_ambiguity_without_llm() {
        let options = vec![
            candidate("双源-ERP/WMS开发", Section::Group, 0.82, 100.0),
            candidate("双源-ERP 门店", Section::Contact, 0.81, 130.0),
        ];
        let error = choose_candidate(&options, "双源-ERP", &None).expect_err("ambiguous");
        assert_eq!(error.code, "AMBIGUOUS_CONTACT");
        assert!(
            error.message.contains("双源-ERP/WMS开发"),
            "{}",
            error.message
        );
        assert!(error.message.contains("llm"), "{}", error.message);
    }

    #[test]
    fn choose_candidate_accepts_function_entry() {
        // 搜索「文件传输助手」时它落在「功能」分组，不是联系人分组。
        let options = vec![candidate("文件传输助手", Section::Function, 1.0, 130.0)];
        let choice = choose_candidate(&options, "文件传输助手", &None).expect("function");
        assert_eq!(choice.index, 0);
        assert_eq!(choice.resolved_by, "exact");
    }

    #[test]
    fn choose_candidate_refuses_chat_record_only() {
        // 只有聊天记录行时不能点（会打开搜索聊天记录窗口），直接失败。
        let options = vec![
            candidate("AI教育团队", Section::ChatRecord, 0.0, 130.0),
            candidate(
                "森屿与文件传输助手的聊天记录",
                Section::ChatRecord,
                0.86,
                190.0,
            ),
        ];
        let error = choose_candidate(&options, "文件传输助手", &None).expect_err("records");
        assert_eq!(error.code, "CONTACT_NOT_FOUND");
        assert!(error.message.contains("聊天记录"), "{}", error.message);
    }

    #[test]
    fn choose_candidate_reports_closest_when_nothing_passes() {
        let weak = vec![candidate("双源ct", Section::Other, 0.5, 100.0)];
        let error = choose_candidate(&weak, "双源-ERP", &None).expect_err("nothing");
        assert_eq!(error.code, "CONTACT_NOT_FOUND");
        assert!(error.message.contains("最接近的是"), "{}", error.message);
    }
}
