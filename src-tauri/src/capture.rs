//! 屏幕区域截图（物理像素），以及游戏窗口定位。
//!
//! 默认走 [`crate::wgc`]（Windows Graphics Capture）：它从 DWM 合成帧取图，
//! 只把需要的那块矩形拷进 staging 纹理，不会像 GDI `BitBlt` 那样让 flip-model
//! 窗口（游戏）卡一整帧。抓屏方式可以在设置里改成 `auto`（GDI 为主，纯黑帧转 WGC）
//! 或 `gdi`（只用老路径）。
//!
//! WGC 不是无条件可用：驱动 / 独显直连 / 受保护内容都可能让它返回错误或黑帧。
//! 所以 [`capture_rect`] 里带健康检查：WGC 出错或拿到死黑帧就当场用 GDI 顶上这一帧，
//! 连续失败按 1.5s→60s 退避，恢复正常后自动回到 WGC —— 不需要用户手动切。
use anyhow::{anyhow, Result};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, SRCCOPY,
};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, GetAncestor, GetClientRect, GetForegroundWindow, GetWindow, GetWindowRect,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, WindowFromPoint, GA_ROOT, GW_HWNDNEXT,
};

/// RGB24 图像（每像素 3 字节）
#[derive(Clone)]
pub struct RgbImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// 建议在程序启动最早处调用，使所有坐标都为物理像素
pub fn ensure_dpi_aware() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// 游戏窗口句柄；找不到返回 None
pub fn game_window() -> Option<HWND> {
    unsafe {
        let title: Vec<u16> = "League of Legends (TM) Client\0".encode_utf16().collect();
        let hwnd = FindWindowW(PCWSTR::null(), PCWSTR(title.as_ptr())).ok()?;
        if hwnd.is_invalid() {
            return None;
        }
        Some(hwnd)
    }
}

/// 游戏窗口是否在前台（切出去就别扫屏，免得把桌面当三选一）
pub fn game_active() -> bool {
    unsafe {
        let Some(w) = game_window() else {
            return false;
        };
        if IsIconic(w).as_bool() {
            return false;
        }
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return false;
        }
        GetAncestor(fg, GA_ROOT) == w
    }
}

/// 客户端（大厅/选人界面）窗口：LeagueClient 的窗口类名固定为 RCLIENT
pub fn client_window() -> Option<HWND> {
    unsafe {
        let cls: Vec<u16> = "RCLIENT\0".encode_utf16().collect();
        let hwnd = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()).ok()?;
        if hwnd.is_invalid() {
            return None;
        }
        Some(hwnd)
    }
}

/// 客户端窗口是否在前台（选人界面 OCR 用；判定逻辑同 [`game_active`]）
pub fn client_active() -> bool {
    unsafe {
        let Some(w) = client_window() else {
            return false;
        };
        if IsIconic(w).as_bool() {
            return false;
        }
        let fg = GetForegroundWindow();
        if fg.is_invalid() {
            return false;
        }
        GetAncestor(fg, GA_ROOT) == w
    }
}

fn pid_of(h: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe {
        let _ = GetWindowThreadProcessId(h, Some(&mut pid));
    }
    pid
}

fn rect_contains(h: HWND, px: i32, py: i32) -> bool {
    unsafe {
        if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
            return false;
        }
        let mut r = RECT::default();
        if GetWindowRect(h, &mut r).is_err() {
            return false;
        }
        px >= r.left && px < r.right && py >= r.top && py < r.bottom
    }
}

/// 从最上层往下找真正盖住这个点的「别人窗口」。
///
/// 不能只看 `WindowFromPoint` 返回的那个窗口：我们的浮层是置顶 + 鼠标穿透，
/// 正好压在采样点上时它会被返回，按 PID 排掉自己后就误判成「没有遮挡」，
/// 而它下面那层真正的外部窗口被完全漏掉 —— 正是「别的窗口盖住了还露着胜率」的根因。
/// 这里沿 z-order 一路往下走，跳过自己的窗口和目标客户端（以及游戏自己的进程），
/// 直到碰到目标窗口为止；中途遇到任何覆盖该点的外部窗口就算被遮挡。
fn foreign_window_at(target: HWND, px: i32, py: i32) -> bool {
    let self_pid = std::process::id();
    let target_pid = pid_of(target);
    // 游戏窗口和客户端不是同一个进程；对局客户端自己弹的窗口不该算「别人」
    let game_pid = game_window().map(pid_of).unwrap_or(0);
    unsafe {
        let mut h = WindowFromPoint(POINT { x: px, y: py });
        let mut guard = 0;
        while !h.is_invalid() && guard < 32 {
            guard += 1;
            let root = GetAncestor(h, GA_ROOT);
            if root.is_invalid() {
                break;
            }
            if rect_contains(root, px, py) {
                let pid = pid_of(root);
                if pid != self_pid && pid != target_pid && (game_pid == 0 || pid != game_pid) {
                    return true;
                }
            }
            if root == target {
                break;
            }
            h = GetWindow(root, GW_HWNDNEXT).unwrap_or_default();
        }
    }
    false
}

