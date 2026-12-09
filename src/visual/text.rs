//! 文本消息路径：搜索联系人、确认会话标题、输入并发送文本。

use super::*;
use crate::clipboard;
use crate::input;

impl Visual {
    pub fn search_contact(&self, name: &str) -> SendResult {
        self.search_contact_at(name, None)
    }

    /// 搜索并激活会话。
    ///
    /// `point` 是宿主多模态模型看图后给出的窗口内坐标：给了就跳过 OCR 选行，
    /// 直接点这个位置再核验标题，让定位由外部视觉模型负责。
    pub fn search_contact_at(&self, name: &str, point: Option<(i32, i32)>) -> SendResult {
        let _guard = InputGuard::new(self.lock_mouse);
        match self.search_contact_step(name, point) {
            Ok((chosen, resolved_by)) => SendResult::ok(format!("已定位并激活会话「{}」", chosen))
                .with_resolved_by(resolved_by),
            Err(error) => error.with_shot(self).fail(),
        }
    }

    pub fn resolve_contact(&self, name: &str) -> SendResult {
        self.resolve_contact_at(name, None)
    }

    /// 只定位并核验，不发送内容（`--dry-run`）。
    pub fn resolve_contact_at(&self, name: &str, point: Option<(i32, i32)>) -> SendResult {
        let _guard = InputGuard::new(self.lock_mouse);
        match self.search_contact_step(name, point) {
            Ok((chosen, resolved_by)) => SendResult::ok(format!(
                "已定位并核验会话「{}」（--dry-run：未发送内容）",
                chosen
            ))
            .with_resolved_by(resolved_by),
            Err(error) => error.with_shot(self).fail(),
        }
    }

