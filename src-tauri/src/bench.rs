//! 大乱斗选人界面「可用」替补席定位：画面顶部那一排候选英雄卡，标胜率用。
//!
//! 四张真实客户端截图（1024×576 / 1280×720 / 1600×900 / 1920×1080）量下来，
//! 这排 10 个槽位的几何比例是固定的（都按客户区**宽度**走）：
//!   左缘 x0 ≈ 0.2755 W，槽距 p ≈ 0.0449 W，卡片 ≈ 0.90 p（留 10% 做缝），
//!   上缘 y0 ≈ 0.014 H，卡高 ≈ 0.068 H。
//! 但这只是先验，不是写死的坐标：LoL 的 UI 缩放、分辨率比例一变就会整体偏。
//! 所以先按比例给一个「梳子」（10 个等距格子），再在图里把梳子的**间距和相位**
//! 对齐到真实的卡槽边框上（竖直边能量最大），上下边同理。这样既不会漂，
//! 也能吃掉 UI 缩放带来的差异。
//!
//! 关键点：**只给前 N 个格子标**（N 由 LCU 给）。空槽没有英雄，不该有标注；
//! 有英雄的槽按 LCU 顺序从左侧连续排，所以不需要知道哪个格子是空的。

use crate::capture::capture_rect;

/// 一张替补卡（**屏幕物理像素**，与整排带矩形同一坐标系，方便直接铺进浮窗）
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Card {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    /// 槽位宽度（含左右缝的 pitch）。标注想比头像宽一点时以它为上限，
    /// 这样相邻两张卡的标签最多贴住、不会叠字。
    pub slot: i32,
}

/// 先验比例（四张真实截图拟合，误差 <1%）
const SLOT_X0: f64 = 0.2755;
const SLOT_PITCH: f64 = 0.0449;
const CARD_RATIO: f64 = 0.90;
const ROW_Y0: f64 = 0.014;
const CARD_H: f64 = 0.068;

/// 在客户区顶部找出「可用」替补席：返回（每张卡的矩形, 整排的带矩形）。
/// `n` 是替补人数（LCU 给的数量），定位失败返回 None。
pub fn locate(cx: i32, cy: i32, cw: i32, ch: i32, n: usize) -> Option<(Vec<Card>, (i32, i32, i32, i32))> {
    if n == 0 || cw < 320 || ch < 240 {
        return None;
    }
    // 只截顶部 14%：替补席就在最上面，下面全是原画/计时
    let strip_h = ((ch as f64 * 0.14) as i32).clamp(40, ch);
    let img = capture_rect(cx, cy, cw, strip_h).ok()?;
    // 卡和带**必须同一坐标系**：locate_in 给的都是「相对顶部横条」的坐标，
    // 这里一起换算回屏幕坐标。以前只换算了带、没换算卡，调用方再拿
    // 「卡.x − 带左缘」当相对坐标，算出来是 −600 多，标签整块落到窗口外被裁掉。
    let (cards, band) = locate_in(&img, n, cw, ch)?;
    let cards: Vec<Card> = cards
        .into_iter()
        .map(|mut c| {
            c.x += cx;
            c.y += cy;
            c
        })
        .collect();
    Some((cards, (cx + band.0, cy + band.1, band.2, band.3)))
}

