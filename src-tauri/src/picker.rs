//! 选人助手：把 LCU 的选人会话翻译成「带胜率的英雄列表」，贴在客户端旁边。
//!
//! 设计取舍：
//! - 只做只读展示，不替用户点选、不注入客户端 UI（政策安全）。
//! - 数据全部来自本地 `catalog.json`（ResG 大乱斗梯度榜口径），不额外联网。
//! - 拿不到 LCU 时不是"静默失败"：把原因（多为需要管理员权限）原样告诉前端。

use crate::catalog::Catalog;
use crate::lcu::{self, Lcu};
use serde::Serialize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{Emitter, Manager};

/// 预览期间暂停自动轮询，否则「不在选人阶段」会立刻把窗口藏起来
static PREVIEW_UNTIL: AtomicU64 = AtomicU64::new(0);

/// 浮层宽度 / 初始高度（CSS px）。高度由 picker.js 量测内容后经 picker_fit 命令收紧，
/// 这里只给一个足够大的初值：原来写死 470，5 我方 + 9 替补实测约 600，首帧必被裁。
const PICKER_W_CSS: f64 = 320.0;
/// 迷你档宽度：低分辨率/高 DPI 下可用高度装不下整表时，只留头像 + 胜率（两列）。
/// 320 CSS px 在 1024 宽的屏上要吃掉 31% 的画面，收窄到 152 只剩 15%。
const PICKER_W_MINI: f64 = 152.0;
const PICKER_H_INIT: f64 = 640.0;

/// 当前生效的浮层宽度（CSS px）。picker_fit 切到迷你档后，show_and_place / fit_height
/// 都必须用这个值 —— 否则每 350ms 一轮的轮询会拿 320 把刚切窄的窗口覆盖回去。
fn width_css() -> &'static Mutex<f64> {
    static W: OnceLock<Mutex<f64>> = OnceLock::new();
    W.get_or_init(|| Mutex::new(PICKER_W_CSS))
}

fn current_width() -> f64 {
    *width_css().lock().unwrap()
}

/// 一行展示数据（我方 / 敌方 / 替补席共用）
#[derive(Debug, Clone, Serialize, Default)]
pub struct Row {
    pub champion_id: u64,
    pub name: String,
    pub title: String,
    pub alias: String,
    /// 全服胜率（0~1）
    pub wr: f64,
    pub tier: String,
    pub games: u64,
    /// ally / enemy / bench
    pub side: String,
    /// 队内序号（1~5）
    pub slot: i32,
    pub is_local: bool,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct PickerState {
    pub connected: bool,
    pub phase: String,
    pub mode: String,
    pub error: Option<String>,
    pub admin: bool,
    pub source: String,
    pub rows: Vec<Row>,
    pub updated_at: u64,
    /// 本英雄在替补席里是否还有更高胜率可换
    pub bench_best: Option<u64>,
}

fn state() -> &'static Mutex<PickerState> {
    static S: OnceLock<Mutex<PickerState>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(PickerState::default()))
}

fn conn() -> &'static Mutex<Option<Lcu>> {
    static C: OnceLock<Mutex<Option<Lcu>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

pub fn snapshot() -> PickerState {
    state().lock().map(|s| s.clone()).unwrap_or_default()
}

/// 模式中文名（只覆盖大乱斗相关，其余原样）
fn mode_label(mode: &str) -> String {
    match mode {
        "KIWI" => "大乱斗".into(),
        "ARAM" => "极地大乱斗".into(),
        "CHERRY" => "斗魂竞技场".into(),
        "CLASSIC" => "召唤师峡谷".into(),
        other => other.to_string(),
    }
}

/// 按英雄名构造一行：画面识别只给名字、没有 id
fn row_by_name(cat: &Catalog, name: &str, side: &str, slot: i32) -> Option<Row> {
    let c = cat.champions.iter().find(|c| c.name == name)?;
    let games = crate::hexbox::roster_for(&c.name).map(|r| r.games).unwrap_or(0);
    Some(Row {
        champion_id: c.id,
        name: c.name.clone(),
        title: c.title.clone(),
        alias: c.alias.clone(),
        wr: c.wr,
        tier: c.tier.clone().unwrap_or_default(),
        games,
        side: side.to_string(),
        slot,
        is_local: false,
    })
}

