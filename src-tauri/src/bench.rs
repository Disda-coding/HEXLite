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
#[derive(Clone, Copy, Debug, serde::Serialize)]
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
    let vedge = |x: i32, y: i32| -> f32 { (at(x, y + 1) - at(x, y - 1)).abs() };

    // ---- 1) 竖直边能量 Ex[x]：卡槽左右边框 ----
    let y_a = ((ch as f64 * 0.006) as i32).max(1);
    let y_b = ((ch as f64 * 0.085) as i32).min(h - 2);
    if y_b <= y_a {
        return None;
    }
    let mut ex = vec![0f32; w.max(1) as usize];
    for x in 1..(w - 1) {
        let mut s = 0f32;
        let mut y = y_a;
        while y < y_b {
            s += hist(x, y);
            y += 2;
        }
        ex[x as usize] = s;
    }

    // ---- 2) 梳状对齐：找到槽距 p 与左缘 x0，让 10 个格子的竖直边能量最大 ----
    let p_lo = (cw as f64 * 0.032) as i32;
    let p_hi = (cw as f64 * 0.058) as i32;
    let x_lo = (cw as f64 * 0.215) as i32;
    let x_hi = (cw as f64 * 0.360) as i32;
    if p_hi <= p_lo || x_hi <= x_lo {
        return None;
    }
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
        // 计时条）能把梳子拽偏半个槽位 —— 真实截图里 1280 那张就是这么跑偏的。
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
            let s = comb(x0, p);
            if s > best.0 {
                best = (s, x0, p);
            }
            x0 += 2;
        }
        p += step_p;
    }
    let (mut x0, mut pitch) = (best.1, best.2);

    // 精对齐：上面峰值取了 ±1 的最大值（抗 JPEG 模糊），最后再用**精确位置**求和
    // 收一遍，把 x0 从「峰旁边一格」拉回真正的那条边
    let exact = |x0: i32, p: i32| -> f32 {
        let mut s = 0f32;
        for k in 0..10 {
            let x = x0 + k * p;
            if x >= 1 && x < w - 1 {
                s += ex[x as usize];
            }
        }
        s
    };
    let mut refined = (f32::MIN, x0, pitch);
    for p in (pitch - 2).max(p_lo)..=(pitch + 2).min(p_hi) {
        for xx in (x0 - pitch / 4).max(1)..=(x0 + pitch / 4) {
            if xx + 9 * p + p / 2 >= w {
                continue;
            }
            let s = exact(xx, p);
            if s > refined.0 {
                refined = (s, xx, p);
            }
        }
    }
    x0 = refined.1;
    pitch = refined.2;

    // 梳子必须有明显峰值：拿整条 Ex 的中位数当底噪，平均每个齿得高过它若干倍
    let mut sorted: Vec<f32> = ex.iter().copied().filter(|v| *v > 0.0).collect();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = if sorted.is_empty() {
        0.0
    } else {
        sorted[sorted.len() / 2]
    };
    if best.0 / 10.0 < (median * 2.2).max(6.0) {
        // 边框太淡（截图糊了 / UI 皮肤不同）→ 退回按比例的梳子，别整块不标
        x0 = (cw as f64 * SLOT_X0).round() as i32;
        pitch = (cw as f64 * SLOT_PITCH).round() as i32;
    }
    pitch = pitch.max(8);
    let card = ((pitch as f64) * CARD_RATIO).round().max(8.0) as i32;

    // ---- 3) 上下边：在梳子范围内找「上边框 + 下边框」最强的一对 ----
    let xa = (x0 + pitch / 10).max(2);
    let xb = (x0 + 9 * pitch + pitch / 2).min(w - 2);
    let mut ey = vec![0f32; h.max(1) as usize];
    for y in 1..(h - 1) {
        let mut s = 0f32;
        let mut x = xa;
        while x < xb {
            s += vedge(x, y);
            x += 2;
        }
        ey[y as usize] = s;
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

    // ---- 4) 校验：前 N 张卡里至少要有「有内容的头像」 ----
    // 空槽是深色平底（亮度几乎不变），有英雄的是原画（明暗差很大）。
    // 用亮度标准差判断，比边缘能量可靠：空槽的边框也会贡献边缘，但方差依然是 0。
    let mut best_std = 0f32;
    for k in 0..n.min(3) {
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
            best_std = best_std.max(var.sqrt());
        }
    }
    if best_std < 8.0 {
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
    Some((cards, (band_x, y0, band_w, card_h)))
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
    fn adapts_to_ui_scale() {
        // 客户端 UI 缩放到 1.2 / 0.85 倍（槽距变宽变窄），梳子要跟着对齐
        check(1280, 720, 3, 1.2);
        check(1920, 1080, 2, 0.85);
    }

    #[test]
    fn finds_when_all_slots_filled() {
        check(1920, 1080, 10, 1.0);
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

