//! 从只读 AT-SPI 快照中挑选主窗口、搜索框、会话行、chat frame 与输入框。
//! 所有判断只看几何与可访问状态；写操作不在本模块。

use std::ptr;

use crate::platform::linux::atspi::{self, Node, Rect, Snapshot};
use crate::platform::linux::x11::WindowInfo;

use super::geometry::GeometryMap;

#[derive(Debug)]
pub struct SelectError {
    pub code: &'static str,
    pub message: String,
}

impl SelectError {
    fn new(code: &'static str, message: impl Into<String>) -> SelectError {
        SelectError {
            code,
            message: message.into(),
        }
    }
}

fn center(rect: Rect) -> (i64, i64) {
    (
        rect.x as i64 + rect.width as i64 / 2,
        rect.y as i64 + rect.height as i64 / 2,
    )
}

fn in_full_frame(rect: Rect, frame: Rect) -> bool {
    let (cx, cy) = center(rect);
    cx >= frame.x as i64
        && cy >= frame.y as i64
        && cx < frame.x as i64 + frame.width as i64
        && cy < frame.y as i64 + frame.height as i64
}

fn in_left_pane(rect: Rect, frame: Rect) -> bool {
    if !in_full_frame(rect, frame) {
        return false;
    }
    let (cx, _) = center(rect);
    cx < frame.x as i64 + (frame.width as f64 * 0.45) as i64
}

pub fn same_node(a: &Node, b: &Node) -> bool {
    ptr::eq(a, b)
}

fn inside_main(main: &Node, node: &Node) -> bool {
    main.descendants()
        .iter()
        .any(|candidate| ptr::eq(*candidate, node))
}

/// 选 AT-SPI frame 与 X11 主窗口几何吻合且面积最大的那个。
pub fn choose_main_frame<'a>(
    snapshot: &'a Snapshot,
    window: &WindowInfo,
) -> Result<(&'a Node, GeometryMap), SelectError> {
    let mut fits: Vec<(&Node, GeometryMap)> = Vec::new();
    for frame in snapshot.frames() {
        if !frame.showing {
            continue;
        }
        let Some(rect) = frame.rect else {
            continue;
        };
        if let Ok(map) = GeometryMap::fit(window, rect) {
            fits.push((frame, map));
        }
    }
    if fits.is_empty() {
        return Err(SelectError::new("WECHAT_WINDOW_NOT_FOUND", "AT-SPI 树中没有与 X11 微信窗口几何吻合的 frame。请确认微信已登录且 Qt 无障碍树已开启。"));
    }
    fits.sort_by_key(|(_, map)| -map.frame().area());
    if fits.len() > 1 {
        let first_rect = fits[0].0.rect.unwrap_or_default();
        let second_rect = fits[1].0.rect.unwrap_or_default();
        if first_rect.area() == second_rect.area() {
            // 面积并列时，只接受与 X11 标题一致的唯一候选；否则安全中止。
            let title_matches: Vec<_> = fits
                .iter()
                .filter(|(frame, _)| {
                    frame.name.trim() == window.title.trim() && !window.title.trim().is_empty()
                })
                .collect();
            if title_matches.len() == 1 {
                return Ok((title_matches[0].0, title_matches[0].1));
            }
            return Err(SelectError::new(
                "WECHAT_WINDOW_NOT_FOUND",
                format!(
                    "AT-SPI 中存在多个面积并列的候选主窗口（{} 与 {}），无法安全确定。",
                    first_rect.area(),
                    second_rect.area()
                ),
            ));
        }
    }
    Ok((fits[0].0, fits[0].1))
}

pub fn has_modal(snapshot: &Snapshot, main: &Node, chat: Option<&Node>) -> bool {
    snapshot.error_dialogs().iter().any(|node| {
        if !node.showing {
            return false;
        }
        if ptr::eq(*node, main) {
            return false;
        }
        !chat.map(|c| ptr::eq(*node, c)).unwrap_or(false)
    })
}