/// 构建一行；目录里查不到就不显示（避免出现空壳行）
fn row_for(cat: &Catalog, id: u64, side: &str, slot: i32, is_local: bool) -> Option<Row> {
    let idx = *cat.champ_by_id.get(&id)?;
    let c = &cat.champions[idx];
    // 场次取竞品名册口径（ResG 目录里没有总场次），拿不到就 0
    let games = crate::hexbox::roster_for(&c.name).map(|r| r.games).unwrap_or(0);
    Some(Row {
        champion_id: id,
        name: c.name.clone(),
        title: c.title.clone(),
        alias: c.alias.clone(),
        wr: c.wr,
        tier: c.tier.clone().unwrap_or_default(),
        games,
        side: side.to_string(),
        slot,
        is_local,
    })
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// 状态变化才写日志（700ms 一轮，不去重会把日志刷爆）
fn log_change(key: &str, msg: &str, warn: bool) {
    static LAST: OnceLock<Mutex<String>> = OnceLock::new();
    let m = LAST.get_or_init(|| Mutex::new(String::new()));
    let Ok(mut g) = m.lock() else { return };
    if *g == key {
        return;
    }
    *g = key.to_string();
    if warn {
        log::warn!("选人助手：{}", msg);
    } else {
        log::info!("选人助手：{}", msg);
    }
}

/// 尝试获取连接；失败时把原因留在 state.error，不再反复重试风暴
fn ensure_conn() -> Result<Lcu, String> {
    let mut guard = conn().lock().unwrap();
    if let Some(l) = guard.as_ref() {
        return Ok(l.clone());
    }
    match lcu::discover() {
        Ok((l, src)) => {
            let out = l.clone();
            if let Ok(mut s) = state().lock() {
                s.source = src;
            }
            *guard = Some(l);
            Ok(out)
        }
        Err(e) => Err(format!("{e}")),
    }
}

fn drop_conn() {
    if let Ok(mut g) = conn().lock() {
        *g = None;
    }
}

/// 一轮轮询：只在选人阶段显示浮层
pub fn tick(app: &tauri::AppHandle) {
    if now_secs() < PREVIEW_UNTIL.load(Ordering::Relaxed) {
        return;
    }
    // 被别的窗口盖住就收窗：标注是置顶的，不收的话会画在别人的窗口上面。
    // 判定带迟滞（连续 2 轮被盖住才收、连续 2 轮没被盖住才再出），避免边缘抖动造成闪烁。
    // 顺带省掉被遮挡期间的截图与识别 —— 那时截到的是别人的窗口，本来也认不出东西。
    if crate::capture::client_occluded_stable() {
        log_change("occluded", "选人客户端被别的窗口盖住，收起全部标注与浮层", false);
        hide(app);
        return;
    }
    let cat = {
        let state = app.state::<crate::Shared>();
        let g = state.catalog.lock().unwrap();
        g.clone()
    };
    let Some(cat) = cat else {
        set_error(app, "尚无英雄数据，请先在控制台点「更新数据」");
        return;
    };

    let lcu = match ensure_conn() {
        Ok(l) => l,
        Err(e) => {
            set_error(app, &e);
            return;
        }
    };

    let (phase, mode) = match lcu.gameflow() {
        Ok(v) => v,
        Err(e) => {
            // 客户端关了/端口换了：断开，下一轮重新发现
            drop_conn();
            log_change(&format!("gf-err:{e}"), &format!("读大厅状态失败（{e}），准备重连"), true);
            set_error(app, &format!("读取大厅状态失败：{e}"));
            return;
        }
    };
    log_change(&format!("phase:{phase}/{mode}"), &format!("阶段 {phase}，模式 {mode}"), false);

    if phase != "ChampSelect" {
        // 离开选人就把 X 热键注销，别让它在对局里吞掉 X
        ensure_x_hotkey(app, false);
        hide(app);
        if let Ok(mut s) = state().lock() {
            s.connected = true;
            s.phase = phase;
            s.mode = mode_label(&mode);
            s.error = None;
            s.rows.clear();
            s.updated_at = now_secs();
        }
        return;
    }

    let cs = match lcu.champ_select() {
        Ok(Some(v)) => v,
        Ok(None) => {
            hide(app);
            return;
        }
        Err(e) => {
            set_error(app, &format!("读取选人会话失败：{e}"));
            return;
        }
    };

    let mut rows: Vec<Row> = Vec::new();
    for (i, p) in cs.my_team.iter().enumerate() {
        let id = if p.champion_id > 0 { p.champion_id } else { p.intent_id };
        if let Some(r) = row_for(&cat, id, "ally", (i + 1) as i32, p.cell == cs.local_cell) {
            rows.push(r);
        }
    }
    // 国服大乱斗里 LCU 有时只同步了 3 个队友的 championId（其余还在同步/换英雄），
    // 而客户端左侧 5 行英雄名在画面上是齐的 —— 用 pipeline 的画面识别结果补齐。
    if rows.iter().filter(|r| r.side == "ally").count() < 5 {
        let already: Vec<String> = rows.iter().filter(|r| r.side == "ally").map(|r| r.name.clone()).collect();
        let extra = {
            let st = app.state::<crate::Shared>();
            let e = st.engine.lock().unwrap();
            e.hero_rows.clone()
        };
        for (idx, name) in extra {
            if rows.iter().filter(|r| r.side == "ally").count() >= 5 {
                break;
            }
            if already.contains(&name) {
                continue;
            }
            if let Some(r) = row_by_name(&cat, &name, "ally", (idx + 1) as i32) {
                rows.push(r);
            }
        }
    }
    for (i, p) in cs.their_team.iter().enumerate() {
        let id = if p.champion_id > 0 { p.champion_id } else { p.intent_id };
        if let Some(r) = row_for(&cat, id, "enemy", (i + 1) as i32, false) {
            rows.push(r);
        }
    }
    let own: Vec<u64> = rows.iter().filter(|r| r.side == "ally").map(|r| r.champion_id).collect();
    let mut bench_rows: Vec<Row> = cs
        .bench
        .iter()
        .filter(|id| !own.contains(id))
        .filter_map(|id| row_for(&cat, *id, "bench", 0, false))
        .collect();
    bench_rows.sort_by(|a, b| b.wr.partial_cmp(&a.wr).unwrap_or(std::cmp::Ordering::Equal));
    let bench_best = bench_rows.first().map(|r| r.champion_id);
    rows.extend(bench_rows);

    if let Ok(mut s) = state().lock() {
        s.connected = true;
        s.phase = phase;
        s.mode = mode_label(&mode);
        s.error = None;
        s.rows = rows;
        s.bench_best = bench_best;
        s.updated_at = now_secs();
    }
    // 选人阶段的会话内容变化才记一条，避免每轮刷屏
    let sig = format!(
        "cs:{}|{}",
        cs.my_team.iter().map(|p| p.champion_id.to_string()).collect::<Vec<_>>().join(","),
        cs.bench.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",")
    );
    let detail = {
        let st = state().lock().map(|s| s.clone()).unwrap_or_default();
        let ally: Vec<String> = st
            .rows
            .iter()
            .filter(|r| r.side == "ally")
            .map(|r| format!("{}({:.1}% {})", r.name, r.wr * 100.0, r.tier))
            .collect();
        let bench: Vec<String> = st
            .rows
            .iter()
            .filter(|r| r.side == "bench")
            .map(|r| format!("{}({:.1}%)", r.name, r.wr * 100.0))
            .collect();
        format!("我方 [{}] 替补 [{}]", ally.join(", "), bench.join(", "))
    };
    log_change(&sig, &format!("浮层显示 · {}", detail), false);

    // 两条通道互相独立：
    //  - 替补席卡下标注（bench_badge，默认开）：所有模式都标，不管侧边放不放得下。
    //    用户就是想在候选英雄头像下方直接读到胜率/T 级，那儿离手最近。
    //  - 侧边浮窗（side_panel，默认关）：整表，老规则「侧边放得下才出」。
    // 默认组合 = 只有卡下标注，不再往客户端旁边挂一整张表。
    let (side_on, bench_on) = app
        .state::<crate::Shared>()
        .settings
        .lock()
        .map(|s| (s.side_panel, s.bench_badge))
        .unwrap_or((true, true));

    // 选人阶段才挂 X 热键（侧边浮窗开着才有意义）。离开选人已在上面的分支注销。
    ensure_x_hotkey(app, side_on);

    let bench_shown = if bench_on && !cs.bench.is_empty() {
        try_show_bench(app, &cs.bench, &cat)
    } else {
        hide_bench(app);
        false
    };

    if !side_on {
        hide_picker(app);
        return;
    }
    let side_ok = app
        .get_webview_window("picker")
        .map(|w| side_room(&w) >= PICKER_W_MINI + 4.0)
        .unwrap_or(false);
    // 侧边放得下就出；放不下时如果卡下标注已经在显示，就不再压客户端；
    // 标注也没成功（界面还没画好）才退回浮窗，免得什么都看不到。
    if side_ok || !bench_shown {
        show_and_place(app);
    } else {
        hide_picker(app);
    }
}

