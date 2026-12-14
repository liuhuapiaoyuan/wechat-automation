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
//!
//! 结构：
//! - 本文件：窗口/截图/OCR 基础能力、候选行解析与打分、会话定位的公共步骤；
//! - `text`：文本消息链路（搜索 → 核验标题 → 粘贴 → 复核 → 回车）；
//! - `transfer`：图片（下载成 DIB 粘贴）与本地文件（CF_HDROP 粘贴）；
//! - `ocr_cli`：独立 `ocr` 子命令。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::capture::{capture_rect, Image};
use crate::llm::{self, LlmConfig};
use crate::ocr::{self, OcrText};
use crate::send::{MatchInfo, SendResult};
use crate::util;
use crate::win::{self, HWND, RECT};

const TARGET: &str = "visual";

mod ocr_cli;
mod text;
mod transfer;

pub use self::ocr_cli::run_ocr_cli;
pub use self::text::search_and_send_text;
pub use self::transfer::{search_and_send_file, search_and_send_picture};

use self::ocr_cli::engine_from_config;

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
/// 输入框核验裁剪区的左边界（窗口宽度比例）。
///
/// 不能直接用 CONTENT_LEFT(0.30)：实测输入框里的正文从 0.297W 左右起笔，
/// 从 0.30W 裁会把第一个字切掉一半，OCR 读出来是「ROBE-1936」这种缺字结果
/// （2026-12-14 19:36 实测）。0.285W 仍在聊天区分隔线右侧，不会把左侧会话
/// 列表带进来。
const INPUT_LEFT: f64 = 0.285;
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
        ("最常使用", Section::MostUsed),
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
fn without_whitespace(text: &str) -> String {
    text.chars().filter(|ch| !ch.is_whitespace()).collect()
}

fn is_noise_line(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    // 内置 OCR 偶尔逐字加空格（「查 看 全 部」）；先去掉全部空白，再判噪点。
    // 注意只 remove 空白、不去标点，后面还要靠省略号/方括号判形态。
    let compact = without_whitespace(trimmed);
    if compact.is_empty() {
        return true;
    }
    if compact.contains("查看全部") {
        return true;
    }
    if compact.starts_with('共') && compact.contains('条') {
        return true;
    }
    if compact.starts_with('【') || compact.starts_with('[') {
        return true;
    }
    if compact.ends_with("...") || compact.ends_with('…') {
        return true;
    }
    if compact.contains("没有找到") || compact.contains("无搜索结果") {
        return true;
    }
    // 纯时间/日期行（11/21、15:30、2024-11-21）不是会话名。
    if compact.chars().any(|ch| ch.is_ascii_digit())
        && compact
            .chars()
            .all(|ch| ch.is_ascii_digit() || matches!(ch, '/' | ':' | '-' | '.'))
    {
        return true;
    }
    !compact.chars().any(|ch| ch.is_alphanumeric())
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

/// 左栏当前的样子：会话列表，还是搜索面板（以及面板里有没有结果）。
///
/// 必须是三态而不是 bool。微信 4.x 关闭搜索面板时，左栏就是普通会话列表，而
/// 会话列表里本来就可能有「公众号」「群聊」「联系人」这类名字——用分区标题判
/// 「面板开没开」会把关闭状态判成打开：2026-12-14 19:06 实测过一次，判据被
/// 会话列表里那行「公众号」骗过，随后 Ctrl+A / Ctrl+V 落进聊天输入框，把联系人名
/// 打进了群聊的输入框（只差一个回车）。所以锚点只认面板独有、会话列表绝不会有
/// 的字样，且必须从行首开始匹配。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PanelState {
    /// 面板没展开，左栏是普通会话列表。
    Closed,
    /// 面板展开，但还没出现这次搜索的结果痕迹（多半停在「最近在搜」首页）。
    Home,
    /// 面板展开且已经渲染出这次搜索的结果。
    Results,
}

impl PanelState {
    pub(crate) fn label(self) -> &'static str {
        match self {
            PanelState::Closed => "面板没展开",
            PanelState::Home => "面板已展开但还没出结果",
            PanelState::Results => "已显示搜索结果",
        }
    }
}