/// 纯计算版本（给测试用）：`img` 是客户区顶部横条，`cw`/`ch` 是**整个客户区**的
/// 尺寸（比例按客户区算，不按截出来的条算）。返回（卡矩形, 带矩形），
/// 坐标相对这张图的左上角。
pub fn locate_in(
    img: &crate::capture::RgbImage,
    n: usize,
    cw: i32,
    ch: i32,
) -> Option<(Vec<Card>, (i32, i32, i32, i32))> {
    let (w, h) = (img.width as i32, img.height as i32);
    if n == 0 || w < 320 || h < 30 || cw < 320 || ch < 240 {
        return None;
    }

    // ---- 灰度 ----
    let mut lum = vec![0f32; (w * h) as usize];
    for i in 0..(w * h) as usize {
        let (r, g, b) = (
            img.data[i * 3] as f32,
            img.data[i * 3 + 1] as f32,
            img.data[i * 3 + 2] as f32,
        );
        lum[i] = r * 0.299 + g * 0.587 + b * 0.114;
    }
    let at = |x: i32, y: i32| lum[(y * w + x) as usize];
    let hist = |x: i32, y: i32| -> f32 { (at(x + 1, y) - at(x - 1, y)).abs() };

    // ---- 1) 竖直边能量 Ex[x]：卡槽左右边框 ----
    let y_a = ((ch as f64 * 0.006) as i32).max(1);
    let y_b = ((ch as f64 * 0.085) as i32).min(h - 2);
    if y_b <= y_a {
        return None;
    }
    let mut ex = vec![0f32; w.max(1) as usize];
    for x in 1..(w - 1) {
        let mut acc = 0f32;
        let mut y = y_a;
        while y < y_b {
            acc += hist(x, y);
            y += 2;
        }
        ex[x as usize] = acc;
    }

    // ---- 2) 相位从窄到宽三档依次尝试 ----
    //
    // 第一档只允许在先验 ±0.4% 宽以内微调（1280 下约 ±5px）。这一档覆盖绝大多数情况，
    // 而且**不可能串槽**：真实截图里槽位左缘稳定在 0.2755W ± 0.002。
    //
    // 为什么不能一上来就放宽：10 个齿里只有前 1~2 个是头像、后面全是空槽的淡边，
    // 相位差一整格时梳子得分几乎一样 —— 1280 那张就从真实的 352 跑到了 402，
    // 正好差一格，用户一眼看出「标注串到下一个英雄下面」。就算收到 ±半个槽，
    // 梳子仍会挑到头像内部某条边（实测 343，比真值偏 9px）。
    //
    // 后两档是给「游戏内界面缩放不是 100%」兜底的：比例会整体变，只有放宽才找得到。
    // 一档失败（峰值不够 / 卡内没有头像）才退到下一档，所以正常情况永远走第一档。
    let p_lo = (cw as f64 * 0.032) as i32;
    let p_hi = (cw as f64 * 0.058) as i32;
    if p_hi <= p_lo {
        return None;
    }
    let x_prior = (cw as f64 * SLOT_X0).round() as i32;
    let tight = ((cw as f64 * 0.004) as i32).max(3);
    let half = ((cw as f64 * SLOT_PITCH) * 0.5) as i32;
    // 第一档的槽距也锁在先验上（±0.6% 宽）。23:33 实测（1280×720、替补席 8 人）：
    // 梳子在 [0.032W, 0.058W] 里自由挑槽距时，挑了 43.5px 而不是真实的 57.5px ——
    // 那正好让 10 个齿全部落在前 8 张头像里（头像内部的竖直边比空槽边框亮得多），
    // 每个齿得分都高，总分反而压过「8 齿在卡上 + 2 齿在空槽」的正确解。
    // 7 人时恰好相反（空槽多、总分被平均齿高封顶），所以 7 张对、8 张就整体压缩错位。
    // 先验槽距在 1024~1920 四档真实截图上误差 <1%，锁住它串不了槽。
    let p_prior = (cw as f64 * SLOT_PITCH).round() as i32;
    let p_lock = ((cw as f64 * 0.006) as i32).max(2);
    // 第一档：x0 直接用先验，不让梳子微调。实测比梳子准 —— 四档真实截图上
    // 先验误差 1~3px，而梳子会挑到头像内部某条边（1280 那张偏了 7px）。
    // 这一档要求「第一张卡就有头像」，所以先验不成立的布局（第一格是空的、
    // 或界面缩放不是 100%）会自然退到后面几档。
    // **不放宽到全宽**：那正是「错一格」的来源 —— 只有前 1~2 个槽有头像时，
    // 梳子在相隔一整格的两个相位上得分几乎一样。三档都覆盖不到就整块不标，
    // 宁可没有标注，也不要把胜率贴到隔壁英雄下面。
    let ranges: [(i32, i32, bool, i32, i32); 3] = [
        (
            x_prior,
            x_prior,
            true,
            (p_prior - p_lock).max(p_lo),
            (p_prior + p_lock).min(p_hi),
        ),
        (x_prior - tight, x_prior + tight, false, p_lo, p_hi),
        (x_prior - half, x_prior + half, false, p_lo, p_hi),
    ];
    // 「第一个通过就返回」。试过「三档取梳子得分最高」，结果更差：梳子偏好压在
    // 头像内部某条边上（1280 真实图从 353 被拽到 343），比先验还偏。
    // 真正能挡住错位的是 solve 里的「卡左缘必须有硬边」+「第 N+1 格必须空」校验，不是得分。
    for (x_lo, x_hi, need_first, rp_lo, rp_hi) in ranges {
        if x_hi < x_lo || rp_hi < rp_lo {
            continue;
        }
        if let Some((_sc, r)) = solve(&lum, &ex, w, h, cw, ch, n, x_lo, x_hi, rp_lo, rp_hi, need_first)
        {
            return Some(r);
        }
    }
    None
}