/// 在替补席每张卡下面标「胜率 + T 级」。返回是否真的显示出来了。
/// 定位要截一次客户区顶部，按（客户区 + 替补名单）缓存：名单不变就不重复截。
///
/// 抗闪烁（用户反馈「被别的窗口盖住就闪」）：
///  1) 识别失败时**沿用上一次成功的定位**（`bench_hold`），不立刻清空 —— 被遮挡时
///     截到的是别人的窗口，识别必然失败，原来会 hide → 下轮成功又 show，300ms 一轮
///     就是肉眼可见的闪；
///  2) 窗口位置/内容都没变时不再 SetWindowPos + ShowWindow，只补推一次内容
///     （前端有去重），透明分层少一次重排；
///  3) pipeline 那边也不再抢这个窗口（见 `bench_visible` 的调用点）。
fn try_show_bench(app: &tauri::AppHandle, bench: &[u64], cat: &Catalog) -> bool {
    if bench.is_empty() {
        hide_bench(app);
        return false;
    }
    let Some((cx, cy, cw, ch)) = crate::capture::client_rect() else {
        hide_bench(app);
        return false;
    };
    let rect_key = format!("{cx}|{cy}|{cw}|{ch}");
    // 客户端窗口刚被移动：缓存/兜底里的卡位都属于旧位置，继续画必然错位。
    // 这一轮先清干净并收起，下一轮窗口稳定后重新截屏定位；拖动过程中宁可不标，
    // 也不要把上一位置的胜率贴到新窗口的英雄下面。
    let (moved, settling) = {
        let mut g = last_client_rect().lock().unwrap();
        let now = std::time::Instant::now();
        match g.as_ref() {
            Some((p, _)) if p == &rect_key => (false, now.duration_since(g.as_ref().unwrap().1) < SETTLE),
            Some(_) => {
                *g = Some((rect_key.clone(), now));
                (true, false)
            }
            None => {
                *g = Some((rect_key.clone(), now));
                (false, true)
            }
        }
    };
    if moved {
        if let Ok(mut c) = bench_cache().lock() {
            *c = None;
        }
        if let Ok(mut f) = bench_fail().lock() {
            *f = None;
        }
        if let Ok(mut h) = bench_hold().lock() {
            *h = None;
        }
        if let Ok(mut h) = hero_hold().lock() {
            *h = None;
        }
        if let Ok(mut p) = bench_pending().lock() {
            *p = None;
        }
        log_change("bench-moved", "客户端窗口移动，标注已收起并重新定位", false);
        hide_bench(app);
        return false;
    }
    // 窗口还在抖（拖动没停）：先别截，截到的可能是半新半旧的一帧。
    if settling {
        return false;
    }
    let sig = format!(
        "{}|{}",
        rect_key,
        bench.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(",")
    );
    let cached = {
        let g = bench_cache().lock().unwrap();
        g.as_ref().filter(|c| c.0 == sig).map(|c| (c.1.clone(), c.2))
    };
    // 同一个签名刚失败过就等 3 秒再截：某些客户端布局可能一直识别不出来，
    // 别每 700ms 白截一张客户区顶部（两成屏幕 × 每秒 1.4 次）
    let mut blocked = false;
    if cached.is_none() {
        let g = bench_fail().lock().unwrap();
        if let Some((fsig, at)) = g.as_ref() {
            if fsig == &sig && now_secs().saturating_sub(*at) < 3 {
                blocked = true;
            }
        }
    }
    // 定位结果要过两道关才认：
    //  1) 截图期间窗口不能再动（读 rect → 截屏之间有几十毫秒，拖动时必然踩中）；
    //  2) 连续两次定位结果完全一致 —— 窗口刚停下时合成器可能还端着旧帧，
    //     单帧认下就会把错位写进缓存，而缓存是按 rect_key 索引的，
    //     一错就错到下次移动/换人（用户说的「稍微移动一下就一直错位」）。
    let mut raced = false;
    let mut pending_only = false;
    let hit = if blocked {
        None
    } else {
        match cached {
            Some(v) => Some(v),
            None => match crate::bench::locate(cx, cy, cw, ch, bench.len()) {
                Some((cards, band)) => {
                    let now_key = crate::capture::client_rect().map(|(x, y, w, h)| format!("{x}|{y}|{w}|{h}"));
                    if now_key.as_deref() != Some(rect_key.as_str()) {
                        raced = true;
                        None
                    } else {
                        let mut p = bench_pending().lock().unwrap();
                        let agree = p
                            .as_ref()
                            .map(|(s, c, b)| s == &sig && c == &cards && *b == band)
                            .unwrap_or(false);
                        if agree {
                            *p = None;
                            if let Ok(mut g) = bench_cache().lock() {
                                *g = Some((sig.clone(), cards.clone(), band));
                            }
                            Some((cards, band))
                        } else {
                            *p = Some((sig.clone(), cards.clone(), band));
                            pending_only = true;
                            None
                        }
                    }
                }
                None => None,
            },
        }
    };
    if raced {
        log_change("bench-race", "截图期间客户端窗口移动，本轮定位作废（不写缓存）", false);
        hide_bench(app);
        return false;
    }
    if pending_only {
        // 还不确定：既不画也不写失败闸门，下一轮再截一次对一下。
        // 刻意不 hide —— 现在屏上的标注可能还是对的，收一下反而闪。
        log_change("bench-pending", "替补席定位待二次确认", false);
        return false;
    }
    match hit {
        Some((cards, band)) => {
            if let Ok(mut g) = bench_fail().lock() {
                *g = None;
            }
            if let Ok(mut g) = bench_hold().lock() {
                *g = Some(Hold {
                    rect: rect_key.clone(),
                    ids: bench.to_vec(),
                    cards: cards.clone(),
                    band,
                    at: now_secs(),
                });
            }
            // 卡片下方到客户区底部还有多少空间：够就放卡下面，不够才压在卡片下沿
            let space_below = (cy + ch) - (band.1 + band.3);
            show_bench(app, &cards, band, bench, cat, space_below);
            true
        }
        None => {
            // 被别的窗口盖住 / 界面还没画好：沿用上一次的定位和名单，标注原地不动。
            // 名单必须和几何配套 —— **但只有名单没变才能沿用**：有人换了英雄之后
            // 卡位上已经是新头像，再画旧名单就是把胜率贴到错的英雄下面
            // （用户说的「胜率对不上英雄头像」）。名单变了就宁可本轮不标，等重新定位。
            let held = {
                let g = bench_hold().lock().unwrap();
                g.as_ref()
                    .filter(|h| {
                        h.rect == rect_key
                            && h.ids == bench
                            && now_secs().saturating_sub(h.at) < HOLD_SECS
                    })
                    .map(|h| (h.ids.clone(), h.cards.clone(), h.band))
            };
            if let Some((ids, cards, band)) = held {
                log_change("bench-hold", "替补席暂时识别不到（被遮挡/界面未就绪），沿用上次定位", false);
                let space_below = (cy + ch) - (band.1 + band.3);
                show_bench(app, &cards, band, &ids, cat, space_below);
                return true;
            }
            // 界面还没画好 / 换了布局 / 名单变了：这一轮先不标，3 秒后重试；缓存里不存失败结果
            log_change("bench-miss", "替补席识别失败或名单已变，本轮不标", false);
            if !blocked {
                if let Ok(mut g) = bench_fail().lock() {
                    *g = Some((sig, now_secs()));
                }
            }
            hide_bench(app);
            false
        }
    }
}

