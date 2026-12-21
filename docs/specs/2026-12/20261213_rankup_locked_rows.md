# 强化任务整行解锁判断（已确认）

## 1. 目标与问题
[SAK-38](https://linear.app/saki0214/issue/SAK-38) / [SAK-39](https://linear.app/saki0214/issue/SAK-39)。用户确认未点亮的强化本未解锁。日志 T037 第四次点击首张暗卡，T041 触发 quest_stuck。现有逻辑按各个 OCR 锚点单独检查文字，可能遗漏同卡条件。

## 2. 开源方案调研
参考 [OpenCV 局部阈值](https://docs.opencv.org/4.x/d7/d4d/tutorial_py_thresholding.html) 的邻域比较方法。整屏固定阈值易受明亮背景和活动横幅干扰。用 Rust 比较同帧进度条右侧底板与 AP 条的无字区域，保留 Vision OCR 读文字，无需引入 OpenCV。

## 3. 范围与非目标
仅改 fgo-scene 的迦勒底之门强化列表识别和回归测试。保留幕间、自由本、战斗和重试上限。

## 4. 接口与状态契约
- ocr_screen.rs 通过 OCR 确认页面、按卡归并文字。从同帧读取底板明暗，排除头像、文字、活动条及菜单遮挡。
- 未点亮或含明确解锁条件的行不可点。仅选择首个点亮且符合原有任务条件的完整行。AP0 不能证明已解锁。
- 选关与列表结束共用结果。过渡或证据不足时等待复核，不误报完成。确认全暗或空列表后沿用 loop_runner 的稳定帧确认及原有模式收尾。

## 5. 验收标准
- [x] rankup_dark_rows_never_tap 用artifacts/raw/chaldea_gate/12_rankup_locked.png回归，含条件漏识、AP23 和 AP0 横幅，零关卡点击，稳定后进入 ocr_rankup_list_done。
- [x] rankup_mixed_rows_pick_first_lit 验证暗亮混排只选首个可用亮卡，已有 artifacts/raw/chaldea_gate/07_rankup_list.png 仍可选关。
- [x] rankup_locked_live_ocr_closes_only_after_settling 验证过渡帧不提前退出，强化加幕间及仅强化模式均按原流程收尾。
- [x] cargo test --workspace 通过，fgo-gpui 编译无新增警告。

## 6. 止损规则
连续三次未通过验收即停止，回退本次改动并重新定位，保留用户已有修改。