/// 主窗口左上区域的文本框（搜索框）。候选重叠时取最靠上的。
pub fn find_search_box<'a>(main: &'a Node, frame: Rect) -> Option<&'a Node> {
    let mut candidates: Vec<&Node> = main
        .descendants()
        .into_iter()
        .filter(|node| {
            if !node.showing || !node.enabled {
                return false;
            }
            if node.role != atspi::ROLE_TEXT && node.role != atspi::ROLE_ENTRY {
                return false;
            }
            if node.role == atspi::ROLE_PASSWORD_TEXT {
                return false;
            }
            if !(node.editable || node.role == atspi::ROLE_ENTRY) {
                return false;
            }
            let Some(rect) = node.rect else {
                return false;
            };
            if rect.area() < 60 || !in_full_frame(rect, frame) {
                return false;
            }
            let (cx, cy) = center(rect);
            cx < frame.x as i64 + (frame.width as f64 * 0.55) as i64
                && cy < frame.y as i64 + (frame.height as f64 * 0.35) as i64
        })
        .collect();
    candidates.sort_by_key(|node| {
        let r = node.rect.unwrap_or_default();
        (r.y, r.x, -r.area())
    });
    candidates.first().copied()
}

fn subtree_has_exact_name(node: &Node, target: &str) -> bool {
    if node.name.trim() == target {
        return true;
    }
    node.children
        .iter()
        .any(|child| subtree_has_exact_name(child, target))
}

#[derive(Clone, Copy, Debug)]
pub struct RowCandidate {
    pub rect: Rect,
    pub selected: bool,
}

fn is_row_like(role: i32) -> bool {
    role == atspi::ROLE_LIST_ITEM
        || role == atspi::ROLE_TABLE_CELL
        || role == atspi::ROLE_TREE_ITEM
        || role == atspi::ROLE_TABLE_ROW
}

/// 主窗口左栏里 name（或其子树文本）精确等于 target 的行。
pub fn collect_left_rows(main: &Node, target: &str) -> Vec<RowCandidate> {
    let Some(frame) = main.rect else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    fn walk(node: &Node, frame: Rect, target: &str, rows: &mut Vec<RowCandidate>) {
        if !node.showing || !node.enabled {
            return;
        }
        let Some(rect) = node.rect else {
            return;
        };
        if !in_left_pane(rect, frame) {
            return;
        }
        if is_row_like(node.role) && subtree_has_exact_name(node, target) {
            let selected = node.selected || node.descendants().iter().any(|child| child.selected);
            if !rows.iter().any(|row: &RowCandidate| row.rect == rect) {
                rows.push(RowCandidate { rect, selected });
            }
            return;
        }
        for child in &node.children {
            walk(child, frame, target, rows);
        }
    }
    for child in &main.children {
        walk(child, frame, target, &mut rows);
    }
    if rows.is_empty() {
        for node in main.descendants() {
            if ptr::eq(node, main) || !node.showing || !node.enabled {
                continue;
            }
            if node.name.trim() != target {
                continue;
            }
            let Some(rect) = node.rect else {
                continue;
            };
            if !in_left_pane(rect, frame) || rect.area() <= 0 {
                continue;
            }
            if !rows.iter().any(|row| row.rect == rect) {
                rows.push(RowCandidate {
                    rect,
                    selected: node.selected,
                });
            }
        }
    }
    rows
}

/// 独立信号 A：存在且只存在一个可见的、名字精确等于目标的非主窗口 frame。
pub fn target_chat_frame<'a>(
    snapshot: &'a Snapshot,
    main: &Node,
    target: &str,
) -> Option<&'a Node> {
    let frames: Vec<&Node> = snapshot
        .frames()
        .into_iter()
        .filter(|frame| {
            frame.showing
                && !ptr::eq(*frame, main)
                && !inside_main(main, frame)
                && frame.name.trim() == target
        })
        .collect();
    if frames.len() == 1 {
        Some(frames[0])
    } else {
        None
    }
}

/// 独立信号 B：主窗口左栏精确目标的候选行中恰好一行处于 selected 状态。
pub fn target_row_selected(main: &Node, target: &str) -> bool {
    let rows = collect_left_rows(main, target);
    rows.len() == 1 && rows[0].selected
}