/// 识别失败后最多沿用多久（秒）。客户端被长时间遮挡时标注保持不动，
/// 遮挡一撤、3 秒内就会重新定位到最新的卡位。
const HOLD_SECS: u64 = 120;

/// 最近一次成功定位的结果（几何 + 当时的替补名单），识别失败时兜底用。
struct Hold {
    rect: String,
    ids: Vec<u64>,
    cards: Vec<crate::bench::Card>,
    band: (i32, i32, i32, i32),
    at: u64,
}

fn bench_hold() -> &'static Mutex<Option<Hold>> {
    static H: OnceLock<Mutex<Option<Hold>>> = OnceLock::new();
    H.get_or_init(|| Mutex::new(None))
}

/// 标注窗口当前的几何（物理像素）。位置没变就不重复 SetWindowPos/ShowWindow。
fn bench_geom() -> &'static Mutex<Option<(i32, i32, i32, i32)>> {
    static G: OnceLock<Mutex<Option<(i32, i32, i32, i32)>>> = OnceLock::new();
    G.get_or_init(|| Mutex::new(None))
}

/// 最后一次推给 overlay 的队友标签 payload（用来判断要不要重排窗口）
static LAST_HERO: OnceLock<Mutex<Option<serde_json::Value>>> = OnceLock::new();

/// 上一次 OCR 到的队友行（行号, 名字）+ 时间。OCR 会因为动画/遮挡时有时无，
/// 直接跟着它显隐就是闪；沿用一小会儿，等真的换了英雄再更新。
fn hero_hold() -> &'static Mutex<Option<(Vec<(usize, String)>, u64)>> {
    static H: OnceLock<Mutex<Option<(Vec<(usize, String)>, u64)>>> = OnceLock::new();
    H.get_or_init(|| Mutex::new(None))
}

/// 选人界面左侧的队友英雄标签：pipeline 的 OCR 只给（行号, 名字），
/// 这里查目录补上胜率/T 级，并算出标签区在屏幕上的矩形（和
/// `pipeline::show_hero_at` 用同一套公式：ox+312s, oy+100s, 300s × 400s）。
/// 返回（行 JSON, 矩形(物理像素), game scale）。
fn hero_layer(
    app: &tauri::AppHandle,
    cat: &Catalog,
) -> Option<(Vec<serde_json::Value>, (i32, i32, i32, i32), f64)> {
    let (ox, oy, s) = crate::capture::client_ui_frame()?;
    let (ox, oy) = (ox.round() as i32, oy.round() as i32);
    let rect = (
        ox + (312.0 * s).round() as i32,
        oy + (100.0 * s).round() as i32,
        (300.0 * s).round() as i32,
        (400.0 * s).round() as i32,
    );
    let now = now_secs();
    // 左侧 5 行的英雄**以 LCU 的我方名单为准**（cell 顺序 = 画面上从上到下），
    // OCR 只在 LCU 一个名字都没给时才顶上。
    //
    // 之前完全依赖 OCR（engine.hero_rows），两个问题：
    //  1) OCR 常只认出 4 行（日志一直是 `hero render 4 行`），第 5 行永远没有标签；
    //  2) 有人换英雄后 OCR 一时读不到 → hero_hold 沿用旧名字最长 120 秒，
    //     新头像旁边贴的是**旧英雄**的胜率 —— 用户说的「胜率对不上英雄头像」。
    //
    // 行的竖直位置按「人数居中」排：客户端把队伍列表**整体居中**显示，
    // 5 人时第一行名字在 720p 的 y=126，只有 1 人（训练模式）时这一行落在
    // 列表正中（y≈286）。之前写死「第 idx 行从顶部数」，1 人时标签跑到第一格，
    // 离那一行 160px —— 就是「单个英雄时默认胜率跑到第一格」。
    // 位置用「在名单里的序号」而不是 cell 的 slot 号：人不满 5 个时 slot 号可能
    // 不是 0,1,2… 连排，序号永远连排。
    let (lcu_rows, ally_n): (Vec<(usize, String)>, usize) = state()
        .lock()
        .map(|s| {
            let mut ally: Vec<(i32, String)> = s
                .rows
                .iter()
                .filter(|r| r.side == "ally")
                .map(|r| (r.slot, r.name.clone()))
                .collect();
            ally.sort_by_key(|(slot, _)| *slot);
            let n = ally.len();
            let rows = ally.into_iter().enumerate().map(|(pos, (_, name))| (pos, name)).collect();
            (rows, n)
        })
        .unwrap_or_default();
    let mut rows = lcu_rows;
    let mut n_rows = ally_n.max(1);
    if rows.is_empty() {
        let mut ocr_rows = {
            let st = app.state::<crate::Shared>();
            let e = st.engine.lock().unwrap();
            e.hero_rows.clone()
        };
        // 同一个英雄只留一份：OCR 的行号偶尔会偏，重复的名字贴到两行上
        let mut seen: Vec<String> = Vec::new();
        ocr_rows.retain(|(_, name)| {
            if seen.iter().any(|n| n == name) {
                false
            } else {
                seen.push(name.clone());
                true
            }
        });
        ocr_rows.sort_by_key(|(i, _)| *i);
        if !ocr_rows.is_empty() {
            // OCR 是按 5 行固定位置读的，只在人满 5 个时行号才有意义
            n_rows = 5;
            rows = ocr_rows;
        }
    }
    if rows.is_empty() {
        // LCU 和 OCR 都没给：沿用上一次（最多 HOLD_SECS），避免动画期闪一下
        let g = hero_hold().lock().unwrap();
        match g.as_ref() {
            Some((r, at)) if now.saturating_sub(*at) < HOLD_SECS => rows = r.clone(),
            _ => return None,
        }
    } else if let Ok(mut g) = hero_hold().lock() {
        *g = Some((rows.clone(), now));
    }
    rows.sort_by_key(|(i, _)| *i);
    let items: Vec<serde_json::Value> = rows
        .iter()
        .filter_map(|(idx, name)| {
            let c = cat.champions.iter().find(|c| &c.name == name)?;
            Some(serde_json::json!({
                "idx": idx,
                // 序号 + 总人数：前端按 (186 + (序号 - (人数-1)/2) × 80) 算竖直位置
                "pos": idx,
                "n": n_rows,
                "name": c.name,
                "wr": c.wr,
                "tier": c.tier.clone().unwrap_or_default(),
            }))
        })
        .collect();
    if items.is_empty() {
        return None;
    }
    Some((items, rect, s))
}

/// 识别失败缓存：(签名, 失败时间)。同一签名 3 秒内不再截图重试。
fn bench_fail() -> &'static Mutex<Option<(String, u64)>> {
    static F: OnceLock<Mutex<Option<(String, u64)>>> = OnceLock::new();
    F.get_or_init(|| Mutex::new(None))
}

/// 上一次看到的客户端客户区矩形签名 + 变成这个矩形的时间。
/// 窗口一移动，旧卡位/旧兜底坐标全部作废；刚停下的一小段时间内也别截（还在抖）。
fn last_client_rect() -> &'static Mutex<Option<(String, std::time::Instant)>> {
    static R: OnceLock<Mutex<Option<(String, std::time::Instant)>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(None))
}

