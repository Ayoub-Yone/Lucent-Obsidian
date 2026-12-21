# MiniMax 功能本地测试步骤（v3.0.25）

> 适用代码：分支 `feat/minimax-v3.0.25`（MiniMax 功能提交 `80dc2a9 feat: MiniMax in AI Chat and AI usage widget`，基于上游 v3.0.25）  
> 环境：Windows / PowerShell，工作目录 `D:\tiger\Lucent-Obsidian`  
> 自动化测试基线：`cargo test --workspace` → 581 passed / 0 failed / 31 ignored  
> 本文件取代旧版 v3.0.22 的清单（历史：旧版 28 项中已手工通过的为 1–8、10、17、18、20、21、26、27）。

---

## 0. 测试前准备

1. **退出正在运行的 Lucent**（按 `Ctrl + Alt + Shift + R` 还原 Windows 原生任务栏）。
2. 准备测试材料（按需）：
   - 可用的 MiniMax M Plan Key（中国站或国际站；如两个站点都有最好）；
   - 一个**无效 Key**（可把真实 Key 改错一位，或直接填 `sk-invalid-test`）用于错误提示测试；
   - 可选：Scale 套餐账号（用于 B7）。
3. **备份当前数据（推荐）**。设置、密钥、Widget 布局都在 `%APPDATA%\lucent-obsidian`，备份后跑完可以还原到测试前状态：

```powershell
$src = Join-Path $env:APPDATA "lucent-obsidian"
$dst = Join-Path $env:APPDATA "lucent-obsidian-backup"
if (Test-Path $dst) { Remove-Item $dst -Recurse -Force }
Copy-Item $src $dst -Recurse -Force
```

需要还原时（先确认 Lucent 已退出）：

```powershell
Remove-Item (Join-Path $env:APPDATA "lucent-obsidian") -Recurse -Force
Copy-Item (Join-Path $env:APPDATA "lucent-obsidian-backup") (Join-Path $env:APPDATA "lucent-obsidian") -Recurse -Force
```

> 说明：`%APPDATA%\lucent\exit.log` 是退出/崩溃原因日志，与 `lucent-obsidian` 分开存放。

---

## 1. 环境激活与自动化测试

```powershell
Set-Location D:\tiger\Lucent-Obsidian
git switch feat/minimax-v3.0.25
git log -1 --oneline
Set-ExecutionPolicy -Scope Process Bypass -Force
. .\.dev-env\env.ps1

cargo check --workspace
cargo test --workspace
```

**预期结果**

- `git log --oneline -3` 中包含 `80dc2a9 feat: MiniMax in AI Chat and AI usage widget`（其上是测试文档提交，其下是上游 `02cfad4 3.0.25: ...`）。
- `cargo check --workspace` 通过。本机工具链可能出现一条链接器告警  
  `ld.exe: .rsrc merge failure: multiple non-default manifests`，是已知的本地环境问题，不影响运行，可忽略。
- `cargo test --workspace` 每个测试二进制都输出 `ok`：
  - `lucent-app`：**257 passed; 0 failed; 2 ignored**
  - `lucent-core`：**311 passed; 0 failed; 27 ignored**
  - `lucent-render`：**13 passed; 0 failed; 2 ignored**
  - 合计 **581 passed; 0 failed; 31 ignored**
- 31 个 ignored 均为依赖真实桌面/硬件的现场测试，与 MiniMax 无关。

只快速跑 MiniMax 相关（约几秒）：

```powershell
cargo test -p lucent-core minimax
cargo test -p lucent-app minimax
```

---

## 2. 启动与退出

正常启动：

```powershell
cargo run -p lucent-app
```

直达指定页面（省去翻菜单，推荐按用例使用）：

```powershell
cargo run -p lucent-app -- --open-settings accounts      # 设置 › 账户和密钥
cargo run -p lucent-app -- --open-settings ai-chat       # 设置 › AI 聊天
cargo run -p lucent-app -- --open-settings automations   # 设置 › 自动化
cargo run -p lucent-app -- --open-picker                 # Widget 选择器
```

- 可追加 `--lang zh`（或 `en` / `de` / `ar` / `he` 等 17 种代码）指定界面语言；测试完可在 `设置 › 程序坞和任务栏` 里切回中文。
- 例：`cargo run -p lucent-app -- --open-settings accounts --lang en`
- **退出**：按 `Ctrl + Alt + Shift + R`（恢复 Windows 原生任务栏并退出），等原生任务栏回来后才能再次启动。
- 下文凡写「重启」，均指：`Ctrl + Alt + Shift + R` 退出 → 重新执行启动命令。
- **重要**：验收真实 Key 之前，确认 **设置 › 日历（或 设置 › 高级）› 模拟模式** 处于关闭状态。模拟模式开启时所有外部 Widget 都显示本地模拟数据（不联网、不用 Key），会掩盖真实错误和真实额度。

