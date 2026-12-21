---
name: gui-verify
description: 当创建、修改或修复任何 Windows 桌面/GUI 应用代码（WPF、WinUI、Avalonia、WinForms、Qt、Tauri、Electron、Slint 等），或需要检查窗口界面、交互流程与视觉效果时，必须主动调用本 Skill。指导 Agent 使用 gui_controller MCP 全自动构建、启动、审查控件树、操控、截屏并验证 Windows GUI 桌面应用，而不仅仅停留在编译通过。
---

# GUI 应用全自动验证工作流

当你完成了 Windows 桌面 / 客户端 UI 代码的修改后，按以下步骤进行端到端自测：

1. **构建与启动**：
   - 运行构建命令编译应用。
   - 在后台启动应用进程（如 `Start-Process`）。

2. **按需定位与检查首屏**：
   - 已知唯一窗口及目标控件时，直接 `gui_act`，不要固定执行“枚举 → 控件树 → 截图”三连调用；首次探索未知页面再检查控件树，视觉验证才截图。
   - 不知道窗口标题/句柄时，调用 `gui_list_windows` 确认应用窗口已加载（默认过滤 IME 与工具辅助窗口；返回 `is_minimized` 标记，最小化窗口默认不参与模糊匹配）。
   - 如果多个非最小化窗口同时匹配模糊标题，单窗口工具会报错并列出候选 `handle`，此时请直接传十六进制 `handle`（如 `0x001A05B2`）消歧。
   - 调用 `gui_inspect_window` 审查交互控件与坐标：
     - 交互控件（`Input` / `Button` / `ComboBox` / `CheckBox` / `Toggle` / `MenuItem` 等）会优先于静态 `Text` 保留，且会透传未知容器子节点（支持深层 Avalonia / WPF 树）。
     - 若树被省略，末尾会输出省略数量与建议 `budget`（默认 `1500`）或有效容器 `path`；如需暴露无名图标按钮/自定义面板可传 `include_unnamed: true`，仅看视口内元素可传 `visible_only: true`。
     - **切勿直接点击标记为 `onscreen=false` 的节点**（表示在窗口视口外、离屏或退化矩形）：应先 `scroll` 到视口内，或使用部分可见时附带的 `visible_rect`。
   - 核对布局、颜色或其他视觉效果时，支持图片的宿主优先调用 `gui_capture` 并传 `delivery: "inline"`，或随 `gui_act` 传 `observe: { "screenshot": true, "delivery": "inline", "max_edge": 768 }`，直接在响应中看图，不必再读取文件。`file`（默认）仅保存文件，`both` 保存并直返；`inline` 不落盘且不能指定保存路径。长边 `max_edge` 为 256–1024（默认 1024）；普通功能操作优先依赖控件状态。
   - 图片位于原生 MCP `image` 内容块，不是文本中的 Base64；结果中的 `image_content_index` 指向 `content` 数组索引。批次截图按动作顺序返回，最终观察截图排在最后。

3. **坐标与 DPI 语义（重要）**：
   - 本服务启用了 Per-Monitor DPI Awareness v2：`gui_list_windows`、`gui_inspect_window`、`gui_capture` 与 `gui_act` 中的像素坐标均为**物理像素**（高分屏 200% 下是逻辑分辨率的 2 倍，切勿与逻辑 DPI 坐标混用）。
   - `gui_act` 的 `x` / `y` 均相对于**完整窗口外接矩形（`GetWindowRect`）左上角**：
     - `0.0 <= coord <= 1.0` 视为归一化比例（`1.0` 代表 100% 右/下边缘）。
     - `coord > 1.0` 视为窗口内物理像素偏移。
   - 点击坐标默认不允许落在窗口视口外（会直接报错阻止误点其他窗口，除非显式传 `allow_outside: true`）；也支持直接在 `click` 中传 `element_path` 按节点中心点击，并在返回结果中查看 `hit_tests` 诊断实际命中的控件。