/// 窗口矩形稳定多久才允许截屏定位（毫秒）。
const SETTLE: std::time::Duration = std::time::Duration::from_millis(250);

/// 上一次定位出来、还没被第二次确认的结果（签名, 卡矩形, 带）。
/// 两次完全一致才写进 `bench_cache`。
fn bench_pending() -> &'static Mutex<Option<(String, Vec<crate::bench::Card>, (i32, i32, i32, i32))>> {
    static P: OnceLock<Mutex<Option<(String, Vec<crate::bench::Card>, (i32, i32, i32, i32))>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(None))
}

/// 替补席定位缓存：(签名, 卡矩形, 整排带)
fn bench_cache() -> &'static Mutex<Option<(String, Vec<crate::bench::Card>, (i32, i32, i32, i32))>> {
    static C: OnceLock<Mutex<Option<(String, Vec<crate::bench::Card>, (i32, i32, i32, i32))>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

fn set_error(app: &tauri::AppHandle, msg: &str) {
    let admin = lcu::is_admin();
    log_change(&format!("err:{admin}:{msg}"), msg, true);
    if let Ok(mut s) = state().lock() {
        s.connected = false;
        s.error = Some(msg.to_string());
        s.admin = admin;
        s.updated_at = now_secs();
    }
    hide(app);
}

fn hide(app: &tauri::AppHandle) {
    hide_picker(app);
    hide_bench(app);
}

/// 侧边浮窗（整表）：side_panel 关着时一直是隐藏状态
fn hide_picker(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("picker") {
        if w.is_visible().unwrap_or(false) {
            let _ = w.hide();
        }
    }
}

/// 最后一次推给 overlay 的标注 payload（窗口重建后可以补推一次）
static LAST_BENCH: OnceLock<Mutex<Option<serde_json::Value>>> = OnceLock::new();

/// 屏幕自检只做一次（每轮抓屏代价太大）
static BENCH_SELFTEST: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// X 热键当前是否已注册（只在选人阶段注册，离开就注销 —— 否则全局吞掉
/// 游戏里的 X 键，对局中按 X 会失效）
static X_HOTKEY_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 按 X 收起侧边浮窗：把 `side_panel` 真正置 false 并落盘 —— 控制台的开关
/// 会同步显示成「关」，玩家在那儿打开就能恢复。不做内存态的「静默」，
/// 免得界面显示开着、实际不显示，看起来像坏了。
pub fn mute_side(app: &tauri::AppHandle) {
    if let Ok(mut s) = app.state::<crate::Shared>().settings.lock() {
        s.side_panel = false;
        if let Err(e) = s.save() {
            log::warn!("按 X 收起侧边浮窗时保存设置失败: {e}");
        }
    }
    hide_picker(app);
    // 让控制台把开关同步成「关」，别让它显示着「开」却什么都没有
    let _ = app.emit_to("main", "settings-changed", ());
    log::info!("侧边浮窗已按 X 收起（控制台「选人侧边浮窗」打开即恢复）");
}