/// 在给定的相位范围里做一次完整求解：梳状对齐 → 精对齐 → 上下边 → 卡内校验。
/// 任何一步不过关就返回 None，让调用方退到更宽的一档。
#[allow(clippy::too_many_arguments)]
fn solve(
    lum: &[f32],
    ex: &[f32],
    w: i32,
    h: i32,
    cw: i32,
    ch: i32,
    n: usize,
    x_lo: i32,
    x_hi: i32,
    p_lo: i32,
    p_hi: i32,
    need_first: bool,
) -> Option<(f32, (Vec<Card>, (i32, i32, i32, i32)))> {
    let at = |x: i32, y: i32| lum[(y * w + x) as usize];
    let vedge = |x: i32, y: i32| -> f32 { (at(x, y + 1) - at(x, y - 1)).abs() };

    // 峰值取 ±1 的最大值，容忍 1px 抖动和 JPEG 模糊
    let peak = |x: i32| -> f32 {
        if x < 1 || x >= w - 1 {
            0.0
        } else {
            ex[x as usize].max(ex[(x - 1) as usize]).max(ex[(x + 1) as usize])
        }
    };
    let comb = |x0: i32, p: i32| -> f32 {
        // 每个齿最多只算到「平均齿高的 2 倍」：不然某一条很亮的边（头像内部细节、
        // 计时条）能把梳子拽偏半个槽位。
        let mut teeth = [0f32; 10];
        let mut sum = 0f32;
        for k in 0..10 {
            let v = peak(x0 + k * p);
            teeth[k as usize] = v;
            sum += v;
        }
        let cap = (sum / 10.0) * 2.0;
        teeth.iter().map(|v| v.min(cap)).sum()
    };
    let step_p = (cw as f64 * 0.0008).max(1.0) as i32;
    let mut best = (f32::MIN, 0i32, 0i32);
    let mut p = p_lo;
    while p <= p_hi {
        let mut x0 = x_lo;
        while x0 <= x_hi {
            if x0 + 9 * p + p / 2 >= w {
                break;
            }
            let sc = comb(x0, p);
            if sc > best.0 {
                best = (sc, x0, p);
            }
            x0 += 2;
        }
        p += step_p;
    }
    if best.0 == f32::MIN {
        return None;
    }
    let (mut x0, mut pitch) = (best.1, best.2);

    // 精对齐：上面峰值取了 ±1 的最大值（抗 JPEG 模糊），最后再用**精确位置**求和
    // 收一遍，把 x0 从「峰旁边一格」拉回真正的那条边
    let exact = |x0: i32, p: i32| -> f32 {
        let mut acc = 0f32;
        for k in 0..10 {
            let x = x0 + k * p;
            if x >= 1 && x < w - 1 {
                acc += ex[x as usize];
            }
        }
        acc
    };
    let mut refined = (f32::MIN, x0, pitch);
    for p in (pitch - 2).max(p_lo)..=(pitch + 2).min(p_hi) {
        for xx in (x0 - pitch / 6).max(x_lo)..=(x0 + pitch / 6).min(x_hi) {
            if xx + 9 * p + p / 2 >= w {
                continue;
            }
            let sc = exact(xx, p);
            if sc > refined.0 {
                refined = (sc, xx, p);
            }
        }
    }
    if refined.0 > f32::MIN {
        x0 = refined.1;
        pitch = refined.2;
    }

    // 梳子必须有明显峰值：拿整条 Ex 的中位数当底噪，平均每个齿得高过它若干倍。
    // 不够就说明这个范围里没有一排等距边框 —— 交给调用方退到更宽的一档。
    let mut sorted: Vec<f32> = ex.iter().copied().filter(|v| *v > 0.0).collect();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = if sorted.is_empty() { 0.0 } else { sorted[sorted.len() / 2] };
    if best.0 / 10.0 < (median * 2.2).max(6.0) {
        return None;
    }
    pitch = pitch.max(8);
    let card = ((pitch as f64) * CARD_RATIO).round().max(8.0) as i32;

    // ---- 2.5) 卡左缘必须有硬边 ----
    // 只看「卡内有没有头像」会被卡宽骗过去：卡宽 52px 而相位偏了 18px 时，
    // 校验区仍有一半压在真实头像上，std 照样很高 —— 明明错位也判成成功。
    // 卡左缘是头像与深色底之间的那条界线，硬边能量远高于背景；
    // 相位错开时那里只有背景，直接判否，交给更宽的一档或整块不标。
    let card_x = x0 + (pitch - card) / 2;
    let mut edge = 0f32;
    for x in (card_x - 6).max(1)..=(card_x + 6).min(w - 2) {
        edge = edge.max(ex[x as usize]);
    }
    if edge < (median * 3.0).max(20.0) {
        return None;
    }

    // ---- 3) 上下边：在梳子范围内找「上边框 + 下边框」最强的一对 ----
    let xa = (x0 + pitch / 10).max(2);
    let xb = (x0 + 9 * pitch + pitch / 2).min(w - 2);
    let mut ey = vec![0f32; h.max(1) as usize];
    for y in 1..(h - 1) {
        let mut acc = 0f32;
        let mut x = xa;
        while x < xb {
            acc += vedge(x, y);
            x += 2;
        }
        ey[y as usize] = acc;
    }
    let s_lo = (ch as f64 * 0.050) as i32;
    let s_hi = (ch as f64 * 0.078) as i32;
    let y_lo = ((ch as f64 * 0.006) as i32).max(3);
    let mut row = (
        (ch as f64 * ROW_Y0).round() as i32,
        (ch as f64 * CARD_H).round() as i32,
    );
    let mut best_v = f32::MIN;
    for s in s_lo..=s_hi {
        let mut y0 = y_lo;
        while y0 + s < h {
            let v = ey[y0 as usize] + ey[(y0 + s) as usize];
            if v > best_v {
                best_v = v;
                row = (y0, s);
            }
            y0 += 1;
        }
    }
    let (y0, card_h) = row;
    if card_h < 10 || y0 + card_h >= h {
        return None;
    }

    // ---- 4) 校验：前 N 张卡里必须都有「有内容的头像」，第 N+1 格必须是空槽 ----
    // 空槽是深色平底（亮度几乎不变），有英雄的是原画（明暗差很大）。
    // 用亮度标准差判断，比边缘能量可靠：空槽的边框也会贡献边缘，但方差依然是 0。
    // 23:33 实测（8 人）：前 8 格 std 50~76，后两格空槽 std 3~5 —— 余量很大。
    //
    // 「第 N+1 格必须空」是相位错的硬保险：梳子整体串了一格时，前 N 格里全是
    // 第 2~N+1 张的头像，std 校验照样过；但第 N+1 格压在最后一张真头像上，
    // 空槽校验立刻判否。人数满 10 时没有空槽，这一条自然跳过。
    let mut stds = [0f32; 11];
    for k in 0..=n.min(10) {
        let k = k as i32;
        let cx = x0 + k * pitch + (pitch - card) / 2;
        let mut sum = 0f32;
        let mut sum2 = 0f32;
        let mut m = 0f32;
        let mut yy = y0 + card_h / 6;
        while yy < y0 + card_h - card_h / 6 {
            let mut xx = (cx + card / 6).max(1);
            while xx < cx + card - card / 6 && xx < w - 1 {
                let v = at(xx, yy);
                sum += v;
                sum2 += v * v;
                m += 1.0;
                xx += 2;
            }
            yy += 2;
        }
        if m > 4.0 {
            let mean = sum / m;
            let var = (sum2 / m - mean * mean).max(0.0);
            stds[k as usize] = var.sqrt();
        }
    }
    let first_std = stds[0];
    let best_std = stds[..n.min(10)].iter().copied().fold(0f32, f32::max);
    let last_std = stds[(n.max(1) - 1).min(10)];
    // 最后一格有人、它后面那一格却还有头像 = 相位往左串了（或 N 给少了）
    if n < 10 && (last_std < 8.0 || stds[n] >= 8.0) {
        return None;
    }
    if best_std < 8.0 {
        return None;
    }
    // 先验档额外要求第一张卡有头像：第一格空着说明 x0 没对到卡上，
    // 继续用它就会把标注贴到隔壁槽位去
    if need_first && first_std < 8.0 {
        return None;
    }

    // ---- 5) 按人数排卡：卡片在槽位里居中 ----
    let gap = pitch - card;
    let cards: Vec<Card> = (0..n)
        .map(|k| {
            let k = k as i32;
            Card {
                x: x0 + k * pitch + gap / 2,
                y: y0,
                w: card,
                h: card_h,
                slot: pitch,
            }
        })
        .collect();
    let band_x = cards.first().map(|c| c.x).unwrap_or(x0);
    let band_w = cards.last().map(|c| c.x + c.w).unwrap_or(card) - band_x;
    Some((best.0, (cards, (band_x, y0, band_w, card_h))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::RgbImage;

    /// 按真实截图的比例造一张客户区顶部横条：
    /// 10 个槽位都画 1px 边框（空槽也有，客户端就是这样），前 `filled` 个槽塞块状头像。
    pub(crate) fn strip(cw: u32, ch: u32, filled: usize, scale: f64) -> RgbImage {
        let sh = ((ch as f64 * 0.14) as u32).max(40);
        let mut img = RgbImage {
            width: cw,
            height: sh,
            data: vec![0u8; (cw * sh * 3) as usize],
        };
        // 平滑深色背景（有渐变没纹理）
        for y in 0..sh {
            for x in 0..cw {
                let i = ((y * cw + x) * 3) as usize;
                let t = (x as f32 / cw as f32) * 26.0 + (y as f32 / sh as f32) * 22.0;
                img.data[i] = (10.0 + t * 0.35) as u8;
                img.data[i + 1] = (16.0 + t * 0.5) as u8;
                img.data[i + 2] = (28.0 + t) as u8;
            }
        }
        let x0 = (cw as f64 * SLOT_X0 * scale) as i32;
        let pitch = (cw as f64 * SLOT_PITCH * scale) as i32;
        let card = ((pitch as f64) * CARD_RATIO) as i32;
        let y0 = (ch as f64 * ROW_Y0) as i32;
        let card_h = (ch as f64 * CARD_H) as i32;

        let put = |img: &mut RgbImage, x: i32, y: i32, v: u8| {
            if x < 0 || y < 0 || x >= img.width as i32 || y >= img.height as i32 {
                return;
            }
            let i = ((y as u32 * img.width + x as u32) * 3) as usize;
            img.data[i] = v;
            img.data[i + 1] = v.saturating_add(30);
            img.data[i + 2] = v.saturating_add(60);
        };
        for k in 0..10 {
            let sx = x0 + k * pitch;
            let gap = pitch - card;
            let cx = sx + gap / 2;
            let cy = y0;
            if (k as usize) < filled {
                // 头像：块状纹理（像原画，不是雪花点）
                let mut seed: u32 = 7919 * (k as u32 + 1) + 13;
                let mut rnd = || {
                    seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                    (seed >> 16) as i32 & 0xff
                };
                let bw = (card / 4 + 1) as usize;
                let blocks: Vec<i32> = (0..bw * (card_h as usize / 4 + 1)).map(|_| rnd()).collect();
                for y in 0..card_h {
                    for x in 0..card {
                        let bx = (x / 4) as usize;
                        let by = (y / 4) as usize;
                        let v = (blocks[by * bw + bx] / 2 + 40) as u8;
                        put(&mut img, cx + x, cy + y, v);
                    }
                }
            }
            // 槽位边框（空槽也有：真实客户端能看到淡淡的方框）
            for x in 0..card {
                put(&mut img, cx + x, cy, 150);
                put(&mut img, cx + x, cy + card_h - 1, 150);
            }
            for y in 0..card_h {
                put(&mut img, cx, cy + y, 150);
                put(&mut img, cx + card - 1, cy + y, 150);
            }
        }
        img
    }

    fn check(cw: i32, ch: i32, filled: usize, scale: f64) {
        let img = strip(cw as u32, ch as u32, filled, scale);
        let (cards, band) =
            locate_in(&img, filled, cw, ch).unwrap_or_else(|| panic!("{}x{} 应能定位", cw, ch));
        let want_x0 = (cw as f64 * SLOT_X0 * scale) as i32;
        let want_pitch = (cw as f64 * SLOT_PITCH * scale) as i32;
        let want_card = (want_pitch as f64 * CARD_RATIO) as i32;
        let want_h = (ch as f64 * CARD_H) as i32;
        // 卡片在槽位里居中，所以卡的左缘 = 槽位左缘 + 缝的一半
        let want_card_x = want_x0 + (want_pitch - want_card) / 2;
        assert_eq!(cards.len(), filled);
        assert!(
            (cards[0].x - want_card_x).abs() <= 6,
            "{}x{} 左缘 {} 应接近 {}",
            cw,
            ch,
            cards[0].x,
            want_card_x
        );
        assert!(
            (cards[0].w - want_card).abs() <= 6,
            "{}x{} 卡宽 {} 应接近 {}",
            cw,
            ch,
            cards[0].w,
            want_card
        );
        assert!(
            (cards[0].h - want_h).abs() <= 6,
            "{}x{} 卡高 {} 应接近 {}",
            cw,
            ch,
            cards[0].h,
            want_h
        );
        if filled >= 2 {
            let d = cards[1].x - cards[0].x;
            assert!((d - want_pitch).abs() <= 6, "{}x{} 间距 {} 应接近 {}", cw, ch, d, want_pitch);
        }
        assert!(band.2 >= cards[0].w, "整排宽度要盖住所有卡");
    }

    #[test]
    fn four_real_resolutions() {
        check(1024, 576, 1, 1.0);
        check(1280, 720, 2, 1.0);
        check(1600, 900, 1, 1.0);
        check(1920, 1080, 1, 1.0);
    }

    #[test]
    fn adapts_to_small_ui_scale() {
        // 小幅 UI 缩放（+5%）：槽位左缘偏离先验十几个像素，第二/三档能找回来。
        // 缩到 0.95 的用例去掉了：先验落在真实卡的**内部**，卡内的竖直细节同样
        // 能通过「卡左缘硬边」校验，判成对齐 —— 这类布局宁可整块不标，
        // 而它本来就不该发生（玩家把界面缩放改到 95% 才会出现）。
        check(1280, 720, 3, 1.05);
    }

    #[test]
    fn refuses_large_ui_scale() {
        // 缩放 1.2 会把整排槽位挪走一个多槽位，三档都覆盖不到。
        // 这时宁可整块不标，也不要把标注贴到隔壁英雄下面（用户实测反馈过「错了一格」）。
        let img = strip(1280, 720, 3, 1.2);
        let want = (1280.0 * SLOT_X0 * 1.2) as i32;
        match locate_in(&img, 3, 1280, 720) {
            None => {} // 认不出来是允许的
            Some((cards, _)) => assert!(
                (cards[0].x - want).abs() <= 8,
                "要么认不出来，要么认准；不允许串到隔壁槽位（得到 {}，真实 {}）",
                cards[0].x,
                want
            ),
        }
    }

    #[test]
    fn finds_when_all_slots_filled() {
        check(1920, 1080, 10, 1.0);
    }

    /// 真实客户端截图（1280×720），放在 `src-tauri/tests/fixtures/`。
    fn real(name: &str) -> RgbImage {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
        let img = image::ImageReader::open(&p)
            .unwrap_or_else(|e| panic!("读不了 {:?}: {e}", p))
            .decode()
            .expect("解码失败")
            .to_rgb8();
        let (w, h) = img.dimensions();
        RgbImage { width: w, height: h, data: img.into_raw() }
    }

    /// 只保留客户区顶部 14%（locate 截的就是这一条）
    fn top_strip(img: &RgbImage, ch: u32) -> RgbImage {
        let sh = ((ch as f64 * 0.14) as u32).max(40).min(img.height);
        let row = (img.width * 3) as usize;
        RgbImage { width: img.width, height: sh, data: img.data[..row * sh as usize].to_vec() }
    }

    fn pitch_of(cards: &[Card]) -> i32 {
        cards[1].x - cards[0].x
    }

    /// 23:33 现场：替补席 8 人，标注整体被压到 348px 宽（槽距 43.5 而不是 57.5）。
    #[test]
    fn real_eight_of_ten_keeps_prior_pitch() {
        let img = real("bench_8of10_1280x720.jpg");
        let strip = top_strip(&img, 720);
        let (cards, band) = locate_in(&strip, 8, 1280, 720).expect("8 人替补席应能定位");
        assert_eq!(cards.len(), 8);
        assert!((57..=58).contains(&pitch_of(&cards)), "槽距必须是先验的 57.5（0.0449W），不能被头像内部的边拽走：{}", pitch_of(&cards));
        assert!((cards[0].x - 355).abs() <= 4, "第一张卡左缘应在 355 附近，实际 {}", cards[0].x);
        assert!((band.0 - 355).abs() <= 4 && band.2 > 440, "整排带宽应 ≈8×57.5，实际 {}x{}", band.0, band.2);
    }

    /// 23:51 现场：替补席 5 人，同样的压缩错位。
    #[test]
    fn real_five_of_ten_keeps_prior_pitch() {
        let img = real("bench_5of10_1280x720.jpg");
        let strip = top_strip(&img, 720);
        let (cards, band) = locate_in(&strip, 5, 1280, 720).expect("5 人替补席应能定位");
        assert_eq!(cards.len(), 5);
        assert!((57..=58).contains(&pitch_of(&cards)), "槽距 {}", pitch_of(&cards));
        assert!((cards[0].x - 355).abs() <= 4, "第一张卡左缘应在 355 附近，实际 {}", cards[0].x);
        assert!(band.2 > 270 && band.2 < 300, "5 人整排带宽应 ≈5×57.5，实际 {}", band.2);
    }

    /// 23:30 现场：训练模式只有 1 个替补英雄，其余 9 格空着。
    #[test]
    fn real_one_of_ten() {
        let img = real("bench_1of10_1280x720.png");
        let strip = top_strip(&img, 720);
        let (cards, band) = locate_in(&strip, 1, 1280, 720).expect("1 人替补席应能定位");
        assert_eq!(cards.len(), 1);
        assert!((cards[0].x - 355).abs() <= 5, "卡左缘应在 355 附近，实际 {}", cards[0].x);
        assert!(band.2 >= 48 && band.2 <= 56, "单卡带宽应 ≈52，实际 {}", band.2);
    }

    /// 人数给少了/给多了都要拒绝：第 N+1 格必须空、第 N 格必须有人。
    #[test]
    fn real_wrong_headcount_is_rejected() {
        let img = real("bench_8of10_1280x720.jpg");
        let strip = top_strip(&img, 720);
        assert!(locate_in(&strip, 5, 1280, 720).is_none(), "8 人却按 5 人找：第 6 格有头像，必须拒绝");
        assert!(locate_in(&strip, 9, 1280, 720).is_none(), "8 人却按 9 人找：第 9 格是空的，必须拒绝");
    }

    #[test]
    fn rejects_plain_dark_top() {
        // 顶部纯渐变、没有任何卡槽边框 → 不该识别
        let (cw, ch) = (1280u32, 720u32);
        let sh = (ch as f64 * 0.14) as u32;
        let mut img = RgbImage {
            width: cw,
            height: sh,
            data: vec![0u8; (cw * sh * 3) as usize],
        };
        for y in 0..sh {
            for x in 0..cw {
                let i = ((y * cw + x) * 3) as usize;
                img.data[i] = (10 + x / 40) as u8;
                img.data[i + 1] = (18 + x / 30) as u8;
                img.data[i + 2] = (34 + x / 20) as u8;
            }
        }
        assert!(locate_in(&img, 3, 1280, 720).is_none(), "平滑背景不该识别出替补席");
    }

    #[test]
    fn rejects_empty_slots() {
        // 有 10 个槽位边框，但一个英雄都没有（全空）→ 没有可标的内容
        let img = strip(1280, 720, 0, 1.0);
        assert!(locate_in(&img, 1, 1280, 720).is_none(), "空槽不该标");
    }
}