---

## 3. 快速复测路径（约 10 分钟，先跑这一段）

如果只想确认 v3.0.25 迁移没有破坏上次的修复，按顺序做这 7 步即可：

1. `cargo run -p lucent-app -- --open-settings accounts` → 找到 MiniMax 区块：`M Plan 订阅 Key`、`MiniMax 区域`（默认 `中国站`）、状态行。
2. 粘贴**无效 Key** 保存 → 状态行应显示 `错误 · MiniMax subscription key is invalid or expired (use an M Plan key)` 完整文本。
3. 添加 2x1 MiniMax Widget → 鼠标悬停错误文本 → 应循环滚动显示完整报错。
4. `--open-settings ai-chat` → 第 6 行 MiniMax 显示 `未连接 · M Plan 订阅 Key · MiniMax-M4 · 1458`，右侧按钮 `添加密钥`，点击能跳到 Accounts 并定位到 MiniMax 行。
5. 添加 AI 聊天 Widget → 点顶部 AI 名称展开列表 → 点 MiniMax 行展开连接步骤（提示语 + 输入框 + `保存`，**没有**「获取免费密钥」按钮）→ 粘贴 Key 保存后该行可用。
6. 切换亮色 / 深色主题，看 MiniMax 图标是否白底 / 深底切换（官方粉橙渐变波形）。
7. `--open-settings automations` → `AI 额度恢复提醒` 下有 `MiniMax` 开关且默认开启；重启后 Key、区域、开关都保持。

---

## 4. 完整测试用例（逐项打勾）

标注「需要真实 Key」的用例在没有真实订阅时可直接跳过并在记录表写「跳过」；其余用例用无效 Key 或模拟模式即可验证。

### A. 账号配置与持久化

- [x] **A1（P0）账户页 MiniMax 区块**  
  操作：`cargo run -p lucent-app -- --open-settings accounts`，向下滚动到 MiniMax。  
  预期：`AI 用量上限` 区块中依次是 Claude … GLM (Z.ai)、MiniMax；MiniMax 区块包含 `M Plan 订阅 Key` 输入框、`MiniMax 区域` 分段选项（`中国站` / `国际站`，全新配置默认选中 `中国站`）、最下方状态行；未保存 Key 时状态行为 `未设置`。
- [x] **A2（P0）保存 Key 与重启持久化**  
  操作：粘贴 Key → 保存；观察状态行；重启程序后重新打开 Accounts。  
  预期：状态行先显示 `加载中…`，随后变为 `已连接`（无效 Key 则为 `错误 · <完整错误>`）；重启后 Key 仍在，无需重填，状态行恢复为 `已连接` 或 `错误 · …`。
- [x] **A3（P0）区域切换与持久化**  
  操作：区域切到 `国际站` → 重启 → 查看 → 切回 `中国站` → 重启 → 查看。  
  预期：两次重启后所选区域分别保持为 `国际站`、`中国站`。
- [ ] **A4（P0）AI 聊天页的 MiniMax 条目与跳转**  
  操作：`cargo run -p lucent-app -- --open-settings ai-chat`，查看 `在线 AI` 区块。  
  预期：
  - 共 9 行，MiniMax 为第 6 行（排在 Claude 之后）；
  - 未配置 Key 时：主标题 `6. MiniMax`，副标题 `未连接 · M Plan 订阅 Key · MiniMax-M4 · 1458`，右侧按钮 `添加密钥`；
  - 点 `添加密钥` 后跳到 Accounts 并定位到 MiniMax 的 `M Plan 订阅 Key` 行；
  - 配置好 Key 后，该行副标题变为 `就绪 · M Plan 订阅 Key · MiniMax-M4 · 1458`，按钮消失。
- [x] **A5（P1）删除 Key 后状态回退**  
  操作：在 Accounts 清除 MiniMax Key。  
  预期：状态行回到 `未设置`；AI 聊天页 MiniMax 回到 `未连接` 且重新出现 `添加密钥` 按钮；已添加的 MiniMax Widget 回到未配置提示，不残留旧数值、不崩溃。

### B. Widget 添加

- [ ] **B1（P0）选择器搜索添加**  
  操作：`cargo run -p lucent-app -- --open-picker`，搜索框分别输入 `minimax`、`mplan`。  
  预期：两次都能出现 `MiniMax` 卡片，描述为 `MiniMax M Plan 5 小时与每周套餐额度`，卡片预览图标正常；点击卡片即可添加到 Dock。