/// 采样点里有多少个被别的窗口盖住（自己进程的浮层不算）
fn foreign_hits(target: HWND, pts: &[(i32, i32)]) -> usize {
    pts.iter().filter(|&&(px, py)| foreign_window_at(target, px, py)).count()
}

/// 客户端（选人界面）是否被别的窗口盖住。
/// 采样点挑在我们真正画东西的地方：顶部替补席那一排 + 左侧英雄标签区。
/// 只要有 2 个点落在别人窗口上就算被盖住（一个窗口压住其中一块就够）。
pub fn client_occluded() -> bool {
    let Some(target) = client_window() else {
        return false;
    };
    let Some((x, y, w, h)) = client_rect() else {
        return false;
    };
    let mut pts = Vec::with_capacity(8);
    for fx in [0.30, 0.40, 0.50, 0.60, 0.70] {
        pts.push((x + (w as f64 * fx) as i32, y + (h as f64 * 0.05) as i32));
    }
    for fy in [0.30, 0.50, 0.70] {
        pts.push((x + (w as f64 * 0.30) as i32, y + (h as f64 * fy) as i32));
    }
    foreign_hits(target, &pts) >= 2
}

/// 游戏浮层 / 识别区采样点（相对客户区比例，供单测锁定范围）。
/// 来自日志实测：浮层 y∈[0.02,0.27]，三卡中心 y≈0.42，出装窗贴右上角。
fn game_draw_samples(x: i32, y: i32, w: i32, h: i32) -> Vec<(i32, i32)> {
    let mut pts = Vec::with_capacity(13);
    for fx in [0.25, 0.40, 0.50, 0.60, 0.75] {
        for fy in [0.08, 0.22] {
            pts.push((x + (w as f64 * fx) as i32, y + (h as f64 * fy) as i32));
        }
    }
    for fx in [0.31, 0.50, 0.69] {
        pts.push((x + (w as f64 * fx) as i32, y + (h as f64 * 0.42) as i32));
    }
    pts
}

/// 右上角出装窗采样点：窗口很小，盖住 1 点就收（不收就压在别人窗口上）。
fn gear_samples(x: i32, y: i32, w: i32, h: i32) -> [(i32, i32); 2] {
    [
        (x + (w as f64 * 0.95) as i32, y + (h as f64 * 0.06) as i32),
        (x + (w as f64 * 0.95) as i32, y + (h as f64 * 0.12) as i32),
    ]
}

/// 游戏窗口（对局中）是否被别的窗口盖住。
///
/// **只在「我们真正画东西 / 真正要抓图识别」的地方采样**，不要铺满整个游戏窗口：
/// 用户拿别的窗口盖住小地图、聊天框、底部血条时，那里既没有我们的浮层，也不影响
/// 三卡截图识别，收窗纯属误判；而窗口边缘在采样点上抖一下就会 hide/show 来回闪。
pub fn game_occluded() -> bool {
    let Some(target) = game_window() else {
        return false;
    };
    let Some((x, y, w, h)) = game_client_rect() else {
        return false;
    };
    // 浮层 / 识别区：盖住 2 点就算（一个窗口边缘压过来通常覆盖 2 点以上）
    if foreign_hits(target, &game_draw_samples(x, y, w, h)) >= 2 {
        return true;
    }
    foreign_hits(target, &gear_samples(x, y, w, h)) >= 1
}

/// 带**时间迟滞**的遮挡判定：持续被盖 >= 700ms 才收窗，持续没盖 >= 1500ms 才恢复。
///
/// 之前用「连续 2 轮」计数，但 tick 与 sync_gear 两条链路会以不同频率交替调用同一个
/// slot，轮数会被交错推进；窗口边缘在采样点上抖一下就足以让状态翻转，表现为闪烁。
/// 用时间戳就不受调用频率影响：收窗要稳，恢复要更稳。
/// `slot` 区分客户端 / 游戏两条链路（0 = 客户端，1 = 游戏）。
fn occluded_stable(slot: usize, now: bool) -> bool {
    static STATE: [Mutex<(Option<Instant>, Option<Instant>, bool)>; 2] = [
        Mutex::new((None, None, false)),
        Mutex::new((None, None, false)),
    ];
    let Ok(mut g) = STATE[slot].lock() else { return now };
    let t = Instant::now();
    if g.0.is_none() {
        g.0 = Some(t);
    }
    if g.1.is_none() {
        g.1 = Some(t);
    }
    if now {
        g.1 = Some(t);
        if !g.2 && t.duration_since(g.0.unwrap()) >= Duration::from_millis(700) {
            g.2 = true;
            log::info!("{}遮挡判定：连续被盖，收起浮层", if slot == 0 { "客户端" } else { "游戏" });
        }
    } else {
        g.0 = Some(t);
        if g.2 && t.duration_since(g.1.unwrap()) >= Duration::from_millis(1500) {
            g.2 = false;
            log::info!("{}遮挡判定：遮挡消失，恢复浮层", if slot == 0 { "客户端" } else { "游戏" });
        }
    }
    g.2
}