/// 面板锚点的长度上限。
///
/// 锚点都是「最常用」「包含:xx」这类短标签。OCR 会把一整行拼成长句，开头碰巧
/// 撞上锚点也不能算面板证据——会话列表的消息预览可以很长。
const PANEL_MARKER_MAX_CHARS: usize = 24;

/// 这一行够不够短，短到可以当面板标签看。
fn short_panel_line(normalized: &str) -> bool {
    normalized.chars().count() <= PANEL_MARKER_MAX_CHARS
}

/// 有搜索结果时才会出现的锚点（「查看全部(N)」「没有找到」「最常用」标题、
/// 群聊行的「包含:关键词」副标题）。
///
/// `normalized` 已去掉标点，不能用来判「包含:」；`compact` 只去空白、保留冒号，
/// 用于识别群聊结果副标题（OCR 逐字加空格时也能匹配）。
fn panel_results_marker(normalized: &str, compact: &str) -> bool {
    const MARKERS: [&str; 4] = ["最常用", "最常使用", "查看全部", "没有找到"];
    if !short_panel_line(normalized) {
        return false;
    }
    if MARKERS.iter().any(|marker| normalized.starts_with(marker)) {
        return true;
    }
    // 群聊结果行的副标题形如「包含:大头壳麻麻」，冒号是面板独有的格式；
    // 会话列表的消息预览不会带这个冒号。
    compact.starts_with("包含:") || compact.starts_with("包含：")
}

/// 只要搜索面板展开就会出现、会话列表里不会出现的锚点。
fn panel_open_marker(normalized: &str) -> bool {
    const OPEN: [&str; 5] = [
        "搜索网络",
        "网络查找",
        "最近在搜",
        "最近搜索",
        "文章公众号视频号",
    ];
    short_panel_line(normalized) && OPEN.iter().any(|marker| normalized.starts_with(marker))
}