- [x] **B2（P1）全局搜索**  
  操作：`Alt + Space` 打开 Dock 搜索，分别输入 `minimax`、`mplan`、`minimax 额度`。  
  预期：都能搜到 MiniMax Widget；同时抽查普通应用名仍可正常搜索与启动。
- [x] **B3（P0）三种尺寸布局**  
  操作：分别添加/切换 `1x1`、`2x1`、`3x1` 的 MiniMax Widget。  
  预期：三种尺寸都不重叠、不溢出、不崩溃；1x1 显示简版/图标，2x1 与 3x1 显示 5 小时与 Weekly 两行信息。
- [x] **B4（P0）未配置状态与点击跳转**  
  操作：清除 Key 后添加或查看 MiniMax Widget；点击卡片上的提示区域。  
  预期：显示未配置提示（文字完整或在 2x1 下悬停可滚动查看）；点击后跳转到 Accounts 的 MiniMax 区块。
- [ ] **B5（P0）中国站真实额度（需要真实 Key）**  
  操作：配置中国站 Key、区域选 `中国站`、关闭模拟模式，添加 2x1 或 3x1 MiniMax Widget。  
  预期：同时显示 5 小时窗口与 Weekly（周）窗口的已用百分比及重置时间；数值不是固定 0、不是乱码；与 MiniMax 控制台基本一致；无 5 小时窗口的套餐（Scale）只显示 Weekly，不出现假的 5 小时 0% 行。
- [ ] **B6（P1）国际站链路（需要国际站 Key）**  
  操作：区域切到 `国际站`，使用国际站 Key。  
  预期：Widget 额度正常读取；AI 聊天也能回复；与 A/B 项区域不匹配时显示可读错误而不是原始文案。
- [ ] **B7（P1）Scale 套餐兼容（需要 Scale 套餐 Key）**  
  操作：用 Scale 套餐 Key，区域与站点一致。  
  预期：只显示 Weekly 窗口，无 5 小时假数据，不崩溃。
- [ ] **B8（P1）刷新、轮询与重连**  
  操作：放着观察一个轮询周期（默认间隔见设置），并做一次重启。  
  预期：数值会更新；Widget 不会重复添加；刷新过程中不闪到错误值，也不出现残留旧数据。
- [ ] **B9（P1）模拟模式外观预览（无真实 Key 时使用）**  
  操作：打开 设置 › 日历（或 设置 › 高级）› `模拟模式`，查看 1x1 / 2x1 / 3x1 的 MiniMax Widget。  
  预期：显示 5h / Weekly 的模拟数据与重置时间，布局正常。测完记得关闭模拟模式。

### C. AI 聊天（Chat Widget）接入

- [x] **C1（P0）打开聊天与 AI 列表**  
  操作：点击 Dock 上的 AI 聊天 Widget 打开对话面板；点击顶部当前 AI 名称展开列表。  
  预期：列表按 LMArena 分数从高到低排列，MiniMax 在 Claude 之后（第 1458 分）；未配置时 MiniMax 行副标题带 `点击连接`。
- [x] **C2（P0）在聊天面板内连接 MiniMax**  
  操作：点击 MiniMax 行展开连接步骤 → 把 Key 粘贴到输入框 → 点 `保存`。  
  预期：
  - 提示语为 `在此粘贴 MiniMax M Plan 订阅 Key。请在“设置 › 账户”中选择密钥所属区域（中国站或国际站）。`；
  - 展开区内**没有** `获取免费密钥` 按钮（Gemini / OpenRouter 才有）；
  - 保存后输入框收起、列表刷新，MiniMax 行变为可用；再点该行可选中，顶部标题显示 `MiniMax` 与 `MiniMax-M4`。
- [ ] **C3（P0）发送消息得到回复（需要真实 Key）**  
  操作：选中 MiniMax，发送一条短消息（如 `你好，用一句话介绍你自己`）。  
  预期：短暂显示 `MiniMax 回答中…` 后出现正常回复；回复内容来自 `MiniMax-M4`；会话在重开面板后仍在。
- [x] **C4（P1）对话中切换 AI**  
  操作：发一条消息后，点顶部名称切到另一个已就绪 AI（如已配置的 Claude/ChatGPT），再发一条，再切回 MiniMax。  
  预期：每条消息按当时选中的 AI 回答；新 AI 能看到完整上下文；切换和回复过程不崩溃。