/// 客户端是否**稳定地**被盖住（见 [`occluded_stable`]）
pub fn client_occluded_stable() -> bool {
    occluded_stable(0, client_occluded())
}

/// 游戏窗口是否**稳定地**被盖住
pub fn game_occluded_stable() -> bool {
    occluded_stable(1, game_occluded())
}

/// 客户端 UI 固定按 1280×720 设计、等比缩放居中显示（窗口非 16:9 时左右或上下留黑）。
/// 返回 UI 左上角的屏幕坐标与缩放比，选人界面的英雄名坐标都以这个 1280×720 为基准。
pub fn client_ui_frame() -> Option<(f64, f64, f64)> {
    let (x, y, w, h) = client_rect()?;
    if w <= 0 || h <= 0 {
        return None;
    }
    let s = (w as f64 / 1280.0).min(h as f64 / 720.0);
    if s < 0.4 {
        return None;
    }
    let ox = x as f64 + (w as f64 - 1280.0 * s) / 2.0;
    let oy = y as f64 + (h as f64 - 720.0 * s) / 2.0;
    Some((ox, oy, s))
}

fn rect_of(hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
    unsafe {
        if IsIconic(hwnd).as_bool() {
            return None;
        }
        let mut r = RECT::default();
        if GetClientRect(hwnd, &mut r).is_err() {
            return None;
        }
        let mut pt = POINT { x: 0, y: 0 };
        if !ClientToScreen(hwnd, &mut pt).as_bool() {
            return None;
        }
        Some((pt.x, pt.y, r.right - r.left, r.bottom - r.top))
    }
}

/// 客户端窗口客户区；用来把选人浮层贴到它旁边
pub fn client_rect() -> Option<(i32, i32, i32, i32)> {
    rect_of(client_window()?)
}

/// 主屏尺寸（物理像素），判断浮层该放哪一侧才不会越界
pub fn screen_size() -> (i32, i32) {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
    unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
}

/// 游戏窗口客户区在屏幕上的原点与尺寸；找不到或最小化时返回 None
pub fn game_client_rect() -> Option<(i32, i32, i32, i32)> {
    rect_of(game_window()?)
}

/// 截取屏幕上的一块矩形（物理像素坐标），纯 GDI 路径
pub fn capture_rect_gdi(x: i32, y: i32, w: i32, h: i32) -> Result<RgbImage> {
    if w <= 0 || h <= 0 {
        return Err(anyhow!("非法截图尺寸 {}x{}", w, h));
    }
    unsafe {
        let hdc = GetDC(None);
        if hdc.is_invalid() {
            return Err(anyhow!("GetDC 失败"));
        }
        let mem = CreateCompatibleDC(hdc);
        let bmp = CreateCompatibleBitmap(hdc, w, h);
        let old = SelectObject(mem, bmp);
        let ok = BitBlt(mem, 0, 0, w, h, hdc, x, y, SRCCOPY);
        let mut out = Err(anyhow!("BitBlt 失败"));
        if ok.is_ok() {
            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // 自顶向下
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: 0, // BI_RGB
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut raw = vec![0u8; (w as usize) * (h as usize) * 4];
            let lines = GetDIBits(mem, bmp, 0, h as u32, Some(raw.as_mut_ptr() as *mut core::ffi::c_void), &mut bmi, DIB_RGB_COLORS);
            if lines == h {
                let mut data = Vec::with_capacity((w as usize) * (h as usize) * 3);
                for px in raw.chunks_exact(4) {
                    data.push(px[2]); // R
                    data.push(px[1]); // G
                    data.push(px[0]); // B
                }
                out = Ok(RgbImage { width: w as u32, height: h as u32, data });
            } else {
                out = Err(anyhow!("GetDIBits 返回 {}", lines));
            }
        }
        SelectObject(mem, old);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(mem);
        ReleaseDC(None, hdc);
        out
    }
}

// ---------------- 抓屏后端选择与兜底 ----------------

/// 抓屏方式
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// 先 WGC，失败或黑帧当场用 GDI 顶上（默认）
    Wgc,
    /// 先 GDI，纯黑帧再转 WGC（老行为）
    Auto,
    /// 只用 GDI
    Gdi,
}

