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

    /// 点一下搜索框（微信 4.x 里 Ctrl+F 常常不生效，只能点），返回是否点到了。
    ///
    /// 判据是「顶部那一行最靠左的文字」：微信 4.x 的搜索框在左上角第一行，空的时候
    /// 读作「Q搜索」，上次搜过的词也会留在框里（这时读出来就是那个词，没有「搜索」
    /// 两个字），所以不能只认「搜索」。裁剪区只有顶部 10% 高，落进来的只有搜索框
    /// 和聊天标题，取 x 最小的一条即可。绝不按固定几何比例盲点：布局一变就会点到
    /// 顶部的「+」菜单，后面的输入全被送进弹窗。
    fn click_search_box(&self) -> bool {
        let found = self
            .ocr_fraction(0.0, 0.0, 0.60, 0.10)
            .ok()
            .and_then(|(frame, text)| {
                // 只认左半边那一列的文字：裁剪区从窗口左边缘起，左侧窄栏里的头像、
                // 通讯录图标也会被 OCR 读出零碎的字（实测点到了窗口 (10,10) 处的
                // 头像，弹出个人资料面板），点它们不会聚焦搜索框。0.05 是裁剪区宽度
                // 的 5%，换算回窗口大约是 3% 宽处，正好在搜索框左边界之内。
                let min_x = frame.image.width as f32 * 0.05;
                // 同理只看裁剪区的下半截：窗口最顶上那一条是标题栏/横幅
                // （实测读到过「PTC模式」），点下去只会把窗口拖动一下。
                let min_y = frame.image.height as f32 * 0.30;
                text.lines
                    .iter()
                    .filter(|line| !line.normalized().is_empty())
                    .filter(|line| line.bounds.x >= min_x && line.center().1 >= min_y)
                    .min_by(|left, right| {
                        left.bounds
                            .x
                            .partial_cmp(&right.bounds.x)
                            .unwrap_or(std::cmp::Ordering::Equal)
                    })
                    .map(|line| {
                        (
                            frame.screen_point(line.center().0, line.center().1),
                            line.text.trim().to_string(),
                        )
                    })
            });
        match found {
            Some(((sx, sy), label)) => {
                log_info!(
                    TARGET,
                    "按 OCR 找到的顶部文字「{}」点击搜索框 ({}, {})",
                    label,
                    sx,
                    sy
                );
                click_and_restore(sx, sy, 0.45);
                util::sleep(0.25);
                true
            }
            None => {
                log_info!(TARGET, "顶部一行没识别到任何文字，这次不点击");
                false
            }
        }
    }

    /// 打开搜索面板，并确认它真的展开了。
    ///
    /// 微信 4.x 的 Ctrl+F 在多数布局上不生效，唯一可靠的方式是点搜索框；但点击
    /// 偶尔会被「窗口刚切到前台」吞掉（探针实测过前台不是微信时点击无效），所以
    /// 每点一次都用 OCR 验证面板是否展开。只有面板真的开着，后面的 Ctrl+V 才会
    /// 落进搜索框，而不是落进聊天输入框。
    fn open_search_panel(&self) -> Result<(), StepError> {
        let mut seen = String::new();
        // 窗口刚被切到前台时界面还在重绘，第一张截图经常认不出搜索框文字
        // （实测三次运行的首轮全部如此）；先等界面稳定，省掉一整轮重试。
        util::sleep(0.5);
        for attempt in 0..3 {
            if attempt == 1 {
                // 部分版本/布局上 Ctrl+F 仍然有效，作为第二手段。
                let _ = input::send_keys_default("{Ctrl}f");
                util::sleep(0.3);
            }
            if attempt > 0 {
                let _ = self.activate();
                util::sleep(0.2);
            }
            // 没点中搜索框就绝不再往下走：调用方紧接着会发 Ctrl+A / Ctrl+V，
            // 焦点还留在聊天输入框时，那组按键会把联系人名打进聊天框里。
            if !self.click_search_box() {
                seen = "顶部一行没识别到文字，未点击搜索框".to_string();
                continue;
            }
            util::sleep(0.45);
            let (_frame, text) = self
                .ocr_fraction(
                    0.0,
                    SEARCH_RESULT_TOP,
                    SEARCH_COLUMN_WIDTH,
                    SEARCH_RESULT_BOTTOM - SEARCH_RESULT_TOP,
                )
                .map_err(|error| StepError::new("OCR_UNAVAILABLE", error))?;
            let state = search_panel_state(&text);
            if state != PanelState::Closed {
                log_info!(
                    TARGET,
                    "搜索面板已展开（第 {} 次点击后确认，{}）",
                    attempt + 1,
                    state.label()
                );
                return Ok(());
            }
            seen = clip_text(&ocr::normalize(&text.joined_text()), 40);
        }
        Err(StepError::new(
            "SEARCH_BOX_NOT_FOUND",
            format!(
                "点了搜索框但搜索结果面板没有展开（OCR 识别到「{}」），已中止，没有把名字粘贴到聊天输入框里",
                seen
            ),
        ))
    }

    /// 清空当前输入框（全选后删除），搜索框和聊天输入框通用。
    fn clear_input(&self) -> Result<(), String> {
        input::send_keys_default("{Ctrl}a{Back}")?;
        util::sleep(0.15);
        Ok(())
    }

    /// 把联系人名写进剪贴板并粘进搜索框；调用前必须已确认面板展开。
    ///
    /// 搜索框里可能还留着上次搜过的关键词，先全选清掉再粘贴，否则会拼成
    /// 「旧词+新名字」，搜出来的结果全是错的。
    fn paste_search_query(&self, name: &str) -> Result<(), StepError> {
        self.clear_input()
            .map_err(|error| StepError::new("SEARCH_BOX_NOT_FOUND", error))?;
        if !clipboard::set_text(name) {
            return Err(StepError::new(
                "CLIPBOARD_TEXT_FAILED",
                format!("无法把「{}」写入剪贴板", name),
            ));
        }
        input::send_keys_default("{Ctrl}v")
            .map_err(|error| StepError::new("SEARCH_BOX_NOT_FOUND", error))
    }

    /// 等搜索结果刷新，并确认关键词真的进了搜索框。
    ///
    /// 微信 4.x 的搜索框回显时有时无（同一个窗口，一小时后就能显示关键词，也可能
    /// 始终只有灰色「搜索」占位文字），所以不能用「框里出现目标名字」判成功：那正是
    /// 17:30/18:00 报 SEARCH_BOX_NOT_FOUND 的直接原因，而目标恰好是当前聊天时名字
    /// 又会从标题栏混进裁剪条，变成假通过。这里只看面板状态：Closed 说明面板已被
    /// 关掉，立刻失败别空转；Results 说明结果分区已经出来；Home 说明还停在首页，
    /// 此时至少要求面板里已经出现目标名字。
    fn await_search_effect(&self, target: &str) -> Result<(), String> {
        let mut seen = String::new();
        for attempt in 0..6 {
            util::sleep(if attempt == 0 { 0.7 } else { 0.35 });
            let (_frame, text) = self.ocr_fraction(
                0.0,
                SEARCH_RESULT_TOP,
                SEARCH_COLUMN_WIDTH,
                SEARCH_RESULT_BOTTOM - SEARCH_RESULT_TOP,
            )?;
            let joined = ocr::normalize(&text.joined_text());
            seen = clip_text(&joined, 40);
            let state = search_panel_state(&text);
            match state {
                // 面板被 Esc / 失焦关掉了：左栏已经退回会话列表，再等下去也不会
                // 出现结果；交给调用方重开面板，别在这里空转。
                PanelState::Closed => {
                    return Err(format!("搜索面板意外关闭（OCR 识别到「{}」）", seen));
                }
                PanelState::Results => return Ok(()),
                PanelState::Home => {
                    if joined.contains(target) {
                        return Ok(());
                    }
                }
            }
        }
        Err(format!("OCR 识别到「{}」", seen))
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
        util::sleep(0.2);
        // 先关掉可能残留的搜索面板/弹窗，从确定的状态开始；同时清掉上次的搜索词，
        // 否则「最近在搜」里会留着旧关键词，把这次的成功判据污染掉。
        let _ = input::send_keys_default("{Esc}");
        util::sleep(0.2);
        self.open_search_panel()?;
        self.require_foreground()?;
        self.paste_search_query(name)?;
        // 核验关键词真的进了搜索框、结果也刷新了。判据必须是面板内容：微信 4.x
        // 的搜索框永远只显示占位文字「搜索」，用「框里有没有名字」判只会误报。
        match self.await_search_effect(&target) {
            Ok(()) => Ok(()),
            Err(first) => {
                // 粘贴偶尔会被别的程序抢走剪贴板或焦点：清空重来一次再判。
                log_info!(
                    TARGET,
                    "搜索结果里没看到「{}」（{}），清空搜索框重试一次",
                    name,
                    first
                );
                // 先确认面板还开着：第一次粘贴可能整体丢了（面板被点掉/窗口失焦），
                // 此时重新打开面板，保证第二次粘贴只发生在面板确实展开之后。
                let _ = input::send_keys_default("{Esc}");
                util::sleep(0.2);
                self.open_search_panel()?;
                self.require_foreground()?;
                let _ = self.paste_search_query(name);
                match self.await_search_effect(&target) {
                    Ok(()) => Ok(()),
                    Err(second) => {
                        let _ = input::send_keys_default("{Esc}");
                        Err(StepError::new(
                            "SEARCH_BOX_NOT_FOUND",
                            format!(
                                "搜索框没接住「{}」（{}），已中止，避免点到别处或发错人",
                                name, second
                            ),
                        ))
                    }
                }
            }
        }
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

    /// 粘贴内容 → 核验 → 回车发送。
    ///
    /// 粘贴这一步**会偶发落空**（窗口刚切到前台、输入框还没拿到焦点、鼠标点被
    /// 系统吞掉等），实测 2026-12-14 19:28、19:29 连续两次都是「输入框为空」，
    /// 而同样的代码在 19:35、19:36 连续成功。一次落空就中止会把偶发问题变成
    /// 用户看到的发送失败，所以这里按「重新聚焦 + 重新粘贴」重试，只有全部
    /// 重试都没命中才报错；且**核验通过之前绝不按回车**，避免把内容发错地方。
    fn send_text_step(&self, message: &str) -> Result<(), StepError> {
        self.require_foreground()?;
        let mut last: Option<StepError> = None;
        for attempt in 0..3 {
            if attempt > 0 {
                log_info!(
                    TARGET,
                    "输入框里没确认到待发送内容，重新聚焦输入框再粘贴一次（第 {} 次尝试）",
                    attempt + 1
                );
                let _ = self.activate();
                util::sleep(0.2);
            }
            match self.paste_and_judge(message, attempt) {
                Ok(InputVerdict::Confirmed(ratio)) => {
                    log_info!(TARGET, "输入框内容核验通过: 相似度={:.0}%", ratio * 100.0);
                    input::send_keys_default("{Enter}")
                        .map_err(|error| StepError::new("SEND_TEXT_ERROR", error))?;
                    util::sleep(0.6);
                    return Ok(());
                }
                Ok(verdict) => {
                    // 先把当前画面拍下来，再做补救动作：清空草稿会把「粘贴落空」
                    // 和「残留草稿」的现场一起擦掉，事后只剩一张空输入框。
                    let mut error = input_verdict_error(&verdict);
                    error.shot = crate::shot::capture_window(self, None)
                        .ok()
                        .map(|shot| shot.path);
                    // 输入框里确实有字、但不是这次要发的（多半是残留草稿）：
                    // 清空再重试。粘贴落空时输入框本来就是空的，没什么可清。
                    if matches!(verdict, InputVerdict::Mismatch { .. }) {
                        let _ = self.clear_input();
                    }
                    last = Some(error);
                }
                Err(error) => return Err(error),
            }
        }
        Err(last.unwrap_or_else(|| {
            StepError::new(
                "INPUT_NOT_CONFIRMED",
                "消息未能确认出现在微信输入框，已中止发送",
            )
        }))
    }

    /// 试一次「聚焦 → 读基线 → 粘贴 → 核验」，返回这一次的判定。
    ///
    /// 基线是粘贴前输入框里的文字：裁剪区为了照顾「长文本往上撑开」留得比较高，
    /// 会把上一条消息气泡一起框进来。有了这份「粘贴前的画面」，才能区分「粘贴
    /// 成功」和「粘贴落空但裁剪区里本来就有同样的字」——后者恰好是重复发送同一条
    /// 文案时最容易出现、也最危险的假通过。
    fn paste_and_judge(&self, message: &str, attempt: usize) -> Result<InputVerdict, StepError> {
        self.focus_input()?;
        if attempt > 0 {
            // 上一轮可能已经粘进去一份（只是 OCR 没读到），先全选再粘贴，
            // 让粘贴顶替选区，避免同一段话被粘成两份。
            let _ = input::send_keys_default("{Ctrl}a");
            util::sleep(0.1);
        }
        let baseline = self.read_input_text()?;
        if !clipboard::set_text(message) {
            return Err(StepError::new(
                "CLIPBOARD_TEXT_FAILED",
                "无法把消息内容写入剪贴板",
            ));
        }
        input::send_keys_default("{Ctrl}v")
            .map_err(|error| StepError::new("SEND_TEXT_ERROR", error))?;
        util::sleep(0.5 + 0.25 * attempt as f64);
        self.check_input(message, &baseline)
    }

    /// 读一次输入框裁剪区的文字，返回（原样文本，归一化文本）。
    ///
    /// 参数 label 只用于日志，用来区分「粘贴前的基线」和「粘贴后的核验」。
    fn read_input_crop(&self, label: &str) -> Result<(String, String), StepError> {
        let height = self.rect.height() as f64;
        let top = ((height - INPUT_TOP_OFFSET) / height).clamp(0.0, 1.0);
        let bottom = ((height - INPUT_BOTTOM_OFFSET) / height).clamp(top + 0.001, 1.0);
        let (frame, text) = self
            .ocr_fraction(INPUT_LEFT, top, 1.0 - INPUT_LEFT, bottom - top)
            .map_err(|error| StepError::new("OCR_UNAVAILABLE", error))?;
        let raw = text.joined_text();
        log_info!(
            TARGET,
            "{}: 裁剪区={}x{}（屏幕 {},{}），OCR 识别到「{}」",
            label,
            frame.window_width() as i32,
            frame.window_height() as i32,
            frame.screen_x,
            frame.screen_y,
            clip_text(&raw, 80)
        );
        let normalized = ocr::normalize(&raw);
        Ok((raw, normalized))
    }

    /// 粘贴前读一次输入框，作为「这次粘贴到底有没有落地」的基线。
    fn read_input_text(&self) -> Result<String, StepError> {
        Ok(self.read_input_crop("输入框基线")?.1)
    }

    /// 读输入框，判断「待发送内容是否已经在里面」。
    ///
    /// 只做判断不做处置：空输入框（粘贴落空）和内容不符（残留草稿）需要完全
    /// 不同的补救动作，由调用方决定怎么重试。
    ///
    /// baseline 是粘贴前那次读到的文字。裁剪区为了照顾「长文本往上撑开」留得
    /// 比较高，会把上一条消息气泡一起框进来，所以「看到目标文字」本身不足以
    /// 证明粘贴成功——重复发送同一条文案时，气泡里就挂着同样的字。粘贴前后
    /// 一模一样，说明这些字是粘贴之前就有的，判为没落地。
    fn check_input(&self, expected: &str, baseline: &str) -> Result<InputVerdict, StepError> {
        let (actual, actual_normalized) = self.read_input_crop("输入框核验")?;
        if actual_normalized.is_empty() {
            return Ok(InputVerdict::Empty);
        }
        if actual_normalized == baseline {
            return Ok(InputVerdict::Empty);
        }
        let expected_normalized = ocr::normalize(expected);
        let ratio = coverage(&expected_normalized, &actual_normalized);
        if ratio < INPUT_MATCH_RATIO {
            return Ok(InputVerdict::Mismatch {
                ratio,
                seen: actual,
            });
        }
        Ok(InputVerdict::Confirmed(ratio))
    }
}

/// 把「输入框核验没过」翻译成对外错误码和文案。
///
/// 调用方只在核验没过时才会走到这里；真拿不到 Confirmed 说明调用方逻辑有 bug，
/// 这时宁可报一个含糊的失败，也不能把没确认的消息当成发出去了。
fn input_verdict_error(verdict: &InputVerdict) -> StepError {
    match verdict {
        InputVerdict::Confirmed(_) => StepError::new("INPUT_NOT_CONFIRMED", "输入框核验状态异常"),
        // 粘贴没落地：输入框是空的，没什么可清的。
        InputVerdict::Empty => StepError::new(
            "INPUT_NOT_CONFIRMED",
            "消息未出现在微信输入框（OCR 未识别到内容），已中止发送",
        ),
        // 输入框里确实有字，但不是这次要发的（多半是残留草稿）。
        InputVerdict::Mismatch { ratio, seen } => StepError::new(
            "INPUT_NOT_CONFIRMED",
            format!(
                "输入框内容与待发送内容不一致（相似度 {:.0}%，OCR 识别到「{}」），已清空草稿并中止发送",
                ratio * 100.0,
                clip_text(seen, 80)
            ),
        ),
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
