<p align="center"><img src="src-tauri/icons/icon-128.png" width="76" alt="HexLite"></p>

<h1 align="center">HexLite</h1>

<p align="center"><b>海克斯大乱斗 · 三选一实时推荐</b><br>
<sub>截屏识别卡面 → 大数据打分 → 透明叠加层告诉你该拿哪个</sub></p>

<p align="center">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-2021-000000?logo=rust&logoColor=white">
  <img alt="Tauri" src="https://img.shields.io/badge/Tauri-2-24C8DB?logo=tauri&logoColor=white">
  <img alt="Windows" src="https://img.shields.io/badge/Windows-10%201803%2B-0078D6?logo=windows&logoColor=white">
  <img alt="size" src="https://img.shields.io/badge/绿色包-25%20MB-bd8a15">
  <img alt="latency" src="https://img.shields.io/badge/一轮识别-42%20ms-2ea043">
</p>

<p align="center"><img src="docs/assets/offer.png" width="860" alt="游戏内三选一推荐叠加层"></p>

## 它做什么

打海克斯大乱斗时，三选一界面一出现，程序自己看屏幕认出三张（有时四张）卡，
用 ResG 与 Hexdata 的英雄×符文统计打分，在卡面上方盖一层编号与分数。

不用切窗口、不用查手机，**选之前就知道哪个是坑**。

## 为什么是「小」

- **单进程纯 Rust**：没有 Python 边车、没有 Node 构建链，一个 exe + 两个模型文件。
- **一轮 42ms，战斗期 0.16% 整机**：先读一条横带做像素统计，不像选卡界面就整轮跳过；
  一次识别 3~4 张卡名拼成一批做一次 OCR 推理（按核数取 2~4 线程），并关掉 ONNX Runtime
  线程池自旋，不跟游戏抢核。第一轮选完前进游戏即全速识别；之后按 Live Client API 的
  等级节点（3/7/11/15/21）待命，战斗期只留 2.5 秒一次的低频安全网探测。
- **不挑分辨率**：有个 512×512 的卡牌检测器自己找卡位，换分辨率、改 UI 缩放都不用调框。
- **不止三选一**：选人阶段的对手胜率浮层、对局中右上角的出装小窗、控制台的名册与出装对照；
  属性锻造器 /「超级粉丝」21 级奖励的**属性碎片三选一**也会识别——按英雄定位与当前出装标出推荐 / 可用 / 备选。

## 装起来