impl Backend {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "gdi" => Backend::Gdi,
            "auto" => Backend::Auto,
            _ => Backend::Wgc,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Backend::Wgc => "wgc",
            Backend::Auto => "auto",
            Backend::Gdi => "gdi",
        }
    }
}

const B_AUTO: u8 = 0;
const B_GDI: u8 = 1;
const B_WGC: u8 = 2;

static BACKEND: AtomicU8 = AtomicU8::new(B_WGC);
/// 最近一次真正拿到帧的后端：0 = GDI，1 = WGC
static LAST_USED: AtomicU8 = AtomicU8::new(0);
static GDI_OK: AtomicU64 = AtomicU64::new(0);
static GDI_BLANK: AtomicU64 = AtomicU64::new(0);
static WGC_OK: AtomicU64 = AtomicU64::new(0);
static WGC_FAIL: AtomicU64 = AtomicU64::new(0);
/// WGC 连续失败次数：归零代表这一路是健康的
static WGC_STREAK: AtomicU64 = AtomicU64::new(0);
/// WGC 冷却截止（unix ms）：连续失败后先别每帧都去建会话
static WGC_COOLDOWN_UNTIL: AtomicU64 = AtomicU64::new(0);

/// 纯黑帧之后多久才允许再试一次 WGC，避免一屏黑就一直重试
const WGC_RETRY_GAP: Duration = Duration::from_millis(800);
static LAST_WGC_TRY: Mutex<Option<Instant>> = Mutex::new(None);

pub fn set_backend(b: Backend) {
    BACKEND.store(
        match b {
            Backend::Auto => B_AUTO,
            Backend::Gdi => B_GDI,
            Backend::Wgc => B_WGC,
        },
        Ordering::Relaxed,
    );
    // 换后端等于重新给 WGC 一次机会：清掉上次运行攒下的失败计数
    WGC_STREAK.store(0, Ordering::Relaxed);
    WGC_COOLDOWN_UNTIL.store(0, Ordering::Relaxed);
    if b != Backend::Wgc {
        crate::wgc::release();
    }
}

pub fn backend() -> Backend {
    match BACKEND.load(Ordering::Relaxed) {
        B_GDI => Backend::Gdi,
        B_WGC => Backend::Wgc,
        _ => Backend::Auto,
    }
}

/// 抓屏现状，给控制台「机器状态」用
pub struct CaptureReport {
    /// 设置值：wgc / auto / gdi
    pub mode: &'static str,
    /// 最近一次成功取帧用的后端：GDI / WGC
    pub last: &'static str,
    pub wgc_available: bool,
    pub wgc_active: bool,
    /// WGC 是否健康：连续失败到 5 次就会在当前运行期内基本退回 GDI
    pub wgc_healthy: bool,
    /// WGC 连续失败次数
    pub wgc_streak: u64,
    pub gdi_ok: u64,
    pub gdi_blank: u64,
    pub wgc_ok: u64,
    pub wgc_fail: u64,
    pub wgc_error: Option<String>,
    pub wgc_ms: f64,
}

pub fn report() -> CaptureReport {
    let (wgc_available, _frames, wgc_error, wgc_ms) = crate::wgc::status();
    let streak = WGC_STREAK.load(Ordering::Relaxed);
    CaptureReport {
        mode: backend().as_str(),
        last: if LAST_USED.load(Ordering::Relaxed) == 1 { "WGC" } else { "GDI" },
        wgc_available: wgc_available || crate::wgc::available(),
        wgc_active: crate::wgc::active(),
        wgc_healthy: streak < 5,
        wgc_streak: streak,
        gdi_ok: GDI_OK.load(Ordering::Relaxed),
        gdi_blank: GDI_BLANK.load(Ordering::Relaxed),
        wgc_ok: WGC_OK.load(Ordering::Relaxed),
        wgc_fail: WGC_FAIL.load(Ordering::Relaxed),
        wgc_error,
        wgc_ms,
    }
}

/// 抓屏现状的 JSON 形式（给前端 get_state 用）
pub fn report_json() -> serde_json::Value {
    let r = report();
    serde_json::json!({
        "mode": r.mode,
        "last": r.last,
        "wgc_available": r.wgc_available,
        "wgc_active": r.wgc_active,
        "wgc_healthy": r.wgc_healthy,
        "wgc_streak": r.wgc_streak,
        "gdi_ok": r.gdi_ok,
        "gdi_blank": r.gdi_blank,
        "wgc_ok": r.wgc_ok,
        "wgc_fail": r.wgc_fail,
        "wgc_error": r.wgc_error,
        "wgc_ms": (r.wgc_ms * 10.0).round() / 10.0,
    })
}