/// 只在选人阶段注册 X 热键：RegisterHotKey 会全局吞掉这个键，对局中按 X 就没了。
/// 已经是目标状态时直接返回，所以每 300ms 调用一次也没有额外开销。
fn ensure_x_hotkey(app: &tauri::AppHandle, on: bool) {
    use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Shortcut};
    if on == X_HOTKEY_ON.load(std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let sc = Shortcut::new(None, Code::KeyX);
    if on {
        match app.global_shortcut().register(sc) {
            Ok(_) => {
                X_HOTKEY_ON.store(true, std::sync::atomic::Ordering::SeqCst);
                log::info!("已注册 X 热键：选人期按下收起侧边浮窗");
            }
            Err(e) => log::warn!("X 热键注册失败（可能被其他程序占用）: {e}"),
        }
    } else {
        let _ = app.global_shortcut().unregister(sc);
        X_HOTKEY_ON.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

/// 替补席标注此刻是否在屏（overlay 窗口正被它占用）。
/// pipeline 的选人界面分支收窗前要问一句：overlay 是共用的，整窗 clear/hide 会把标注一起抹掉。
pub fn bench_visible(app: &tauri::AppHandle) -> bool {
    let on = app
        .state::<crate::Shared>()
        .settings
        .lock()
        .map(|s| s.bench_badge)
        .unwrap_or(false);
    on && LAST_BENCH
        .get_or_init(|| Mutex::new(None))
        .lock()
        .map(|g| g.is_some())
        .unwrap_or(false)
}

/// 游戏阶段强清选人标注的残留状态。
/// 进游戏后 picker 若还在 ChampSelect 的最后一轮（LCU 阶段切换有延迟），LAST_BENCH
/// 会留着 → `bench_visible()` 为真 → pipeline 收窗那句 `!bench_visible` 被挡住，
/// 选完海克斯的推荐卡就一直挂在屏幕上。这里只清缓存状态、不动窗口（hide 由调用方做）。
pub fn clear_stale_bench(app: &tauri::AppHandle) {
    if let Ok(mut g) = LAST_BENCH.get_or_init(|| Mutex::new(None)).lock() {
        *g = None;
    }
    if let Ok(mut g) = bench_geom().lock() {
        *g = None;
    }
    if let Ok(mut g) = LAST_HERO.get_or_init(|| Mutex::new(None)).lock() {
        *g = None;
    }
    if let Ok(mut g) = hero_hold().lock() {
        *g = None;
    }
    let _ = app.emit_to("overlay", "bench-clear", ());
    let _ = app.emit_to("overlay", "hero-picks", serde_json::json!({
        "scale": 1.0, "rows": [], "ox": 0, "oy": 0,
    }));
}

/// 替补席标注：收起时只清内容，**不动窗口本身** —— overlay 是战斗浮层共用的，
/// 贸然 hide 会把刚上屏的推荐浮层关掉。
fn hide_bench(app: &tauri::AppHandle) {
    let _ = app.emit_to("overlay", "bench-clear", ());
    // bench-clear 只清替补席那一层；左侧队友胜利/等级是另一条 hero-picks 通道，
    // 不推空内容就一直留在屏幕上（表现为「收窗了但胜率还露着」）。
    let _ = app.emit_to("overlay", "hero-picks", serde_json::json!({
        "scale": 1.0, "rows": [], "ox": 0, "oy": 0,
    }));
    if let Ok(mut g) = LAST_BENCH.get_or_init(|| Mutex::new(None)).lock() {
        *g = None;
    }
    // 几何也作废：下次显示必须重新摆窗口（期间 overlay 可能被挪去干别的了）
    if let Ok(mut g) = bench_geom().lock() {
        *g = None;
    }
    // 队友标签也交回 pipeline（它会自己 show_hero_at + emit hero-picks）
    if let Ok(mut g) = LAST_HERO.get_or_init(|| Mutex::new(None)).lock() {
        *g = None;
    }
    if let Ok(mut g) = hero_hold().lock() {
        *g = None;
    }
}

/// 在替补席每张卡下面标「胜率 + T 级」。
/// 卡片位置来自 bench::locate() 的运行时识别（不写死坐标），坐标换算成 CSS px 后
/// 交给前端绝对定位；窗口就是「整排卡 + 卡下余量」。
///
/// 为什么画在 overlay 窗口里，而不是另开一个 "bench" 小窗：
/// 实测那个独立透明小窗在 WebView2 下 show() 返回成功、DOM 也渲染了（日志
/// bench render n=2），屏幕上却一片空 —— 外部探测它的 WS_VISIBLE 被反复清掉，
/// PrintWindow 抓出来全 0 像素。overlay 是战斗浮层一直在用的窗口，显示与绘制
/// 已被验证可靠，标注直接搭它，绕开整类「新窗口不可见」的坑。
fn show_bench(
    app: &tauri::AppHandle,
    cards: &[crate::bench::Card],
    band: (i32, i32, i32, i32),
    ids: &[u64],
    cat: &Catalog,
    space_below: i32,
) {
    let Some(win) = app.get_webview_window("overlay") else { return };
    let dpr = win.scale_factor().unwrap_or(1.0).clamp(0.5, 4.0);
    let (bx, by, bw, bh) = band;
    // 标注一律放在卡片**下面**（用户要的就是「替补席下面标」）：替补席在客户区顶部，
    // 卡下面是英雄原画区，空间富余。标注高度跟着卡片走（卡大的屏字号也能大），
    // 下限 24 够放两行，上限 46 免得 2K 上离头像太远显得脱节。
    let label_h = ((bh as f64 * 0.90) as i32).clamp(24, 46);
    let below_px = if space_below >= 18 {
        (space_below - 2).min(label_h)
    } else {
        0
    };
    let extra_css = (below_px as f64 / dpr).round();
    // 队友英雄标签（左侧 5 行）也画在这个窗口里：窗口取「替补席带 ∪ 标签区」的并集，
    // 两个图层各按窗口相对坐标定位。以前两者抢同一个窗口（互相 clear + 互相挪位置）
    // 既是闪烁的来源，也让队友标签时有时无。
    let hero = hero_layer(app, cat);
    let mut wx = bx;
    let mut wy = by;
    let mut ww = bw;
    let mut wh = bh + below_px;
    if let Some((_, (hx, hy, hw, hh), _)) = &hero {
        let x1 = (wx + ww).max(hx + hw);
        let y1 = (wy + wh).max(hy + hh);
        wx = wx.min(*hx);
        wy = wy.min(*hy);
        ww = x1 - wx;
        wh = y1 - wy;
    }
    let items: Vec<serde_json::Value> = cards
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let (wr, tier) = ids
                .get(i)
                .and_then(|id| cat.champ_by_id.get(id))
                .map(|&idx| {
                    let ch = &cat.champions[idx];
                    (ch.wr, ch.tier.clone().unwrap_or_default())
                })
                .unwrap_or((0.0, String::new()));
            // 关键：cards 里是**客户区绝对坐标**（x=402 这种），而窗口左上角已经
            // 摆到整排的起点 (bx,by) 上了。传给页面必须换成「相对窗口」的坐标，
            // 否则标签会被画到窗口外 x=403 处，被 overflow:hidden 整块裁掉 ——
            // 表现就是「窗口 visible、DOM 有标签、屏幕上什么都没有」。
            serde_json::json!({
                "x": ((c.x - wx) as f64 / dpr).round(),
                "y": ((c.y - wy) as f64 / dpr).round(),
                "w": (c.w as f64 / dpr).round(),
                "h": (c.h as f64 / dpr).round(),
                "slot": (c.slot as f64 / dpr).round(),
                "wr": wr,
                "tier": tier,
            })
        })
        .collect();
    // 窗口尺寸用物理像素；页面里是 CSS px，二者差一个 dpr（上面已经换算过）。
    // 保底 220x140：窗口只有 53x93 这种极小尺寸时，透明分层的提交在部分
    // 显卡驱动/DWM 路径下不稳定（实测出现过「窗口 visible、DOM 有内容、
    // 屏幕上什么都没有」）。多出来的部分全透明，不影响落点（标签按左上角定位）。
    let win_w = ww.max((220.0 * dpr) as i32);
    let win_h = wh.max((140.0 * dpr) as i32);
    let payload = serde_json::json!({
        "cards": items,
        "below": extra_css,
        "bandH": (bh as f64 / dpr).round(),
    });
    // 队友标签单独一条事件：行内容 + 标签区在窗口里的原点偏移（CSS px）
    let hero_payload = match &hero {
        Some((rows, (hx, hy, _hw, _hh), s)) => serde_json::json!({
            "scale": s,
            "rows": rows,
            "ox": ((hx - wx) as f64 / dpr).round(),
            "oy": ((hy - wy) as f64 / dpr).round(),
        }),
        None => serde_json::json!({ "scale": 1.0, "rows": [], "ox": 0, "oy": 0 }),
    };
    let geom = (wx, wy, win_w, win_h);
    // 位置和内容都没变、窗口也还可见 → 只补推一次内容，**不动窗口**。
    // 300ms 一轮的 set_size + set_position + ShowWindow + SetWindowPos 会让透明分层
    // 重排一次，本身就是闪源；被别的窗口盖住时更糟：pipeline 的收窗逻辑 hide 一次、
    // 这里又 show 一次，两个循环互相抢同一个 overlay 窗口 = 肉眼可见的闪烁。
    let unchanged = {
        let g = bench_geom().lock().unwrap();
        let last = LAST_BENCH.get_or_init(|| Mutex::new(None)).lock().unwrap();
        let lh = LAST_HERO.get_or_init(|| Mutex::new(None)).lock().unwrap();
        *g == Some(geom) && last.as_ref() == Some(&payload) && lh.as_ref() == Some(&hero_payload)
    };
    if unchanged && win.is_visible().unwrap_or(false) {
        // 前端按签名去重，这里重复推只是为了兜住「内容被 pipeline 清掉」的情况
        let _ = app.emit_to("overlay", "bench-labels", payload);
        let _ = app.emit_to("overlay", "hero-picks", hero_payload);
        return;
    }
    if let Ok(mut g) = LAST_BENCH.get_or_init(|| Mutex::new(None)).lock() {
        *g = Some(payload.clone());
    }
    if let Ok(mut g) = LAST_HERO.get_or_init(|| Mutex::new(None)).lock() {
        *g = Some(hero_payload.clone());
    }
    if let Ok(mut g) = bench_geom().lock() {
        *g = Some(geom);
    }
    // 自检：显示前先抓一帧同一块区域当基线，显示后再抓一帧做逐像素差。
    // 只比「亮像素多不多」会被游戏画面本身骗过去（亮的地方本来就有亮像素），
    // 差帧才说明「这块屏幕的内容真的被我们改了」。
    let selftest = !BENCH_SELFTEST.swap(true, std::sync::atomic::Ordering::SeqCst);
    let before = if selftest {
        crate::capture::capture_rect_gdi(wx, wy, win_w.min(600), win_h.min(300)).ok()
    } else {
        None
    };
    let _ = win.set_size(tauri::PhysicalSize::new(win_w as u32, win_h as u32));
    let _ = win.set_position(tauri::PhysicalPosition::new(wx, wy));
    // 窗口现在覆盖「替补席 + 左侧标签区」，面积比原来大得多：必须确认鼠标穿透和置顶
    // 还开着，否则这块透明区域会吃掉客户端里的点击（创建时设过，但别的路径会改）
    let _ = win.set_ignore_cursor_events(true);
    let _ = win.set_always_on_top(true);
    let was_visible = win.is_visible().unwrap_or(false);
    // 先让窗口在正确位置可见，再推内容：overlay 页面长期存活，事件不会丢，
    // 但先 show 能保证这一帧的窗口尺寸已经是替补席的，标签落点不会被裁。
    if !was_visible {
        if let Err(e) = win.show() {
            log::warn!("bench 显示失败: {e}");
        }
    }
    // Win32 硬兜底：Tauri 的 show() 只改窗口样式，如果这一帧被系统的透明分层
    // 路径吃掉（实测出现过 visible=true 但屏幕上没有），再走一遍
    // ShowWindow + SetWindowPos(HWND_TOPMOST, SWP_SHOWWINDOW)：前者保证 WS_VISIBLE
    // 真的置位，后者把它重排到置顶层最上面，压过客户端画面。
    let mut win32_ok = false;
    if let Ok(h) = win.hwnd() {
        use windows::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, ShowWindow, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
            SWP_SHOWWINDOW, SW_SHOWNOACTIVATE,
        };
        // tauri 与项目用的是不同版本的 windows crate，HWND 类型不通用，拿裸指针包一层
        let h = windows::Win32::Foundation::HWND(h.0 as *mut core::ffi::c_void);
        unsafe {
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            win32_ok = SetWindowPos(
                h,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )
            .is_ok();
        }
    }
    let _ = app.emit_to("overlay", "bench-labels", payload);
    let _ = app.emit_to("overlay", "hero-picks", hero_payload);
    log::info!(
        "bench show pos=({wx},{wy}) band={}x{} win={}x{} below={} cards={} hero={} dpr={} vis={}->{} win32={}",
        bw,
        bh,
        win_w,
        win_h,
        below_px,
        items.len(),
        hero.as_ref().map(|h| h.0.len()).unwrap_or(0),
        dpr,
        was_visible,
        win.is_visible().unwrap_or(false),
        win32_ok
    );

    // ---- 自检：显示前后差帧，确认这块屏幕的内容真的被我们改过 ----
    if let Some(b0) = before {
        std::thread::sleep(std::time::Duration::from_millis(150));
        match crate::capture::capture_rect_gdi(wx, wy, win_w.min(600), win_h.min(300)) {
            Ok(a) => {
                let n = (b0.data.len() / 3).min(a.data.len() / 3);
                let mut diff = 0u32;
                for i in 0..n {
                    let d = (b0.data[i * 3] as i32 - a.data[i * 3] as i32).abs()
                        + (b0.data[i * 3 + 1] as i32 - a.data[i * 3 + 1] as i32).abs()
                        + (b0.data[i * 3 + 2] as i32 - a.data[i * 3 + 2] as i32).abs();
                    if d > 24 {
                        diff += 1;
                    }
                }
                let pctv = if n > 0 { diff as f64 / n as f64 * 100.0 } else { 0.0 };
                log::info!(
                    "bench 自检 显示前后差异像素 {}/{} ({:.2}%) {}",
                    diff,
                    n,
                    pctv,
                    if diff > 300 {
                        "→ 画面上屏了"
                    } else {
                        "→ 画面没变（窗口没上屏 / 标签不在窗口内）"
                    }
                );
            }
            Err(e) => log::warn!("bench 自检 抓屏失败: {:#}", e),
        }
    }
}