4. **执行测试场景（批处理 & 动态动效验证）**：
   - 把可预测的连续步骤合并成一次 `gui_act`；只有下一步依赖未知页面内容时才拆批，不要一次点击或输入就调用一次工具。
   - `click` / `hover` 支持 `target: { "id": "SaveBtn" }` 或 `target: { "name": "保存", "role": "Button" }`。按原始 UIA 属性精确匹配，多字段取交集；同名多个控件会返回候选而不是猜测。`target`、`element_path`、`x/y` 三种定位方式不可混用。
   - 输入框使用 `fill`（`target` + `text`，替换并验证值）；复选框使用 `set_checked`（`target` + `checked`，已经是目标状态就不再切换）。分别要求 UIA ValuePattern/TogglePattern，不支持时返回明确错误，再由模型选择原有 click/type 方式；不会盲目重试输入。
   - 页面切换或异步加载后，在同一批次内使用 `wait_for`（`target` + `state` + 可选 `timeout_ms`，默认 3000ms）替代猜测式 `wait`。支持 `exists/visible/hidden/gone/enabled/checked/unchecked/text_contains`，最后一种需额外 `text`；`assert` 使用同样的条件但只检查一次。隐藏包含不存在，消失仅指不存在；条件等待也受整批超时限制。
   - 需要继续探索时传 `observe: { "tree": true, "budget": 600 }`，在操作返回中直接获取最新可见控件树，不再追加 inspect。截图需显式 `screenshot: true`；无需观察时省略 observe。
   - 典型动作链：`fill` → `set_checked` → `click 保存` → `wait_for 保存成功`，一次完成修改与验证。
   - **验证动态动效（推荐）**：
     - **先确认视频模态能力**：在需要核验动效、交互反馈或画面动态变化时，先调用 `gui_probe_video`（若已通过参数、`initialize`、环境变量 `WINPILOT_VIDEO_CAPABILITY` 或 `winpilot_config.json` 声明模态能力则自动跳过实测）。未声明时它会释放包体内嵌的确定性测试视频（`~/.gui_cache/video_probe.mp4`，或按需传 `delivery: "both"` 附带 MCP `EmbeddedResource`），读取视频并回传观察到的颜色/数字/方向即可完成校验；若当前模型/宿主不支持视频输入，传入 `supported: false` 即可。
     - **交互触发的动效**（按钮点击波纹、弹窗淡入、抽屉滑出、Tooltip 悬停展开）：直接在 `gui_act` 中传入顶层 `record: { "quality": "medium", "pre_roll_ms": 50, "post_roll_ms": 600, "output_mode": "auto" }`，或在动作序列中穿插 `record_start` / `record_stop`，即可在触发动作前抓取基准帧并零延迟录制整段过渡动画（支持使用 `hover` 触发悬停态动效）。
     - **持续性动效**（Loading 动画、骨架屏、自动轮播、滚动惯性）：调用 `gui_record` 录制指定时长（默认 `1500ms`）。
     - **预设视频等级 (`quality`)**：`high`（`1440px` / `60fps` 高质量 VBR，适合细致打磨微动效与文字细节）、`medium`（`1024px` / `30fps`，日常开发默认档）、`low`（`720px` / `15fps` 紧凑体积，适合快速原型流转）。
     - **自动路由与退化（`output_mode: "auto"`）**：确认当前模型支持视频输入后默认输出高效压缩的 **H.264 MP4**（采用静态帧时长合并 + VBR 保留动态细节）；不支持视频时自动退化到带毫秒时间戳的 **Filmstrip 序列拼图**（`filmstrip_path`）。
   - **全有或全无预校验**：`gui_act` 会在执行任何动作前先校验整批 `actions`；任一项非法时整批都不会执行，并精确报错到 `actions[i]` 索引。
   - 已聚焦窗口不会额外固定等待；`type` / `hotkey` 前会再次确认前台窗口，失焦时返回 `FOCUS_LOST` 并停止，`auto_focus: false` 不会绕过该保护。
   - `type` 默认采用 `type_mode: "auto"`：优先通过 UIA `ValuePattern`（空输入框）或在中文等 CJK 输入法布局下自动通过剪贴板安全注入（自动保存并恢复原剪贴板），也可显式指定 `"value"` / `"keys"` / `"paste"`。

5. **核验与清理退出**：
   - 检查 `assert` / `wait_for` 是否成功，以及返回的 `observation`、`hit_tests` 或截图确认结果；`elapsed_ms` 是本次服务端耗时，不是模型推理耗时。
   - 运行中失败会停止后续动作并以 `isError=true` 返回 `status: partial`、`executed`、`failed_index` 和结构化 `error`；默认附带尽力获取的当前控件树。`executed` 只计完整成功的动作，失败动作本身也可能已产生副作用。利用现场决定下一步，不要整批重放；预校验不是执行事务，不会回滚。
   - 测试完毕调用 `gui_close_window` 发送 `WM_CLOSE`；若窗口因未保存弹窗仍未退出，工具会返回 `close_requested_still_open`，可继续检查弹窗或传 `force_kill_pid: true` 清理进程。

## 给被测桌面应用开发者的可访问性建议

- 为自定义图标按钮、导航栏、工具栏与卡片补充 `AutomationProperties.AutomationId` 与 `AutomationProperties.Name`（避免列表项退化为模型类名 `ToString()`）。
- 浮层关闭按钮建议设置 `AutomationProperties.Name="关闭"`，以便直接通过 UI 树定位而无需盲点坐标。