/// 判断一帧是不是「GDI 拿不到画面」的典型结果：整块纯黑或纯单色。
///
/// 采样而不是逐像素，单帧 ~3.7MP 全扫会白扔几毫秒；这里 4000 个采样点足够区分
/// 「真的黑屏」和「画面偏暗」（三选一面板底色就挺暗，但仍有渐变和文字）。
pub fn looks_blank(img: &RgbImage) -> bool {
    let total = img.width as usize * img.height as usize;
    if total == 0 || img.data.len() < total * 3 {
        return true;
    }
    let samples = 4000usize;
    let step = (total / samples).max(1);
    let mut n = 0usize;
    let mut dark = 0usize;
    let mut min_l = 255u8;
    let mut max_l = 0u8;
    let mut i = 0usize;
    while i < total {
        let p = i * 3;
        let (r, g, b) = (img.data[p], img.data[p + 1], img.data[p + 2]);
        let l = r.max(g).max(b);
        if l <= 10 {
            dark += 1;
        }
        min_l = min_l.min(l);
        max_l = max_l.max(l);
        n += 1;
        i += step;
    }
    if n == 0 {
        return true;
    }
    let dark_ratio = dark as f64 / n as f64;
    // 纯黑：采样里几乎没有亮像素
    if dark_ratio > 0.995 {
        return true;
    }
    // 纯单色（可能是 DWM 全黑/全灰占位）：亮度完全没有起伏
    max_l.saturating_sub(min_l) < 4
}

/// 单次截图的超时上限。GDI `BitBlt` 在锁屏 / 显示器休眠 / 独占全屏切换时
/// 会**永久阻塞**（在内核里等垂直回扫），卡住后线程再也回不来 —— 表现就是
/// 「运行假死」：窗口还在、控制台能点，但识别与日志全停。
const CAPTURE_TIMEOUT_MS: u64 = 3000;
/// 卡住后的冷却截止时刻（unix ms）与连续卡住次数
static CAP_STUCK_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
static CAP_STUCK_STREAK: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 抓取屏幕区域，按设置自动选择后端。
///
/// 外层套一层超时保护：真机上出现过 `BitBlt` 卡死把整条识别线程吃掉的情况，
/// 超时后本轮返回错误并进入冷却（冷却期内直接失败，不再新起线程），
/// 系统恢复后自动继续。
pub fn capture_rect(x: i32, y: i32, w: i32, h: i32) -> Result<RgbImage> {
    with_timeout(move || capture_rect_inner(x, y, w, h))
}

/// 抓一条薄带：**优先 GDI**，和整窗抓屏的选择相反。
///
/// 本机实测（2560×1440、Windows 缩放 100%）：
/// * 整窗 2560×1440 —— GDI 42ms / WGC **10.6ms**（WGC 快 4 倍，赢在不用整屏回读）
/// * 薄带 435×89    —— GDI **7.0ms** / WGC 17.1ms
/// * 整行带 2560×89 —— GDI **7.0ms** / WGC 18.1ms
///
/// 薄带的成本几乎与面积无关：WGC 每次要等下一帧（一帧 16.7ms），这个延迟摊不掉；
/// 而 GDI 读 89px 高的横条只是整窗 BitBlt 的 1/16，实测也不影响游戏帧率。
/// 所以条带闸门、标题行探测这类小区域一律走这里，整窗再走 WGC。
///
/// 独占全屏 / HDR 下 GDI 可能给死黑帧，此时转 WGC；两边都不行就把 GDI 原图交回，
/// 行为至少和改造前一致。
pub fn capture_rect_band(x: i32, y: i32, w: i32, h: i32) -> Result<RgbImage> {
    with_timeout(move || match capture_rect_gdi(x, y, w, h) {
        Ok(img) if looks_dead(&img) => match crate::wgc::capture_rect(x, y, w, h) {
            Ok(fix) if fix.width == w as u32 && fix.height == h as u32 => Ok(fix),
            _ => Ok(img),
        },
        Ok(img) => Ok(img),
        Err(gdi_err) => capture_wgc_first(x, y, w, h).or(Err(gdi_err)),
    })
}

