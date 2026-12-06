# HexLite 功能与实现细节

README 之外的完整说明：识别链路、界面行为、数据通道、排障与更新。架构层面的取舍与踩坑记录见 [`DESIGN.md`](DESIGN.md)。

- [评分公式](#评分公式)
- [坐标换算](#坐标换算)
- [叠加层对齐与防闪烁](#叠加层对齐与防闪烁)
- [自动找卡（不依赖分辨率）](#自动找卡不依赖分辨率)
- [选人界面英雄胜率](#选人界面英雄胜率)
- [选人浮层（Champ Select HUD）](#选人浮层champ-select-hud)
- [名册页：每个英雄的双信源胜率](#名册页每个英雄的双信源胜率)
- [HexBox 数据查询](#hexbox-数据查询)
- [推荐出装](#推荐出装)
- [游戏内右上角出装窗](#游戏内右上角出装窗)
- [对局内识别当前英雄](#对局内识别当前英雄)
- [叠加层每张卡四行](#叠加层每张卡四行)
- [识别框微调](#识别框微调)
- [触发判定（避免战斗中被误触发）](#触发判定避免战斗中被误触发)
- [命令行诊断](#命令行诊断)
- [排障](#排障)
- [自动更新](#自动更新)
- [数据热更新](#数据热更新)

## 评分公式

```
base = Hexdata 综合评分（无则 50 + (全局胜率 - 0.5) × 400）

精修模型优先（src-tauri/data/matchup_model.json，575 条英雄×符文）：
  delta = 按英雄物理/魔法伤害构成加权后的双重差分
          [p_c(H,A)-p(H,A)] - [p_c(H)-p(H)]，已按 n/(n+16000) 收缩
  adj   = clamp(delta × 500, -15, +15)
  标注  = 置信度 <50% 或 |阶段 shift| > 2σ 时显示

降级到 ResG 全量数据（约 2.4 万条）：
  delta = 本英雄增量 × n/(n+16000)          ← K 收缩，抑制小样本虚高
  adj   = clamp(delta × 500, -15, +15)      （样本 < 300 只展示不打分）

score = clamp(base + adj, 0, 100)
```

标签：≥70 推荐 / 55~70 可用 / <55 别选；全局样本 < 819 局额外标「低样本」。排序按 score 降序给出 `#1/#2/#3`，叠加层颜色同步。前端会标注「双重差分 / 收缩」和置信度，方便区分口径。

精修模型来自对 HexBox 1.1.4 shipping artifact 的静态研究（见仓库外的逆向报告），`tools/convert_matchup.py` 可复现转换；运行时可用 `data/matchup_model.json` 覆盖内嵌基线。

## 坐标换算

`data/augment_presets.json` 的 1080p 基准被内联进 `config.rs`：基准原点 {720,412,480,90}，三个文本框 {462,433,260,47} / {830,433,…} / {1199,433,…}。

运行期按 `游戏客户区高度 / 1080` 等比缩放（2K 即 ×1.3333 → {616,577,347,63} 起），并优先用游戏窗口客户区原点，找不到窗口才退回显示器原点。

## 叠加层对齐与防闪烁

- **水平对齐**：窗口宽度按「第一张卡中心 → 最后一张卡中心 + 一张卡宽」计算；每张卡按检测器给的**各自中心**绝对定位（不用 `space-between`，卡间距并不总是等分）。检测不到中心时退回识别框中心。
- **3 张 / 4 张都支持**：第 4 轮起会一次给 4 张，位图、识别、浮层宽度全部按下发张数自适应。
- **垂直位置**：控制台「垂直偏移」(`overlay_offset_y`) 以 1080p 为基准，2K 自动 ×1.333。
- **刷新后识别失败**：画面确实像三选一但连续 6 次一个符文都没认出来时，清空旧卡并在状态栏写「识别失败，正在重试…」。
- **防闪烁**：① 候选内容签名（槽位+排名+分数+轮次+英雄+出装）不变不推送；② 页面同内容不重绘；③ 窗口几何没变不重新 `set_position/show`；④ 判定失败要连续 8 帧（约 2 秒）才隐藏。

## 自动找卡（不依赖分辨率）

本机存在 `own-card-detector.onnx`（HexBox 同款，`%LOCALAPPDATA%\HexBox\models\` 或 `%LOCALAPPDATA%\HexLite\data\`，也可用环境变量 `HEXLITE_DETECTOR` 指定）时，每帧先把游戏客户区等比缩到 512×512 跑一次小检测模型，取卡牌中心点（约 9ms，一轮 3~4 个），再按中心裁 `400×88` 交给 OCR。换分辨率、改 UI 缩放都不用重调框；检测不到合规的一排卡自动退回固定坐标。

控制台「自己找卡」开关对应 `use_detector`；填了自定义识别框（`custom_rects`）时会自动让位。

## 选人界面英雄胜率

进入选人界面时，程序 OCR 客户端左侧 5 行英雄名（客户端 UI 固定 1280×720 设计、等比居中，行距 79），用英雄目录匹配后在每行右侧贴一条胜率标签：`英雄称号 + 全网胜率 + T 级`，低于 49% 标红。命中 ≥3 个英雄才认为是选人界面。

- **不需要管理员权限**：这条路看的是客户端窗口画面（`RCLIENT`），不依赖 LCU。国服 lockfile 是 0 字节、`LeagueClientUx` 以管理员启动时，普通权限读不到选人会话，画面识别是默认兜底。
- **坐标对不上时**：客户端截图存到 `%LOCALAPPDATA%\HexLite\debug\champ_select_client.png`（每进程最多两次），照着这张图校准。

## 选人浮层（Champ Select HUD）

选人阶段在客户端窗口右侧贴一块深色浮层（右侧放不下退回左侧），列出**我方 5 人 + 替补席 + 对手**每个英雄的全服胜率、T 级和场次，替补席按胜率排序、最高一条标亮。高度按内容实测自适应，屏幕装不下先收紧行距再裁高。

- **数据来源**：LCU 只读接口 `/lol-champ-select/v1/session`（`myTeam` / `theirTeam` / `benchChampions` / `localPlayerCellId`），700ms 轮询，仅 `phase == ChampSelect` 时显示。
- **不进选人也能看**：控制台「02 手活 → 选人浮层」点一下即用样例数据亮 12 秒；或 `hexlite.exe --picker-preview`。
- **权限与自动提权**：按 `lockfile → 进程命令行（PEB）→ PowerShell` 三路找连接。GUI 启动时自检，普通权限会弹 UAC 请求提权，拉起管理员实例后当前实例退出（提权实例带 `--elevated`，不会反复弹窗）。拒绝后仍以普通权限运行，可用控制台「以管理员重启」重试；命令行子命令不触发提权。想完全不弹 UAC：右键 exe → 属性 → 兼容性 → 勾选「以管理员身份运行此程序」。
- **排障**：`hexlite.exe --picker-status` 打印是否管理员、连接来源、阶段与选人会话；提权结果记在 `startup_elevate.log`。

## 名册页：每个英雄的双信源胜率

控制台 03 ROSTER 每行三个数：**ResG 全局胜率 / HexBox 胜率 / HexBox 出场率**，外加场次。

- **信源切换**：`两源 / ResG / HexBox`。单信源时另一列淡化，排序键自动切到该信源。
- **点表头排序**：ResG / HEX / 出场 / 场次，均降序，当前键带 ▾。
- **数据来源**：ResG 取 `catalog.json` 的 `champions[].wr`；HexBox 取竞品随附的 `champions.json`，已由 `tools/convert_hexbox_local.py` 转成内嵌 `hexbox_local.json`，装了竞品时优先读安装目录那份。
- **两源口径**：同一模式的不同样本。实测 173 个英雄按中文名 100% 对上，胜率差均值 0.16pp、最大 ±3.8pp——并排看的是交叉验证。

## HexBox 数据查询

选一个英雄，把 **ResG 出装**和 **HexBox 数据**并列：

- **出装对照**：按装备名合并成一行，左列 ResG 胜率、右列 HexBox 胜率，各带场次。
- **右侧天命局**：竞品 `destiny.json` 口径——拿到天命符文后的胜率、分阶段（第 1/2 轮）胜率、天命武器推荐、公式出装（出门 / 核心）。
- **控制**：信源切换、场次门槛（300+/1500+/6000+）、装备名搜索、按场次或胜率排序、`刷新 HexBox 数据`。
- **数据获取**：只访问公开端点 `https://box.hexdata.com.cn/v1/web/hexdata/destiny.json`；竞品的 `/api/hexdata/*` 等需要授权或明确拒绝自动化访问，本项目不碰。
- **离线可用**：缓存为 `hexbox_destiny.json`，没有缓存回退内置快照 `destiny_snapshot.json`。

## 推荐出装

按当前英雄给两组出装，控制台 05 PICK 卡和叠加层底部都显示：

- **ResG**：英雄详情里的出装表，过滤「样本 ≥ 2000 局」后按胜率排，取前 **6 件**，每件附**胜率影响**（该装备对局胜率 − 本英雄整体胜率，保留一位小数，高于平均标红、低于标绿）。
- **Hexdata**：英雄页「装备」表，按 HexScore（已做样本收缩）取前 **5 件**，附胜率与局数。
- **成品路线**：ResG `combos` 五件套里样本 ≥50 局、胜率最高的一条，按购买顺序列出五件 + 组合胜率/局数/出场率。
- **第 5 件卡片**：每条五件套一行装备图标（随包内置 `ui/icons/items/{id}.png`，缺图回退 ddragon），右侧是组合胜率 + 胜负差 + 选用率/局数。

装备中文名来自 Data Dragon 的 `zh_CN/item.json`，首次抓取时下载并缓存为 `ddragon_item_names.json`。

两个平台口径不同：ResG 是「出了这件装备的对局胜率」；Hexdata 是它自己的收缩评分口径，冷门装备会因样本小出现虚高，所以那行特意标了局数。Hexdata 对批量请求会 429 限流，出装按需抓（当前英雄第一次出现时抓 1 页并缓存）。

## 游戏内右上角出装窗

对局中在游戏客户区右上角贴一块独立小窗（`420×250`，按分辨率等比缩放，鼠标穿透、不抢焦点），内容是 ResG「第 5 件」那张表：五件套组合按胜率排前 4 条：

```
01  49.79%  +4.4   1.19% · 3800 局
帝国指令 → 残疫 → 视界专注 → 蜕生 → 灭世者的死亡之帽
```

- 胜率后的差值 = 组合胜率 − 本英雄整体胜率，**正的红、负的绿**；右侧是选用率与场次。
- 只在**真的在对局里**才显示：实时客户端接口（`127.0.0.1:2999`）认出英雄，或 LCU 处于 `GameInProgress`。
- 关掉叠加层（Shift+F7）时一起收。
- 位置固定、不接受拖动（鼠标穿透），坐标取 `settings.json` 的 `gear_pinned` / `gear_pos_x` / `gear_pos_y`；控制台「恢复默认位置」可清掉。

## 对局内识别当前英雄

进对局后 LCU session 未必还留着英雄，所以优先走实时客户端数据接口（`http://127.0.0.1:2999/liveclientdata/activeplayer`，无需鉴权）：

1. 取 `championName`（英文，如 `Ashe`）；
2. 用英雄目录的 `alias` 反查英雄 id（大小写、空格、标点容错）；
3. 叠加层照常联动胜率，出装窗给五件套。

LCU session 作为兜底，都拿不到按「未识别」处理。单独验证：`hexlite.exe --live`。

## 叠加层每张卡四行

1. 排名角标 + 符文名 + 稀有度
2. 综合评分 + 标签（推荐/可用/别选）
3. **全局胜率**（ResG 全局样本）+ Hex 分（Hexdata）
4. **本英雄胜率 · 联动增量（pt）· 本英雄样本**；样本 ≥300 局才参与加分

## 识别框微调

控制台「识别框微调」输入水平/垂直像素偏移，点「按偏移调整并保存」即整体平移三个识别框（写入 `settings.json` 的 `custom_rects`）；「恢复预设」回到按客户区等比换算的默认框。当前生效的三个框以 `x,y,宽×高` 展示，方便对照 `--capture` 存下的截图。

## 触发判定（避免战斗中被误触发）

每一帧只截三个小框，先做轻量统计：

- 至少 2 个框里存在「亮金色文字」像素（V≥150、R≥G、R−B≥30、G−B≥12，占比 0.2%~50%）；
- 且画面有足够梯度（std > 8）。

OCR 之后还要过**多帧确认**：同一槽位认到同一符文至少 2 帧、多帧平均置信度过 62%、且至少 2 个槽位确认才显示叠加层。动画期只认到半个名字、单帧误读都会被挡掉；确认后偶发漏检 3 帧内沿用旧值。门槛可在控制台「确认门槛 / 连续帧数」调整，日志里的 `累计确认 2/3（最弱 88%，门槛 62% / 2 帧）` 就是这条判定。

## 命令行诊断

```powershell
hexlite.exe --selftest          # 离线：系统字体渲染 50 个符文名 → OCR → 匹配，打印准确率
hexlite.exe --fetch             # 仅抓数据并构建目录，打印统计
hexlite.exe --verify 22         # 用指定英雄跑一遍匹配+打分（可再跟三个符文名）
hexlite.exe --capture           # 按当前游戏窗口截 3 个区域并 OCR，输出到 %LOCALAPPDATA%\HexLite\debug
hexlite.exe --watch 300         # 持续采样 300 秒，出现较多文字时自动存整屏+裁剪样本
hexlite.exe --detect-ocr <图>   # 用卡牌检测器找三张卡中心并 OCR 每个裁框
hexlite.exe --heroes-image <图> # 选人界面截图跑 5 行英雄名识别
hexlite.exe --aliases           # 检查别名表是否加载，抽查易错译名
hexlite.exe --lcu               # 读 LCU 当前阶段与选人 session
hexlite.exe --items 22          # 某英雄的两平台出装
hexlite.exe --picker-status     # 选人浮层排障：权限 / LCU 连接来源 / 选人会话
hexlite.exe --picker-preview    # 用样例数据亮出选人浮层（12 秒）
hexlite.exe --live              # 打印实时接口给的英雄名与匹配到的英雄
```

识别失败留证（需先在控制台打开「开发者模式」）写到 `%LOCALAPPDATA%\HexLite\debug\offer\`：固定文件名是最近一次现场，数字子目录保留历史，跨运行只保留最近 8 份。

## 排障

- **叠加层不出现**：看 `%LOCALAPPDATA%\HexLite\hexlite.log`，日志会记录 `未通过三选一判定` 时三个框的 mean/std/gold、`识别完成 … 命中 n/3`、`叠加层显示 …`、`[ui] render n 项`，能判断是坐标偏了、判定没过，还是 OCR 认错。
- **坐标整体偏了**：用「识别框微调」平移，或用 `--capture` 看 `debug\` 里的裁剪图有没有框住符文名。
- **测试前先 `Stop-Process -Name hexlite -Force`**：同名实例会被单实例互斥体拦住（`Local\HexLite_SingleInstance_v1`），残留进程会画出旧叠加层。

## 自动更新

客户端只认一份清单（默认指 GitHub Release 的固定别名，可在控制台「更新源」改）：

```text
GET latest.json  →  版本比当前新？
  → 下载 zip（存成 URL 里的原文件名）
  → sha256 对得上？
  → minisign 验签（公钥内嵌在二进制里，key id 必须一致）
  → 解包到 %LOCALAPPDATA%\HexLite\update\<版本>\staging
  → 写 apply-<版本>-<pid>.cmd，本进程退出，脚本覆盖文件后把程序拉起来
```

- 验签在**解包之前**：验不过，一个文件都不会落地。
- 覆盖用 `robocopy /E /IS`：不删包里没有的文件，覆盖前备份 exe，失败回滚。
- 下次启动比对 `pending.json` 里的版本，日志写「更新完成 vX」或「更新没生效」。

发版（首次先建密钥，私钥别提交）：

```powershell
cd src-tauri
cargo run --example minisign_tool -- keygen --out ..\.keys   # 生成 .keys/updater.key + .pub
# 把 .pub 内容贴到 src-tauri\keys\updater.pub，再重新 build
cd ..
.\build.ps1 -Release            # 出 dist\HexLite_<版本>_x64.zip + .minisig + latest.json
.\build.ps1 -Release -Publish   # 顺手 gh release create
```

自测整条链路（本地起 HTTP 服务，不联网）：

```powershell
cd src-tauri
cargo run --example update_selftest              # 8 项：正常/篡改/错钥/无签名/同版本/换文件
cargo run --example update_selftest -- --dir ..\dist   # 用内嵌公钥验 dist 里那份 zip 和清单
```

## 数据热更新

海克斯名单和胜率统计走另一条轻量通道，和 exe 更新互不干扰：

```text
GET data-release/manifest.json（仓库 raw 直链，push 即生效）
  → 比对 data\.catalog-version
  → 下载 catalog.json 到 data\_data_incoming\
  → 校验 sha256（纯 JSON，不执行代码，不需要 minisign）
  → 原子替换（旧文件挪 .bak，失败回滚）→ 写版本标记
```

启动时静默检查，失败只记日志、继续用本地数据。目录在启动时已加载进内存，**替换后下次启动生效**；控制台也可手动触发。`HEXLITE_DATA_MANIFEST` 可指向自建清单。

维护数据（每次版本更新后跑一遍）：

```powershell
python tools\sync_augments.py      # 从 LCU 资源拉官方 ARAM 名单 → src-tauri\data\aram_official.json
# 用 HexLite 的 --fetch 重抓 ResG / HexData 统计，覆盖 %LOCALAPPDATA%\HexLite\data\catalog.json
python tools\pack_data.py          # 剔掉旧版占位条目 → data-release\manifest.json + catalog.json
git add data-release && git commit && git push   # push 完客户端下次启动就拿到
```

官方 `cherry-augments.json` 里 `ARAM_` 条目的 `id` 与统计站 id 是同一套，所以两边按 id 对齐；统计站还没命名的海克斯用官方名补上。