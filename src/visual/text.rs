//! 文本消息路径：搜索联系人、确认会话标题、输入并发送文本。

use super::*;
use crate::clipboard;
use crate::input;

impl Visual {
    pub fn search_contact(&self, name: &str) -> SendResult {
        let _guard = InputGuard::new(self.lock_mouse);
        match self.search_contact_step(name) {
            Ok((chosen, resolved_by)) => SendResult::ok(format!("已定位并激活会话「{}」", chosen))
                .with_resolved_by(resolved_by),
            Err(error) => error.fail(),
        }
    }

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
            log_info!(
                TARGET,
                "Ctrl+F 未打开搜索，回落到点击搜索框文字 ({}, {})",
                sx,
                sy
            );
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
        input::send_keys_default("{Ctrl}f")
            .map_err(|error| StepError::new("SEARCH_BOX_NOT_FOUND", error))?;
        util::sleep(0.4);
        if !self.click_search_box() {
            return Err(StepError::new(
                "SEARCH_BOX_NOT_FOUND",
                "没找到微信搜索框（窗口尺寸获取失败），已中止，避免把联系人名输入到其他位置。",
            ));
        }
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
            return Err(error);
        }
        Ok((chosen, choice.resolved_by.to_string()))
    }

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