fn with_timeout<F>(f: F) -> Result<RgbImage>
where
    F: FnOnce() -> Result<RgbImage> + Send + 'static,
{
    let now = now_ms();
    let until = CAP_STUCK_UNTIL_MS.load(Ordering::Relaxed);
    if now < until {
        return Err(anyhow!("截图冷却中（上一帧卡住），还需 {} ms", until - now));
    }
    // 常驻截图工作线程：以前每次探针都 std::thread::spawn 一个新线程（实测进程里
    // 攒到 128~144 个线程，每 150ms 的条带探针都在付线程创建/销毁的开销）。
    // 现在所有截图任务投给一个常驻 worker；只有它卡死超时（BitBlt 被锁屏/独占全屏
    // 卡住）时才遗弃旧 worker、下一次重建 —— 仍然保留原来的超时保护语义。
    let (tx, rx) = std::sync::mpsc::channel::<Result<RgbImage>>();
    let mut pending: Option<Box<dyn FnOnce() -> Result<RgbImage> + Send>> = Some(Box::new(f));
    let sent = {
        let mut slot = capture_worker_slot().lock().unwrap_or_else(|p| p.into_inner());
        let mut attempt = 0;
        loop {
            if slot.is_none() {
                *slot = spawn_capture_worker();
            }
            let Some(w) = slot.as_ref() else {
                break Err(anyhow!("无法启动截图工作线程"));
            };
            let job = CaptureJob {
                f: pending.take().expect("截图任务已投递"),
                reply: tx.clone(),
            };
            match w.tx.send(job) {
                Ok(()) => break Ok(()),
                Err(std::sync::mpsc::SendError(job)) => {
                    // worker 已退出（不应发生，兜底）：拿回闭包、重建 worker 再投一次
                    pending = Some(job.f);
                    *slot = None;
                    attempt += 1;
                    if attempt >= 2 {
                        break Err(anyhow!("截图工作线程已退出"));
                    }
                }
            }
        }
    };
    if let Err(err) = sent {
        return Err(err);
    }
    match rx.recv_timeout(Duration::from_millis(CAPTURE_TIMEOUT_MS)) {
        Ok(r) => {
            CAP_STUCK_STREAK.store(0, Ordering::Relaxed);
            r
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            capture_worker_slot().lock().unwrap_or_else(|p| p.into_inner()).take();
            Err(anyhow!("截图工作线程异常退出"))
        }
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            // 旧 worker 可能永远卡在 BitBlt 里：从槽里摘掉（sender 随 drop，等它醒来
            // 发现通道关闭会自行退出），下一轮会重建新 worker。
            capture_worker_slot().lock().unwrap_or_else(|p| p.into_inner()).take();
            let streak = CAP_STUCK_STREAK.fetch_add(1, Ordering::Relaxed) + 1;
            // 连续卡住就指数退避（2s → 4s → 8s → 16s，上限 30s），别每轮再挂一个死线程
            let cool = (2000u64 << (streak.saturating_sub(1)).min(4)).min(30_000);
            CAP_STUCK_UNTIL_MS.store(now_ms() + cool, Ordering::Relaxed);
            log::warn!(
                "截图超时 {} ms（连续 {} 次），暂停截图 {} ms —— BitBlt 可能被锁屏/独占全屏卡住",
                CAPTURE_TIMEOUT_MS,
                streak,
                cool
            );
            Err(anyhow!("截图超时（BitBlt 卡住）"))
        }
    }
}

/// 投给常驻截图线程的一次任务
struct CaptureJob {
    f: Box<dyn FnOnce() -> Result<RgbImage> + Send>,
    reply: std::sync::mpsc::Sender<Result<RgbImage>>,
}

struct CaptureWorker {
    tx: std::sync::mpsc::Sender<CaptureJob>,
}

fn capture_worker_slot() -> &'static Mutex<Option<CaptureWorker>> {
    static SLOT: std::sync::OnceLock<Mutex<Option<CaptureWorker>>> = std::sync::OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

fn spawn_capture_worker() -> Option<CaptureWorker> {
    let (tx, rx) = std::sync::mpsc::channel::<CaptureJob>();
    std::thread::Builder::new()
        .name("capture-worker".into())
        .spawn(move || {
            while let Ok(job) = rx.recv() {
                // 闭包 panic 也要把结果回给调用方，否则调用方要干等 3 秒超时
                let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job.f))
                    .unwrap_or_else(|_| Err(anyhow!("截图任务 panic")));
                let _ = job.reply.send(res);
            }
        })
        .ok()?;
    Some(CaptureWorker { tx })
}

fn capture_rect_inner(x: i32, y: i32, w: i32, h: i32) -> Result<RgbImage> {
    match backend() {
        Backend::Gdi => {
            let img = capture_rect_gdi(x, y, w, h)?;
            GDI_OK.fetch_add(1, Ordering::Relaxed);
            LAST_USED.store(0, Ordering::Relaxed);
            Ok(img)
        }
        Backend::Wgc => capture_wgc_first(x, y, w, h),
        Backend::Auto => capture_auto(x, y, w, h),
    }
}

/// 「死黑帧」：整块几乎全黑，WGC 在受保护内容 / 驱动不兼容时就是这种返回。
///
/// 比 [`looks_blank`] 严得多：三选一面板底色本来就暗，`looks_blank` 会把
/// 「偏暗但有渐变」也算进去，那套判据是给 GDI 兜底用的。这里只用来判断
/// 「这一帧根本没有内容」，误判成本是白跑一次 GDI，很便宜。
pub fn looks_dead(img: &RgbImage) -> bool {
    let total = img.width as usize * img.height as usize;
    if total == 0 || img.data.len() < total * 3 {
        return true;
    }
    let step = (total / 4000).max(1);
    let (mut n, mut dark) = (0usize, 0usize);
    let mut i = 0usize;
    while i < total {
        let p = i * 3;
        if img.data[p].max(img.data[p + 1]).max(img.data[p + 2]) <= 6 {
            dark += 1;
        }
        n += 1;
        i += step;
    }
    n > 0 && dark as f64 / n as f64 > 0.995
}