- [ ] **C5（P0）未配置时的引导文案**  
  操作：清空所有 AI 配置，添加 AI 聊天 Widget 并打开。  
  预期：空状态提示为 `请在 设置 › AI 聊天 中登录 AI 或下载模型，然后重新打开此面板。`；点面板右上角的设置按钮能进入 设置 › AI 聊天，且列表中能看到 MiniMax 在内的全部 AI。
- [ ] **C6（P1）无效 Key 的错误提示**  
  操作：在 Accounts 或聊天面板填入无效 Key，触发额度轮询（或在聊天中发送一条消息）。  
  预期：显示可读英文错误 `MiniMax subscription key is invalid or expired (use an M Plan key)`（区域不允许时为 `MiniMax key is not allowed for this region (check Settings › Accounts › MiniMax region)`）；不出现上游 `status_msg` 原文；不崩溃。

### D. 错误提示可读性

- [ ] **D1（P0）Widget 错误文本悬停滚动**  
  操作：用无效 Key，添加 2x1 的 MiniMax Widget，把鼠标悬停在错误文本上。  
  预期：文字超宽时自动循环向左滚动，可看到完整错误；移开鼠标恢复省略号；不拖拽窗口、不崩溃、不卡顿。
- [ ] **D2（P0）Accounts 状态行完整显示**  
  操作：保持同一错误 Key，打开 设置 › 账户和密钥 查看 MiniMax 区块。  
  预期：状态行显示 `错误 · <完整错误文案>`，不截断；错误恢复后变成 `已连接`（清除 Key 则为 `未设置`）。
- [ ] **D3（P1）1x1 / 3x1 错误表现**  
  操作：分别查看 1x1、3x1 的 MiniMax Widget（同样错误 Key）。  
  预期：1x1 只显示图标/警示，无文字溢出；3x1 错误文本尽量完整，超出部分同样可悬停滚动。

### E. 品牌图标与主题

- [x] **E1（P0）亮色主题图标**  
  操作：在 `设置 › Liquid Glass`（外观页签）选择亮色主题（如 `米色`、`霜色`），查看 MiniMax 的 Widget 卡片、选择器卡片、Accounts 区块。  
  预期：白色圆角底 + 官方粉→橙渐变波形（左粉右橙）；不是旧版字母 `M`，无空白/裂图/错位。
- [x] **E2（P0）深色主题图标**  
  操作：切到深色主题（如 `纯 OLED 黑`、`黑曜石黑` 或深色 iOS Liquid Glass），查看同一批位置。  
  预期：图标自动变为深色底（#181E25）+ 同款粉橙渐变波形，无白边、无残影。
- [x] **E3（P1）主题来回切换与重启**  
  操作：亮/深主题来回切几次，再重启一次查看图标。  
  预期：图标随主题即时切换，缓存不串色（深色模式不残留白底，反之亦然）。

### F. 额度重置通知

- [x] **F1（P0）开关存在且默认开启**  
  操作：`cargo run -p lucent-app -- --open-settings automations`，找到 `AI 额度恢复提醒` 区块。  
  预期：在 Claude / ChatGPT / Gemini / Antigravity / GLM (Z.ai) 之后有 `MiniMax` 开关，且默认开启。
- [x] **F2（P1）开关持久化**  
  操作：关闭 MiniMax 开关 → 重启 → 查看 → 再打开 → 重启 → 查看。  
  预期：关闭后重启保持关闭，打开后重启保持开启。
- [x] **F3（P1）不串其他 Provider**  
  操作：关闭 MiniMax 开关，查看其他 AI 开关的状态，并重启确认。  
  预期：其他 AI 的开关状态与持久化不受影响，其他 AI Widget 正常。  
  （真实重置 Toast 需要窗口跨过重置时间才会出现；触发逻辑已有自动化测试 `minimax_quota_reset_fires_and_can_be_disabled` 覆盖。）

### G. 回归

- [x] **G1（P0）旧设置无损**  
  操作：用测试前已有的配置（备份前的数据）启动。  
  预期：原有账号、主题、固定应用、Widget、Automations 设置都保留，没有被重置或清空。
- [x] **G2（P0）其他 AI Widget**  
  操作：查看 Claude / ChatGPT / Gemini / GLM / Antigravity 的额度 Widget。  
  预期：仍正常显示与刷新，布局未被 MiniMax 影响。
- [x] **G3（P0）其他 AI 聊天**  
  操作：切换 MiniMax 区域或删除 MiniMax Key 后，用已配置的其他 AI 聊一句。  
  预期：原有聊天仍可正常使用。
- [x] **G4（P1）其他 Accounts 行**  
  操作：保存/清除 GLM (Z.ai)、DeepSeek 等其他账号行的 Key。  
  预期：行为与之前一致；MiniMax 区域行与状态行没有挤压或错位其他区块。