/// 在 chat frame（或与主窗口同一 frame 的右栏）里找唯一的底部文本输入框。
pub fn find_chat_input<'a>(chat: &'a Node, main: &Node) -> Result<&'a Node, SelectError> {
    let Some(frame) = chat.rect else {
        return Err(SelectError::new(
            "CHAT_INPUT_NOT_FOUND",
            "chat frame 没有可读的屏幕几何。",
        ));
    };
    let same_frame = ptr::eq(chat, main);
    let mut candidates: Vec<&Node> = Vec::new();
    for node in chat.descendants() {
        if !node.showing || !node.enabled {
            continue;
        }
        if node.role != atspi::ROLE_TEXT && node.role != atspi::ROLE_ENTRY {
            continue;
        }
        let Some(rect) = node.rect else {
            continue;
        };
        if rect.area() < 200 || !in_full_frame(rect, frame) {
            continue;
        }
        let (cx, cy) = center(rect);
        if cy <= frame.y as i64 + (frame.height as i64 * 50 / 100) {
            continue;
        }
        if same_frame && cx < frame.x as i64 + (frame.width as f64 * 0.45) as i64 {
            continue;
        }
        if !node.editable && node.role != atspi::ROLE_ENTRY && node.text().is_none() {
            continue;
        }
        if let Some(existing) = candidates
            .iter_mut()
            .find(|candidate| candidate.rect == node.rect)
        {
            if !existing.editable && node.editable {
                *existing = node;
            }
            continue;
        }
        candidates.push(node);
    }
    if candidates.len() == 1 {
        Ok(candidates[0])
    } else {
        Err(SelectError::new(
            "CHAT_INPUT_NOT_FOUND",
            format!(
                "chat frame 底部找到 {} 个不同的文本输入框（必须唯一）。",
                candidates.len()
            ),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::linux::atspi::{ROLE_ENTRY, ROLE_FRAME, ROLE_LIST_ITEM, ROLE_TEXT};

    fn r(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }
    fn node(
        role: i32,
        name: &str,
        rect: Option<Rect>,
        selected: bool,
        editable: bool,
        children: Vec<Node>,
    ) -> Node {
        Node::stub(role, name, rect, selected, false, editable, true, children)
    }
    fn snap(apps: Vec<Node>) -> Snapshot {
        Snapshot { apps }
    }
    fn win(x: i32, y: i32, width: u32, height: u32) -> WindowInfo {
        WindowInfo {
            id: 11,
            pid: 99,
            title: "微信".to_string(),
            x,
            y,
            width,
            height,
            visible: true,
            override_redirect: false,
        }
    }

    #[test]
    fn picks_geometrically_matching_main_frame() {
        let main = node(
            ROLE_FRAME,
            "微信",
            Some(r(100, 80, 800, 600)),
            false,
            false,
            vec![],
        );
        let popup = node(
            ROLE_FRAME,
            "另一个窗口",
            Some(r(120, 100, 300, 200)),
            false,
            false,
            vec![],
        );
        let s = snap(vec![node(
            atspi::ROLE_APPLICATION,
            "app",
            None,
            false,
            false,
            vec![main, popup],
        )]);
        let (found, map) = choose_main_frame(&s, &win(125, 100, 1000, 750)).expect("main frame");
        assert_eq!(found.name, "微信");
        assert_eq!(map.scale(), (1.25, 1.25));
    }

    #[test]
    fn rejects_when_no_frame_matches_window_geometry() {
        let main = node(
            ROLE_FRAME,
            "微信",
            Some(r(0, 0, 800, 600)),
            false,
            false,
            vec![],
        );
        let s = snap(vec![main]);
        let err = choose_main_frame(&s, &win(100, 100, 800, 600)).unwrap_err();
        assert_eq!(err.code, "WECHAT_WINDOW_NOT_FOUND");
    }

    #[test]
    fn finds_top_left_search_box_not_chat_input() {
        let search = node(
            ROLE_TEXT,
            "",
            Some(r(110, 90, 200, 30)),
            false,
            true,
            vec![],
        );
        let chat_input = node(
            ROLE_TEXT,
            "",
            Some(r(400, 500, 300, 100)),
            false,
            true,
            vec![],
        );
        let main = node(
            ROLE_FRAME,
            "微信",
            Some(r(100, 80, 800, 600)),
            false,
            false,
            vec![search, chat_input],
        );
        assert_eq!(
            find_search_box(&main, r(100, 80, 800, 600)).unwrap().rect,
            Some(r(110, 90, 200, 30))
        );
    }

    #[test]
    fn collects_only_left_pane_exact_target_rows() {
        let row = node(
            ROLE_LIST_ITEM,
            "张三",
            Some(r(110, 180, 300, 60)),
            true,
            false,
            vec![node(
                ROLE_TEXT,
                "张三",
                Some(r(120, 190, 100, 24)),
                false,
                false,
                vec![],
            )],
        );
        let other = node(
            ROLE_LIST_ITEM,
            "张三",
            Some(r(500, 180, 300, 60)),
            false,
            false,
            vec![],
        );
        let main = node(
            ROLE_FRAME,
            "微信",
            Some(r(100, 80, 800, 600)),
            false,
            false,
            vec![row, other],
        );
        let rows = collect_left_rows(&main, "张三");
        assert_eq!(rows.len(), 1);
        assert!(rows[0].selected);
        assert!(target_row_selected(&main, "张三"));
        assert!(collect_left_rows(&main, "张").is_empty());
    }

    #[test]
    fn multiple_exact_rows_are_ambiguous() {
        let row1 = node(
            ROLE_LIST_ITEM,
            "张三",
            Some(r(110, 180, 300, 60)),
            false,
            false,
            vec![],
        );
        let row2 = node(
            ROLE_LIST_ITEM,
            "张三",
            Some(r(110, 250, 300, 60)),
            false,
            false,
            vec![],
        );
        let main = node(
            ROLE_FRAME,
            "微信",
            Some(r(100, 80, 800, 600)),
            false,
            false,
            vec![row1, row2],
        );
        assert_eq!(collect_left_rows(&main, "张三").len(), 2);
        assert!(!target_row_selected(&main, "张三"));
    }

    #[test]
    fn requires_unique_named_non_main_chat_frame() {
        let main = node(
            ROLE_FRAME,
            "微信",
            Some(r(100, 80, 800, 600)),
            false,
            false,
            vec![],
        );
        let chat = node(
            ROLE_FRAME,
            "张三",
            Some(r(100, 80, 800, 600)),
            false,
            false,
            vec![],
        );
        let s = snap(vec![node(
            atspi::ROLE_APPLICATION,
            "app",
            None,
            false,
            false,
            vec![main, chat],
        )]);
        let main = &s.apps[0].children[0];
        assert!(target_chat_frame(&s, main, "张三").is_some());
        assert!(target_chat_frame(&s, main, "李四").is_none());
    }

    #[test]
    fn chat_input_must_be_unique() {
        let input = node(
            ROLE_TEXT,
            "",
            Some(r(300, 500, 400, 100)),
            false,
            true,
            vec![],
        );
        let chat = node(
            ROLE_FRAME,
            "张三",
            Some(r(100, 80, 800, 600)),
            false,
            false,
            vec![input],
        );
        let main = node(
            ROLE_FRAME,
            "微信",
            Some(r(300, 80, 500, 600)),
            false,
            false,
            vec![],
        );
        find_chat_input(&chat, &main).expect("unique input");
        let dup_same_rect = node(
            ROLE_FRAME,
            "张三",
            Some(r(100, 80, 800, 600)),
            false,
            false,
            vec![
                node(
                    ROLE_TEXT,
                    "",
                    Some(r(300, 500, 400, 100)),
                    false,
                    true,
                    vec![],
                ),
                node(
                    ROLE_ENTRY,
                    "",
                    Some(r(300, 500, 400, 100)),
                    false,
                    false,
                    vec![],
                ),
            ],
        );
        find_chat_input(&dup_same_rect, &main).expect("same rectangle is one input");
        let competing = node(
            ROLE_FRAME,
            "张三",
            Some(r(100, 80, 800, 600)),
            false,
            false,
            vec![
                node(
                    ROLE_TEXT,
                    "",
                    Some(r(300, 500, 400, 100)),
                    false,
                    true,
                    vec![],
                ),
                node(
                    ROLE_ENTRY,
                    "",
                    Some(r(300, 420, 400, 60)),
                    false,
                    false,
                    vec![],
                ),
            ],
        );
        assert_eq!(
            find_chat_input(&competing, &main).unwrap_err().code,
            "CHAT_INPUT_NOT_FOUND"
        );
    }
}