/// WGC 主路径：成功就用它，出错或死黑帧当场用 GDI 顶上，不影响这一轮识别。
///
/// 连续失败按 1.5s → 60s 退避（第 5 次起一分钟才试一次），成功后计数归零。
/// 这样「换了个驱动 / 换了个显卡 / 游戏切独占全屏」都不需要用户去设置里改，
/// 出错期间也不会每帧都付一次建会话的代价。
fn capture_wgc_first(x: i32, y: i32, w: i32, h: i32) -> Result<RgbImage> {
    let now = now_ms();
    let cooling = now < WGC_COOLDOWN_UNTIL.load(Ordering::Relaxed);
    if !cooling {
        let attempt = crate::wgc::capture_rect(x, y, w, h);
        // 小区域不判死黑帧：三选一卡片边角、底部提示条这些区域本来就可能是纯黑，
        // 拿它当证据会把正常的 WGC 判死（GDI 那条路也是同样的道理）。
        const HEALTH_MIN_AREA: usize = 200_000;
        let big = (w as usize) * (h as usize) >= HEALTH_MIN_AREA;
        match attempt {
            Ok(img) if img.width == w as u32 && img.height == h as u32 => {
                if big && looks_dead(&img) {
                    note_wgc_fail(now, "返回死黑帧");
                } else {
                    WGC_STREAK.store(0, Ordering::Relaxed);
                    WGC_OK.fetch_add(1, Ordering::Relaxed);
                    LAST_USED.store(1, Ordering::Relaxed);
                    return Ok(img);
                }
            }
            Ok(img) => note_wgc_fail(now, &format!("返回尺寸不符（要 {}x{}，给 {}x{}）", w, h, img.width, img.height)),
            Err(e) => note_wgc_fail(now, &format!("{e:#}")),
        }
    }
    // 退 GDI 顶这一帧：GDI 也失败才算真失败
    let img = capture_rect_gdi(x, y, w, h)?;
    GDI_OK.fetch_add(1, Ordering::Relaxed);
    LAST_USED.store(0, Ordering::Relaxed);
    Ok(img)
}

fn note_wgc_fail(now: u64, reason: &str) {
    let streak = WGC_STREAK.fetch_add(1, Ordering::Relaxed) + 1;
    WGC_FAIL.fetch_add(1, Ordering::Relaxed);
    // 前几次只冷却 1.5s（可能只是一帧没跟上），连续 5 次起改成 1 分钟一次
    let cool = if streak >= 5 { 60_000 } else { 1_500 * streak.min(4) };
    WGC_COOLDOWN_UNTIL.store(now + cool, Ordering::Relaxed);
    if streak == 1 || streak == 5 {
        log::warn!(
            "WGC 抓屏失败（连续 {} 次）：{}；这 {}ms 内改用 GDI 顶{}",
            streak,
            reason,
            cool,
            if streak >= 5 { "，之后每分钟重试一次" } else { "" }
        );
    } else {
        log::debug!("WGC 抓屏失败（连续 {} 次）：{}", streak, reason);
    }
}