- [x] **G5（P1）v3.0.25 上游功能冒烟**  
  操作：日常使用 Dock 一分钟：打开/关闭应用、媒体控制、音量/通知区域、Settings 各页签切换。  
  预期：无崩溃、无布局错乱，确认 MiniMax 改动未影响 v3.0.25 的原有功能。

### H. 多语言抽检

- [x] **H1（P1）中文**  
  操作：默认中文界面，检查 Accounts MiniMax 区块、AI 聊天页、Widget 选择器与 Widget 卡片。  
  预期：文案完整，没有 `settings.minimaxRegion`、`widget.minimax.desc` 之类原始 key，无截断溢出。
- [x] **H2（P2）英文**  
  操作：`cargo run -p lucent-app -- --open-settings accounts --lang en`，检查 Accounts、AI Chat 页、Widget 名称/描述、区域选项、通知开关。  
  预期：全部为英文（`MiniMax region`、`M Plan subscription key`、`Not connected · M Plan subscription key · MiniMax-M4 · 1458` 等），无原始 key。
- [x] **H3（P2）德语 / 法语**  
  操作：分别用 `--lang de`、`--lang fr` 查看设置页与 Widget。  
  预期：MiniMax 文案已翻译，无截断、无溢出。
- [x] **H4（P2）RTL（阿拉伯语 / 希伯来语）**  
  操作：分别用 `--lang ar`、`--lang he` 查看设置页与 Widget。  
  预期：界面镜像正常、不崩溃、不重叠。

---


## 5. 结果记录

| 编号 | 优先级        | 结果（通过 / 失败 / 跳过） | 实际现象或报错原文 | 截图 / 日志 |
| -- | ---------- | ---------------- | --------- | ------- |
| A1 | P0         |                  |           |         |
| A2 | P0         |                  |           |         |
| A3 | P0         |                  |           |         |
| A4 | P0         |                  |           |         |
| A5 | P1         |                  |           |         |
| B1 | P0         |                  |           |         |
| B2 | P1         |                  |           |         |
| B3 | P0         |                  |           |         |
| B4 | P0         |                  |           |         |
| B5 | P0（真实 Key） |                  |           |         |
| B6 | P1（真实 Key） |                  |           |         |
| B7 | P1（可选）     |                  |           |         |
| B8 | P1         |                  |           |         |
| B9 | P1         |                  |           |         |
| C1 | P0         |                  |           |         |
| C2 | P0         |                  |           |         |
| C3 | P0（真实 Key） |                  |           |         |
| C4 | P1         |                  |           |         |
| C5 | P0         |                  |           |         |
| C6 | P1         |                  |           |         |
| D1 | P0         |                  |           |         |
| D2 | P0         |                  |           |         |
| D3 | P1         |                  |           |         |
| E1 | P0         |                  |           |         |
| E2 | P0         |                  |           |         |
| E3 | P1         |                  |           |         |
| F1 | P0         |                  |           |         |
| F2 | P1         |                  |           |         |
| F3 | P1         |                  |           |         |
| G1 | P0         |                  |           |         |
| G2 | P0         |                  |           |         |
| G3 | P0         |                  |           |         |
| G4 | P1         |                  |           |         |
| G5 | P1         |                  |           |         |
| H1 | P1         |                  |           |         |
| H2 | P2         |                  |           |         |
| H3 | P2         |                  |           |         |
| H4 | P2         |                  |           |         |

---

## 6. 判定标准与问题取证

**判定标准**

- 所有 **P0** 项必须通过（真实 Key 类项没有 Key 时可记「跳过」，不算失败）。
- P1 的错误提示、持久化、旧设置兼容、回归项不能有问题。
- 出现以下任一情况直接判失败：崩溃/重启循环；界面露出上游 `status_msg` 原文或原始文案 key；旧设置被清空；其他 AI 的聊天或额度 Widget 不可用。

**发现问题时请收集**

1. 用例编号（如 `D1`）以及当时状态：界面语言、主题（亮/深）、区域（中国站/国际站）、模拟模式开/关、用的是真实 Key 还是无效 Key；
2. 截图：包含整个 Widget 与设置面板，能看清完整文本或错误；
3. 控制台输出：运行 `cargo run -p lucent-app` 的终端最后 30 行左右；
4. 退出/崩溃原因日志：`%APPDATA%\lucent\exit.log`（看是否有 `lucent-obsidian:` 开头的新记录，例如 panic 或 `Ctrl+Alt+Shift+R` 属正常退出）。

把这些信息发给我即可定位和修复；修复后会重新跑全量 `cargo test --workspace` 再交给你复测。