    /// 尝试点一下「搜索」占位文字；找不到就返回 false。
    ///
    /// 刻意不按固定几何比例盲点：窗口布局一变（不同微信版本 / 缩放）就会点到
    /// 顶部的「+」菜单，后面的输入全被送进弹窗。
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
        match found {
            Some((sx, sy)) => {
                log_info!(
                    TARGET,
                    "按 OCR 找到的「搜索」文字点击搜索框 ({}, {})",
                    sx,
                    sy
                );
                click_and_restore(sx, sy, 0.45);
                util::sleep(0.25);
                true
            }
            None => {
                log_info!(
                    TARGET,
                    "没识别到搜索框文字，依赖 Ctrl+F 已聚焦，不按几何位置盲点"
                );
                false
            }
        }
    }

    /// 只做「Ctrl+F → 点搜索框 → 输入名字 → 等结果」这一步，不点击任何结果。
    ///
    /// 截图工具（`shot`）复用它：先把搜索结果停在屏幕上，再由宿主的多模态模型
    /// 看图定位。发送工具带 `point` 时也会先调它，保证工具截图与宿主看到的布局
    /// 是同一份。
    pub fn prepare_search(&self, name: &str) -> Result<(), String> {
        self.prepare_search_step(name)
            .map_err(|error| format!("{}（{}）", error.message, error.code))
    }

    fn prepare_search_step(&self, name: &str) -> Result<(), StepError> {
        let target = ocr::normalize(name);
        if target.is_empty() {
            return Err(StepError::new("INVALID_CONTACT", "接收者名称不能为空"));
        }
        self.require_foreground()?;
        util::sleep(0.25);
        input::send_keys_default("{Ctrl}f")
            .map_err(|error| StepError::new("SEARCH_BOX_NOT_FOUND", error))?;
        util::sleep(0.4);
        // Ctrl+F 在微信 4.x 已能聚焦搜索框；点占位文字只是兜底，找不到也不盲点。
        let _ = self.click_search_box();
        input::send_keys_default("{Ctrl}a{Back}")
            .map_err(|error| StepError::new("SEARCH_BOX_NOT_FOUND", error))?;
        util::sleep(0.15);
        if !clipboard::set_text(name) {
            return Err(StepError::new(
                "CLIPBOARD_TEXT_FAILED",
                format!("无法把「{}」写入剪贴板", name),
            ));
        }
        input::send_keys_default("{Ctrl}v")
            .map_err(|error| StepError::new("SEARCH_BOX_NOT_FOUND", error))?;
        util::sleep(0.9);
        // 核验搜索框里确实出现了这个名字：否则说明输入跑进了弹窗/聊天输入框，
        // 后面按坐标点击会点错人，必须在这里就失败。
        let typed = self
            .ocr_fraction(0.0, 0.0, 0.60, 0.10)
            .map(|(_frame, text)| ocr::normalize(&text.joined_text()))
            .unwrap_or_default();
        if !typed.contains(&target) {
            let _ = input::send_keys_default("{Esc}");
            return Err(StepError::new(
                "SEARCH_BOX_NOT_FOUND",
                format!(
                    "搜索框里没出现「{}」（OCR 识别到「{}」），已中止，避免点到别处或发错人",
                    name,
                    clip_text(&typed, 40)
                ),
            ));
        }
        Ok(())
    }

    fn search_contact_step(
        &self,
        name: &str,
        point: Option<(i32, i32)>,
    ) -> Result<(String, String), StepError> {
        self.prepare_search_step(name)?;
        if let Some((px, py)) = point {
            return self.click_point_and_verify(name, px, py);
        }
        let target = ocr::normalize(name);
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
            Err(error) => {
                // 截图必须在按 Esc 之前拍：此时搜索结果还停在屏幕上，
                // 调用方的多模态模型才能看到「到底搜出了什么」。
                let mut error = error.with_shot(self);
                let _ = input::send_keys_default("{Esc}");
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
            return Err(error.with_shot(self));
        }
        Ok((chosen, choice.resolved_by.to_string()))
    }

    /// 按调用方给的窗口内坐标点击会话，再核验标题。
    ///
    /// 坐标为窗口内像素、左上角为 (0, 0)，与 `screenshot` 返回的窗口尺寸一致。
    /// 点击前会重新搜索一遍，保证屏幕布局和调用方看图时一致，窗口被拖动也不受影响。
    fn click_point_and_verify(
        &self,
        name: &str,
        px: i32,
        py: i32,
    ) -> Result<(String, String), StepError> {
        let rect = self
            .window_rect()
            .map_err(|error| StepError::new("WINDOW_NOT_FOUND", error))?;
        let width = rect.width();
        let height = rect.height();
        if px < 0 || py < 0 || px >= width || py >= height {
            return Err(StepError::new(
                "POINT_OUT_OF_WINDOW",
                format!(
                    "point ({}, {}) 超出微信窗口范围 {}x{}（窗口内坐标，从左上角 0,0 开始）",
                    px, py, width, height
                ),
            ));
        }
        let (sx, sy) = (rect.left + px, rect.top + py);
        log_info!(
            TARGET,
            "按调用方给的窗口内坐标点击会话「{}」: point=({}, {}) -> 屏幕 ({}, {})",
            name,
            px,
            py,
            sx,
            sy
        );
        click_and_restore(sx, sy, 0.7);
        if let Err(error) = self.verify_title_step(name) {
            return Err(error.with_shot(self));
        }
        Ok((name.to_string(), "point".to_string()))
    }

    pub fn verify_title(&self, name: &str) -> SendResult {
        let _guard = InputGuard::new(self.lock_mouse);
        match self.verify_title_step(name) {
            Ok(()) => SendResult::ok(format!("会话标题核验通过: 「{}」", name)),
            Err(error) => error.with_shot(self).fail(),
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
        let _ = input::send_keys_default("{Esc}");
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

    pub fn send_text(&self, message: &str) -> SendResult {
        if message.is_empty() {
            return SendResult::fail("EMPTY_CONTENT", "'content' 字段必须是非空字符串");
        }
        let _guard = InputGuard::new(self.lock_mouse);
        match self.send_text_step(message) {
            Ok(()) => SendResult::ok("文本消息发送成功"),
            Err(error) => error.with_shot(self).fail(),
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
        input::send_keys_default("{Ctrl}v")
            .map_err(|error| StepError::new("SEND_TEXT_ERROR", error))?;
        util::sleep(0.5);
        if let Err(error) = self.check_input(message) {
            let _ = input::send_keys_default("{Ctrl}a{Back}");
            util::sleep(0.1);
            return Err(error);
        }
        input::send_keys_default("{Enter}")
            .map_err(|error| StepError::new("SEND_TEXT_ERROR", error))?;
        util::sleep(0.6);
        Ok(())
    }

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
}

/// 搜索 + 发送文本（对外包装，成功文案与原版 wechat.rs 保持一致）。
pub fn search_and_send_text(
    visual: &Visual,
    contact: &str,
    message: &str,
    point: Option<(i32, i32)>,
) -> SendResult {
    let search = visual.search_contact_at(contact, point);
    if !search.success {
        return search;
    }
    let send = visual.send_text(message);
    if !send.success {
        return send;
    }
    SendResult::ok(format!("发送成功: 已向「{}」发送文本消息。", contact))
}