fn capture_auto(x: i32, y: i32, w: i32, h: i32) -> Result<RgbImage> {
    let gdi = capture_rect_gdi(x, y, w, h);
    let blank = match &gdi {
        Ok(img) => looks_blank(img),
        Err(_) => true,
    };
    if !blank {
        GDI_OK.fetch_add(1, Ordering::Relaxed);
        LAST_USED.store(0, Ordering::Relaxed);
        return gdi;
    }
    if let Ok(_) = &gdi {
        GDI_BLANK.fetch_add(1, Ordering::Relaxed);
    }

    // 小区域不转 WGC：单张卡片的裁剪框本来就可能是「均匀暗色」，
    // 会被 looks_blank 误判成黑屏；而 WGC 的子矩形裁剪切的是窗口客户区，
    // 小框更容易因为坐标/缩放差异错位，反而把正确的 GDI 图换掉。
    const WGC_MIN_AREA: usize = 200_000; // 约 600×330
    if (w as usize) * (h as usize) < WGC_MIN_AREA {
        return gdi;
    }

    // 纯黑帧才走 WGC；限流避免一屏黑就每 300ms 建一次会话
    let now = Instant::now();
    let mut last = LAST_WGC_TRY.lock().unwrap_or_else(|e| e.into_inner());
    let cooled = last.map(|t| now.duration_since(t) >= WGC_RETRY_GAP).unwrap_or(true);
    if !cooled {
        return gdi;
    }
    *last = Some(now);
    drop(last);

    match crate::wgc::capture_rect(x, y, w, h) {
        Ok(img) if img.width == w as u32 && img.height == h as u32 => {
            WGC_OK.fetch_add(1, Ordering::Relaxed);
            LAST_USED.store(1, Ordering::Relaxed);
            log::debug!("GDI 纯黑帧，已改用 WGC 抓屏（{}x{}）", w, h);
            Ok(img)
        }
        Ok(img) => {
            // 尺寸对不上说明裁剪没按请求走，宁可回退 GDI，也不要把错位的图送进 OCR
            WGC_FAIL.fetch_add(1, Ordering::Relaxed);
            LAST_USED.store(0, Ordering::Relaxed);
            log::warn!(
                "WGC 返回尺寸不符（要 {}x{}，给 {}x{}），回退 GDI",
                w, h, img.width, img.height
            );
            gdi
        }
        Err(e) => {
            WGC_FAIL.fetch_add(1, Ordering::Relaxed);
            LAST_USED.store(0, Ordering::Relaxed);
            log::debug!("WGC 兜底失败: {e}");
            // WGC 也不行就把 GDI 的结果原样交回，行为与改造前一致
            gdi
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn occlusion_samples_stay_in_draw_band() {
        // 1600×900 客户区，原点偏移 (100, 50)
        let pts = game_draw_samples(100, 50, 1600, 900);
        assert!(!pts.is_empty());
        for (px, py) in &pts {
            let fy = (*py - 50) as f64 / 900.0;
            // 关键点：采样点绝不能落到下半屏。小地图/聊天框/血条被盖不该收浮层。
            assert!((0.05..0.45).contains(&fy), "采样点落到了非绘制区: fy={fy}");
        }
        // 出装窗采样点必须在右上角
        for (px, py) in gear_samples(100, 50, 1600, 900) {
            assert!((px - 100) as f64 / 1600.0 > 0.9);
            assert!((py - 50) as f64 / 900.0 < 0.2);
        }
    }

    fn img(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 3]) -> RgbImage {
        let mut data = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                data.extend_from_slice(&f(x, y));
            }
        }
        RgbImage { width: w, height: h, data }
    }

    #[test]
    fn pure_black_is_blank() {
        let im = img(200, 120, |_, _| [0, 0, 0]);
        assert!(looks_blank(&im));
    }

    #[test]
    fn uniform_color_is_blank() {
        // DWM 占位 / 全灰也要算拿不到画面
        let im = img(200, 120, |_, _| [128, 128, 128]);
        assert!(looks_blank(&im));
    }

    #[test]
    fn dark_but_varied_is_not_blank() {
        // 三选一面板底色偏暗，但有渐变，不能被误判成黑屏
        let im = img(200, 120, |x, y| {
            let l = 18 + ((x / 8 + y / 8) % 12) as u8;
            [l, l / 2, l / 3]
        });
        assert!(!looks_blank(&im));
    }

    #[test]
    fn normal_frame_is_not_blank() {
        let im = img(200, 120, |x, y| [(x % 251) as u8, (y % 241) as u8, ((x + y) % 233) as u8]);
        assert!(!looks_blank(&im));
    }

    #[test]
    fn empty_image_is_blank() {
        let im = RgbImage { width: 0, height: 0, data: vec![] };
        assert!(looks_blank(&im));
    }

    #[test]
    fn backend_parse_roundtrip() {
        assert_eq!(Backend::parse("AUTO"), Backend::Auto);
        assert_eq!(Backend::parse(" gdi "), Backend::Gdi);
        assert_eq!(Backend::parse("wgc"), Backend::Wgc);
        // 默认走 WGC：老配置文件里没有这个字段 / 写了没见过的值，都落到 WGC
        assert_eq!(Backend::parse(""), Backend::Wgc);
        assert_eq!(Backend::parse("dxgi"), Backend::Wgc);
        assert_eq!(Backend::Gdi.as_str(), "gdi");
        assert_eq!(Backend::parse("WGC").as_str(), "wgc");
    }

    #[test]
    fn dead_frame_is_stricter_than_blank() {
        // 纯黑：两条判据都算
        let black = img(120, 80, |_, _| [0, 0, 0]);
        assert!(looks_dead(&black));
        assert!(looks_blank(&black));
        // 偏暗但有内容：GDI 的 looks_blank 可能判黑，但 WGC 的健康检查不能判死
        let dark = img(120, 80, |x, _| {
            let l = if x % 7 == 0 { 90 } else { 12 };
            [l, l, l]
        });
        assert!(!looks_dead(&dark));
    }
}