/// 贴客户端窗口右侧（右边放不下就退回左侧），竖直居上。
/// 尺寸交给 picker_fit 命令按内容量测后收紧 —— 700ms 一轮的轮询如果
/// 在这里再 set_size，会把页面算好的高度覆盖回去，又变回裁切。
///
/// 三种落点，优先级固定（右 → 左 → 压边）：
///   1) 右边空位够放：贴右侧 10px 处（不够 10px 就贴屏幕右缘，但仍留 4px 不碰屏边）；
///   2) 右边不够、左边够：贴左侧；
///   3) 两边都不够（客户端全屏）：只能压在一侧 —— 全屏时物理上不存在「侧边」。
/// 宽度由 fit_height 决定：320 放不进侧边、152 放得进时会先切迷你档再来贴边，
/// 所以 1366×768 笔记本 + 窗口化客户端这种场景不会盖住客户端。
fn show_and_place(app: &tauri::AppHandle) {
    let Some(w) = app.get_webview_window("picker") else {
        return;
    };
    let dpr = w.scale_factor().unwrap_or(1.0).clamp(0.5, 4.0);
    let ww = (current_width() * dpr).round() as i32;
    let (mut x, mut y) = (40, 120);
    if let Some((cx, cy, cw, _ch)) = crate::capture::client_rect() {
        let (sw, _sh) = crate::capture::screen_size();
        let gap_r = sw - (cx + cw);
        let gap_l = cx;
        if gap_r >= ww + 4 {
            x = cx + cw + 10;
            if x + ww > sw {
                x = sw - ww - 4;
            }
        } else if gap_l >= ww + 4 {
            x = cx - ww - 10;
            if x < 0 {
                x = 4;
            }
        } else {
            x = (sw - ww - 8).max(0);
        }
        y = cy + 64;
    }
    let _ = w.set_position(tauri::PhysicalPosition::new(x, y));
    if !w.is_visible().unwrap_or(false) {
        let _ = w.show();
    }
}

/// 客户端两侧能腾出的最大宽度（CSS px，已扣掉 4px 屏边余量）。
/// 客户端全屏或拿不到客户区时返回 0 —— 也就是「没有侧边可用」。
fn side_room(w: &tauri::WebviewWindow) -> f64 {
    let dpr = w.scale_factor().unwrap_or(1.0).clamp(0.5, 4.0);
    let Some((cx, _cy, cw, _ch)) = crate::capture::client_rect() else {
        return 0.0;
    };
    let (sw, _sh) = crate::capture::screen_size();
    let room_phys = (sw - (cx + cw)).max(cx) - 4;
    (room_phys.max(0) as f64) / dpr
}