1. 从 [Releases](https://github.com/Disda-coding/HEXLite/releases) 下载 `HexLite_*_x64.zip`，解压即用（绿色包，没有安装器）。
2. 游戏设成**无边框窗口**（独占全屏可能抓不到图）。
3. 首次打开控制台点「更新数据」，约 60 秒；之后按版本走缓存，版本变了会静默热更新。
4. 进对局就开始识别（第一轮选完前始终全速），三选一出现后首屏实测 19~27ms 出推荐。

| 热键 | 作用 |
|---|---|
| `Shift+F7` | 显示 / 隐藏叠加层 |
| `Shift+F8` | 立即识别一次 |
| `Shift+F9` | 隐藏叠加层 10 秒 |

低配机可以在控制台打开「低配机模式」：战斗期兜底轮询 150ms → 300ms，CPU 再省一半；
开局第一轮以及等级节点后的待命窗口仍按 150ms 全速识别，出卡不拖慢。

## 它怎么工作

```text
开局第一轮 / 等级节点后每 150ms；第一轮选完后的战斗待机期每 2.5s 一次安全网
  └─ 读一条 2560×90 横带（纯像素统计，≈2ms CPU）
       ├─ 不像选卡界面 → 整轮跳过
       └─ 像 → 整窗抓屏 → 512² 检测器找卡位 → 裁 3~4 张 400×88
                → 3~4 张一批做一次 PP-OCRv5 推理 → CTC 对目录打分 → 多帧确认 → 排序上屏
                → 全部槽位确认后：同屏用 NCC 比对卡名结构，呼吸光效不再触发重复 OCR
                   （重抽/刷新换了卡会掉出阈值，自然重新识别）

没有检测器模型时走卡名行兜底（更严也更省）：
  抓一条卡名行宽带（2560×149，≈7ms）
    ├─ 只在「3 卡 / 4 卡等距布局上每张卡都有卡名簇」时放行，对不上整轮跳过（战斗画面 0 次 OCR）
    └─ 放行 → 直接从**同一条宽带**里裁 3~4 张卡名（不二次抓屏，框宽按文字簇宽收紧到 200×88）
             → 同尺寸拼一批 OCR → CTC 打分
```

评分只有三步：

```text
base = Hexdata 综合评分（无则用全局胜率换算）
adj  = clamp(本英雄×符文的双重差分 × 500, -15, +15)   # 按 n/(n+16000) 收缩
score = clamp(base + adj, 0, 100)                     # ≥70 推荐 / 55~70 可用 / <55 别选
```

样本不足只展示不打分，避免「三局两胜」的假高分。完整公式与阈值见 [`docs/FEATURES.md`](docs/FEATURES.md#评分公式)。

## 实测

本机 i5-13600KF / 2560×1440，日志里 1484 轮的真实分布：

| 项目 | 结果 |
|---|---|
| 一轮识别（3 张，含检测） | p50 **42ms** / p90 67ms |
| 无检测器兜底一轮（3 张：探针→裁框→批量 OCR→CTC，不含抓屏） | p50 **12.8ms**（4 张 17.0ms）；逐字置信度 1.00 |
| 批量 OCR（3 张 200×88 一批，4 线程） | 11ms（旧版逐张 3×≈15ms ≈ 48ms） |
| 整窗检测器 | 9ms（letterbox 3.4ms） |
| 战斗期待机 CPU（第一轮选完后，2.5s 一次安全网） | **0.16% 整机**（20 核，≈3.2% 单核） |
| 等级节点后全速待命 CPU（150ms 探测，等下一轮卡） | 0.26~0.55% 整机（≈5~11% 单核） |
| 优化前基线（ORT 线程池自旋 + 每 150ms 战斗探测） | ≈5.4% 整机（≈1.1 核） |
| 引擎内存 | 65MB（模型 + onnxruntime） |

## 界面上还有什么

<p align="center"><img src="docs/assets/picker.png" width="620" alt="选人浮层：我方与对手英雄胜率"></p>

- **选人浮层**：我方 5 人 + 替补席 + 对手的胜率与 T 级，替补席按胜率排序。右图是实机效果。
- **出装窗**：对局中右上角一块鼠标穿透的小面板，给当前英雄的五件套路线；**←/→** 在数据里有的全部路线间循环，**↑** 跳到胜率最高那套，**↓** 跳到出场率最高那套（标题右侧右对齐显示当前路线与序号；标题下方一行右对齐写明 `↑胜率 ↓出场 ←→切换`）。

<p align="center"><img src="docs/assets/gear.png" width="300" alt="对局右上角出装窗"></p>

## 目录

```text
HexLite/
├─ src-tauri/src/       Rust 主程序（capture / wgc / ocr / matcher / pipeline / lcu …）
├─ ui/                  控制台与叠加层（纯 HTML/JS，无需 Node）
├─ models/              PP-OCRv5 mobile rec + 字典
├─ docs/                架构与功能细节
└─ build.ps1            一键构建到 dist/HexLite
```

## 更多

- 架构、算法取舍、踩过的坑 → [`docs/DESIGN.md`](docs/DESIGN.md)
- 浮层对齐、选人、出装、数据热更新、自动更新、全部命令行参数 → [`docs/FEATURES.md`](docs/FEATURES.md)

从源码构建需要 Rust stable（MSVC）、VS 2022 C++ 工作负载和 WebView2 Runtime：

```powershell
.\build.ps1            # cargo build --release + 整理 dist\HexLite
.\build.ps1 -Release   # 再打包、签名、生成 latest.json
```

## 数据与合规

数据来自两个公开站点：[ResG](https://resg.top) 的 CDN 统计（符文榜、英雄×符文）与 [Hexdata](https://hexdata.com.cn) 的评分表；按版本缓存、低频访问。

程序只做屏幕截图识别和 Riot 官方开放的 LCU 只读接口：**不注入进程、不读写游戏内存、不模拟点击、不修改游戏文件**。