/// 判断左栏是会话列表还是搜索面板，以及面板里有没有这次搜索的结果。
pub(crate) fn search_panel_state(text: &OcrText) -> PanelState {
    let mut open = PanelState::Closed;
    for line in &text.lines {
        let normalized = line.normalized();
        if normalized.is_empty() {
            continue;
        }
        if panel_results_marker(&normalized, &without_whitespace(&line.text)) {
            return PanelState::Results;
        }
        if panel_open_marker(&normalized) {
            open = PanelState::Home;
        }
    }
    open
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
    for line in lines {
        if let Some(header) = section_header(&line.text) {
            section = header;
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
    /// 成功/失败时最终是哪种方式确定的目标（exact / prefix / similar / llm / point）。
    resolved_by: Option<String>,
    /// 失败瞬间的窗口截图（PNG 路径），交给宿主的多模态模型自己看。
    shot: Option<String>,
}

impl StepError {
    fn new(code: &'static str, message: impl Into<String>) -> StepError {
        StepError {
            code,
            message: message.into(),
            candidates: Vec::new(),
            resolved_by: None,
            shot: None,
        }
    }

    /// 失败时补一张窗口截图（已有就保留），让调用方可以看原图决定下一步。
    ///
    /// 只对「窗口状态类」错误截图：参数、文件、剪贴板类错误与画面无关，
    /// 拍了既没用也白花时间。
    fn with_shot(mut self, visual: &Visual) -> StepError {
        if self.shot.is_none() && should_attach_shot(self.code) {
            self.shot = crate::shot::capture_window(visual, None)
                .ok()
                .map(|shot| shot.path);
        }
        self
    }

    fn fail(self) -> SendResult {
        let mut result = SendResult::fail(self.code, self.message);
        result.candidates = self.candidates;
        result.resolved_by = self.resolved_by;
        result.shot = self.shot;
        result
    }
}

/// 输入框核验的结论：决定失败后该「重贴」还是「先清空再重贴」。
enum InputVerdict {
    /// 待发送内容已经在输入框里（附相似度），可以按回车了。
    Confirmed(f64),
    /// 输入框是空的：粘贴压根没落地，重贴即可。
    Empty,
    /// 输入框里有别的字（多为残留草稿），必须先清空。
    Mismatch { ratio: f64, seen: String },
}

/// 该错误值得附带窗口截图吗？（给宿主的多模态模型看）
///
/// 只排除「和画面无关」的错误；其余一律附截图，宁可多拍一张也不让调用方
/// 在失败时看不到窗口现状。
pub(crate) fn should_attach_shot(code: &str) -> bool {
    !matches!(
        code,
        "INVALID_CONTACT"
            | "EMPTY_CONTENT"
            | "FILE_NOT_FOUND"
            | "INVALID_ARGUMENT"
            | "SEND_LOCK_ERROR"
            | "VISUAL_UNAVAILABLE"
            | "WINDOW_NOT_FOUND"
    )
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

// ---------------------------------------------------------------------------
// ocr 子命令：把窗口/图片交给系统 OCR，打印文字及其坐标，便于调参。
// ---------------------------------------------------------------------------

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
    fn text_of(lines: Vec<crate::ocr::OcrLine>) -> crate::ocr::OcrText {
        crate::ocr::OcrText {
            text: String::new(),
            lines,
        }
    }

    #[test]
    fn search_panel_state_separates_closed_open_and_home() {
        // 面板关闭（会话列表）：只有会话名和时间戳，没有任何面板锚点。
        // 这正是 17:30/18:00 失败时截图的样子。
        let closed = text_of(vec![
            ocr_line("双源-ERP/WMS开发", 92.0, 97.0, 120.0),
            ocr_line("昨天17:14", 237.0, 97.0, 70.0),
            ocr_line("AI 智慧课件反馈 (10)", 92.0, 128.0, 140.0),
            ocr_line("大头壳麻麻", 92.0, 159.0, 80.0),
            ocr_line("3️⃣0️⃣6️⃣数学群", 92.0, 190.0, 90.0),
        ]);
        assert_eq!(search_panel_state(&closed), PanelState::Closed);

        // 面板展开且关键词已生效（m00308 实拍）：最常用标题、目标行、群聊「包含:」。
        let open = text_of(vec![
            ocr_line("最常用", 92.0, 89.0, 40.0),
            ocr_line("大头壳麻麻", 130.0, 110.0, 80.0),
            ocr_line("群聊", 92.0, 190.0, 40.0),
            ocr_line("郭家传达室", 130.0, 211.0, 80.0),
            ocr_line("包含:大头壳麻麻", 130.0, 232.0, 110.0),
        ]);
        assert_eq!(search_panel_state(&open), PanelState::Results);

        // 面板刚点开、关键词还没进去：「最近在搜」首页，不能当成搜索成功。
        let home = text_of(vec![
            ocr_line("最近在搜", 92.0, 89.0, 60.0),
            ocr_line("智慧课件反馈", 130.0, 110.0, 100.0),
        ]);
        assert_eq!(search_panel_state(&home), PanelState::Home);

        // 只有群聊副标题「包含:关键词」也必须能判 Results：ocr::normalize 会删掉
        // 冒号，所以侧栏判断改用只去空白的文本（顺便覆盖逐字加空格情形）。
        let group_only = text_of(vec![ocr_line("包 含 : 大 头 壳 麻 麻", 130.0, 232.0, 110.0)]);
        assert_eq!(search_panel_state(&group_only), PanelState::Results);
    }

    #[test]
    fn closed_chat_list_is_never_mistaken_for_open_panel() {
        // 2026-12-14 19:06 的真实回归：会话列表里有一行就叫「公众号」，旧判据用
        // 分区标题认面板，把关闭状态当成打开，随后把联系人名粘进了聊天输入框。
        // 会话名「群聊」「联系人」「聊天记录」「功能」「收藏」同理。
        let chat_list = text_of(vec![
            ocr_line("CPU", 92.0, 97.0, 30.0),
            ocr_line("双源Agent开发群", 92.0, 128.0, 110.0),
            ocr_line("群聊", 92.0, 159.0, 40.0),
            ocr_line("联系人", 92.0, 190.0, 45.0),
            ocr_line("聊天记录", 92.0, 221.0, 60.0),
            ocr_line("功能", 92.0, 252.0, 30.0),
            ocr_line("收藏", 92.0, 283.0, 30.0),
            ocr_line("公众号", 92.0, 314.0, 45.0),
            ocr_line("林晓暄", 92.0, 345.0, 45.0),
            ocr_line("郭家传达室", 92.0, 376.0, 75.0),
            ocr_line("大头壳麻麻：下次来煮火锅", 92.0, 407.0, 150.0),
        ]);
        assert_eq!(search_panel_state(&chat_list), PanelState::Closed);

        // 消息预览以「包含」开头（没有冒号）时也不能当面板证据。
        let preview = text_of(vec![ocr_line(
            "包含这些文件的压缩包已发送",
            92.0,
            97.0,
            150.0,
        )]);
        assert_eq!(search_panel_state(&preview), PanelState::Closed);
    }

    #[test]
    fn section_header_recognizes_groups_and_web() {
        assert_eq!(section_header("群聊"), Some(Section::Group));
        assert_eq!(section_header("最常用"), Some(Section::MostUsed));
        assert_eq!(section_header("最常使用"), Some(Section::MostUsed));
        assert_eq!(section_header("聊天记录:"), Some(Section::ChatRecord));
        assert_eq!(section_header("六 搜索网络结果"), Some(Section::Web));
        // 内置 OCR 逐字加空格后，分区标题仍要能识别。
        assert_eq!(section_header("搜 索 网 络 结 果"), Some(Section::Web));
        assert_eq!(section_header("联 系 人"), Some(Section::Contact));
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
        assert!(is_noise_line("1 5 : 3 0"));
        assert!(is_noise_line("查 看 全 部 (47)"));
        assert!(!is_noise_line("双源-ERP/WMS开发"));
        assert!(!is_noise_line("陈伟鹏"));
        assert!(!is_noise_line("王 书 达"));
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

    #[test]
    fn parse_candidates_survives_web_header_on_top_and_spaced_ocr() {
        // 微信 4.2 把「搜索网络结果」放在顶部，后面才是本地分区；旧的 web_boundary
        // 一旦见到这个标题就截断后续所有行，导致本地目标被过滤。同时内置 OCR 会
        // 逐字加空格，标题和候选文本都要按归一化后的文本判断。
        let width = 1066.0;
        let lines = vec![
            ocr_line("搜 索 网 络 结 果", 128.8, 70.0, 160.0),
            ocr_line("Q 王 书 达", 128.8, 100.0, 120.0),
            ocr_line("联 系 人", 128.8, 140.0, 40.0),
            ocr_line("王 书 达", 173.2, 180.0, 100.0),
            ocr_line("文 件 传 输 助 手", 173.2, 216.0, 100.0),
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
            &ocr::normalize("王书达"),
        );
        assert_eq!(candidates.len(), 2, "{:?}", candidates);
        assert_eq!(candidates[0].normalized, "王书达");
        assert_eq!(candidates[0].section, Section::Contact);
        assert_eq!(candidates[0].score, 1.0);
        // 同一行 OCR 的空格不应破坏匹配：王书达应排在“文件传输助手”之前。
        assert_eq!(candidates[1].normalized, "文件传输助手");
    }

    #[test]
    fn parse_candidates_still_drops_web_rows_under_web_section() {
        let width = 1066.0;
        let lines = vec![
            ocr_line("搜索网络结果", 128.8, 70.0, 160.0),
            ocr_line("王书达 - 微信搜索", 173.2, 100.0, 160.0),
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
            "王书达",
        );
        assert!(candidates.is_empty(), "{:?}", candidates);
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
    fn shot_policy_skips_errors_unrelated_to_window() {
        // 参数 / 输入类错误与画面无关，不该白拍一张图。
        assert!(!should_attach_shot("INVALID_CONTACT"));
        assert!(!should_attach_shot("EMPTY_CONTENT"));
        assert!(!should_attach_shot("FILE_NOT_FOUND"));
        // 窗口状态类错误才需要让宿主看一眼现场。
        assert!(should_attach_shot("CONTACT_NOT_FOUND"));
        assert!(should_attach_shot("AMBIGUOUS_CONTACT"));
        assert!(should_attach_shot("TARGET_VERIFY_FAILED"));
        assert!(should_attach_shot("INPUT_NOT_CONFIRMED"));
    }

    #[test]
    fn choose_candidate_reports_closest_when_nothing_passes() {
        let weak = vec![candidate("双源ct", Section::Other, 0.5, 100.0)];
        let error = choose_candidate(&weak, "双源-ERP", &None).expect_err("nothing");
        assert_eq!(error.code, "CONTACT_NOT_FOUND");
        assert!(error.message.contains("最接近的是"), "{}", error.message);
    }
}