/// 选人浮层按内容实测高度自适配：页面布局完成后把需要的高度报过来，
/// 这里换算成物理像素 set_size。装不下时按两档降级：
///   1) compact：压缩行距/字号（320 宽不变），先保住「名字 + 胜率」；
///   2) mini：仍装不下（低分辨率 + 高 DPI，或双方 10 人 + 9 替补）就只留
///      头像 + 胜率，两列排，宽度收到 152 —— 内容高度砍掉一半还多。
/// 宽度由 Rust 决定并记住（current_width），前端只按返回值重排。
/// 与 gear_fit 同一套路，只依赖 invoke，不依赖 window.__TAURI__.webviewWindow / dpi。
pub fn fit_height(
    app: &tauri::AppHandle,
    need: f64,
    compact: bool,
    mini: bool,
    width: f64,
) -> serde_json::Value {
    let Some(w) = app.get_webview_window("picker") else {
        return serde_json::json!({ "compact": false, "mini": false, "h": need, "max": need, "w": width });
    };
    let dpr = w.scale_factor().unwrap_or(1.0).clamp(0.5, 4.0);
    let (_, sh) = crate::capture::screen_size();
    let y = w.outer_position().map(|p| p.y as f64).unwrap_or(0.0);
    // outer_position / screen_size 都是物理像素，换回 CSS px，底部留 12px 余量
    let max_h = ((sh as f64 - y) / dpr - 12.0).max(200.0);
    // 切迷你档的三种情形：
    //  1) 屏太矮（可用高度 < 520 CSS px）：1024×576@100% 只有 500，整表压到紧凑档
    //     剩 6px 余量、任何一行多出来就被裁 —— 直接上迷你档，别先闪一帧被裁的紧凑排版；
    //  2) 紧凑排版试过仍装不下（留 2px 容差）；
    //  3) 客户端侧边放不下 320、但放得下 152：切窄档去贴边，别糊在客户端上。
    // 1366×768@125%（可用 532）装得下紧凑档 494，就不降级，名字照样显示。
    const MINI_MAX_H: f64 = 520.0;
    let room = side_room(&w);
    let small_screen = max_h < MINI_MAX_H && need > 300.0;
    let too_wide_for_side = room > 0.0 && room < PICKER_W_CSS + 4.0 && room >= PICKER_W_MINI + 4.0;
    let need_mini = !mini && (small_screen || (compact && need > max_h - 2.0) || too_wide_for_side);
    let need_compact = !need_mini && need > max_h && !compact;
    // 首次切迷你档时页面还没收到新宽度（它上报的是当前宽度），所以这一轮直接给
    // PICKER_W_MINI；之后用页面传上来的宽度做钳制，别把宽度越改越乱
    let want_w = if need_mini {
        PICKER_W_MINI
    } else if mini {
        width.clamp(120.0, PICKER_W_CSS)
    } else {
        PICKER_W_CSS
    };
    // 切档这一轮不要把高度钳到 max_h 之外：下一帧前端会用新排版重新量一次
    let h = if need_mini { need } else { need.min(max_h).max(200.0) };
    let _ = w.set_size(tauri::PhysicalSize::new(
        (want_w * dpr).round() as u32,
        (h * dpr).round() as u32,
    ));
    if let Ok(mut g) = width_css().lock() {
        *g = want_w;
    }
    serde_json::json!({ "compact": need_compact, "mini": need_mini, "h": h, "max": max_h, "w": want_w })
}

/// 浮层窗口：透明、置顶、不拦鼠标（只用来"看"，不影响点选）
pub fn create_picker(app: &tauri::AppHandle) -> tauri::Result<()> {
    use tauri::{WebviewUrl, WebviewWindowBuilder};
    let win = WebviewWindowBuilder::new(app, "picker", WebviewUrl::App("picker.html".into()))
        .title("HexLite Picker")
        .inner_size(PICKER_W_CSS, PICKER_H_INIT)
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .visible(false)
        .shadow(false)
        .build()?;
    win.set_ignore_cursor_events(true)?;
    Ok(())
}

/// 不用进选人也能看效果：塞一组样例数据并显示 6 秒
pub fn preview(app: &tauri::AppHandle) {
    let cat = {
        let st = app.state::<crate::Shared>();
        let g = st.catalog.lock().unwrap();
        g.clone()
    };
    let Some(cat) = cat else {
        return;
    };
    let mock_ally = [103u64, 81, 157, 35, 161];
    let mock_bench = [222u64, 29, 64];
    let mock_enemy = [22u64, 99, 17, 145, 202];
    let mut rows = Vec::new();
    for (i, id) in mock_ally.iter().enumerate() {
        if let Some(r) = row_for(&cat, *id, "ally", (i + 1) as i32, i == 0) {
            rows.push(r);
        }
    }
    for id in mock_enemy {
        if let Some(r) = row_for(&cat, id, "enemy", 0, false) {
            rows.push(r);
        }
    }
    let mut bench: Vec<Row> = mock_bench
        .iter()
        .filter_map(|id| row_for(&cat, *id, "bench", 0, false))
        .collect();
    bench.sort_by(|a, b| b.wr.partial_cmp(&a.wr).unwrap_or(std::cmp::Ordering::Equal));
    let best = bench.first().map(|r| r.champion_id);
    rows.extend(bench);

    if let Ok(mut s) = state().lock() {
        s.connected = true;
        s.phase = "ChampSelect".into();
        s.mode = "海克斯大乱斗（预览）".into();
        s.error = None;
        s.rows = rows;
        s.bench_best = best;
        s.updated_at = now_secs();
    }
    show_and_place(app);
    // 给用户 12 秒看效果，这期间不让自动轮询把窗口收掉
    PREVIEW_UNTIL.store(now_secs() + 12, Ordering::Relaxed);

    let app2 = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(12));
        let app3 = app2.clone();
        let _ = app2.run_on_main_thread(move || {
            if let Ok(mut s) = state().lock() {
                s.phase = String::new();
                s.mode = String::new();
                s.rows.clear();
            }
            hide(&app3);
        });
    });
}

/// 以管理员身份重启自己（读客户端进程命令行需要同等权限）
pub fn relaunch_as_admin() -> Result<(), String> {
    relaunch_as_admin_with_args("")
}

/// 以管理员身份重启自己，并带上启动参数。
/// 启动自检传 `--elevated` 标记，让提权后的实例跳过自检，避免反复弹 UAC。
pub fn relaunch_as_admin_with_args(params: &str) -> Result<(), String> {
    #[cfg(windows)]
    unsafe {
        #[link(name = "shell32")]
        extern "system" {
            fn ShellExecuteW(
                hwnd: isize,
                op: *const u16,
                file: *const u16,
                params: *const u16,
                dir: *const u16,
                show: i32,
            ) -> isize;
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
        let op = wide("runas");
        let file = wide(&exe.to_string_lossy());
        let param_buf = wide(params);
        let ret = ShellExecuteW(
            0,
            op.as_ptr(),
            file.as_ptr(),
            param_buf.as_ptr(),
            std::ptr::null(),
            1, // SW_SHOWNORMAL
        );
        // ShellExecuteW 返回值 >32 视为成功
        if ret as isize > 32 {
            Ok(())
        } else {
            Err("提权被取消或失败".into())
        }
    }
    #[cfg(not(windows))]
    {
        let _ = params;
        Err("仅支持 Windows".into())
    }
}
