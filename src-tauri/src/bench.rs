//! 大乱斗选人界面「替补席」定位：底部那一排候选英雄卡，标胜率用。
//!
//! 为什么不写死坐标：替补席的位置和卡片大小随客户端分辨率、人数、UI 缩放变化，
//! 写死一组数字换个分辨率就全偏。这里只依赖两条稳定事实：
//!   1) 它在客户区底部，是一排彩色方块（彩色饱和度明显高于周围深色 UI）；
//!   2) 同一排里卡片等距排列。
//! 于是先找「最彩色的一条横带」，再找这条带里彩色像素的横向跨度，最后按人数等分。
//! 单张卡偏暗（比如黑底英雄）也不影响 —— 等分用的是整排的跨度，不是逐卡检测。

use crate::capture::capture_rect;

/// 一张替补卡（物理像素，**相对整排带的左上角**，方便直接铺进浮窗）
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct Card {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// 在客户区底部找出替补席：返回（每张卡的矩形, 整排的带矩形）。
/// `n` 是替补人数（LCU 给的数量），定位失败返回 None。
pub fn locate(cx: i32, cy: i32, cw: i32, ch: i32, n: usize) -> Option<(Vec<Card>, (i32, i32, i32, i32))> {
    if n == 0 || cw < 320 || ch < 240 {
        return None;
    }
    // 只截客户区底部 40%：上面是英雄列表/中间面板，替补席一定在底部
    let strip_top = (ch as f64 * 0.60) as i32;
    let sy = cy + strip_top;
    let sh = ch - strip_top;
    let img = capture_rect(cx, sy, cw, sh).ok()?;
    let (cards, band) = locate_in(&img, n)?;
    // 带矩形换算回屏幕坐标（客户区左上角 + 截图偏移）
    Some((cards, (cx + band.0, sy + band.1, band.2, band.3)))
}

/// 纯计算版本（给测试用）：输入客户区底部横条，返回（卡矩形, 带矩形），
/// 坐标都相对这张图的左上角。
pub fn locate_in(img: &crate::capture::RgbImage, n: usize) -> Option<(Vec<Card>, (i32, i32, i32, i32))> {
    let (cw, sh) = (img.width as i32, img.height as i32);
    if n == 0 || cw < 320 || sh < 60 {
        return None;
    }

    // 降到 320 列做统计（每格 ≈ cw/320 像素）
    const COLS: usize = 320;
    let cols = COLS.min(cw as usize);
    let rows = ((sh as f64) * cols as f64 / cw as f64).round().max(8.0) as usize;
    let mut sat = vec![0u16; cols * rows];
    let mut peak = 0u16;
    for ry in 0..rows {
        let py = (ry as f64 * sh as f64 / rows as f64) as usize;
        for rx in 0..cols {
            let px = (rx as f64 * cw as f64 / cols as f64) as usize;
            let i = (py * img.width as usize + px) * 3;
            let (r, g, b) = (img.data[i] as u16, img.data[i + 1] as u16, img.data[i + 2] as u16);
            let s = r.max(g).max(b) - r.min(g).min(b);
            sat[ry * cols + rx] = s;
            if s > peak {
                peak = s;
            }
        }
    }
    if peak < 40 {
        return None; // 整片都是灰的，肯定不是选人界面
    }
    // 彩色阈值：取峰值的 45%，既不会被深色背景带偏，也不会因为某个英雄原画偏灰就漏
    let th = (peak as f64 * 0.45) as u16;

    // ---- 1) 找横带：每一行里彩色像素的占比，取最长的一段连续高分 ----
    let row_fill: Vec<usize> = (0..rows)
        .map(|ry| (0..cols).filter(|rx| sat[ry * cols + rx] >= th).count())
        .collect();
    let row_max = *row_fill.iter().max().unwrap_or(&0);
    if row_max < cols / 12 {
        return None;
    }
    let row_th = (row_max as f64 * 0.35) as usize;
    let mut best: Option<(usize, usize)> = None;
    let mut run: Option<usize> = None;
    for ry in 0..=rows {
        let on = ry < rows && row_fill[ry] >= row_th;
        match (on, run) {
            (true, None) => run = Some(ry),
            (false, Some(s)) => {
                let len = ry - s;
                if best.map_or(true, |(bs, be)| len > be - bs) {
                    best = Some((s, ry));
                }
                run = None;
            }
            _ => {}
        }
    }
    let (band0, band1) = best?;
    let band_h = band1 - band0;
    // 卡片高度应该落在客户区高度的 3%~18% 之间，超了说明抓到的不是替补席
    if (band_h as f64) < rows as f64 * 0.03 || (band_h as f64) > rows as f64 * 0.35 {
        return None;
    }

    // ---- 2) 找横向跨度：带内每列彩色像素占比，取最长的一段（允许卡片之间的小缝）----
    let col_fill: Vec<usize> = (0..cols)
        .map(|rx| (band0..band1).filter(|ry| sat[ry * cols + rx] >= th).count())
        .collect();
    let col_th = (band_h as f64 * 0.35).max(1.0) as usize;
    let gap_allow = ((cols as f64 * 0.012) as usize).max(1); // ≈ 12px 的卡间缝
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < cols {
        if col_fill[i] >= col_th {
            let s = i;
            let mut last = i;
            let mut j = i + 1;
            while j < cols {
                if col_fill[j] >= col_th {
                    last = j;
                    j += 1;
                } else if j - last <= gap_allow {
                    j += 1;
                } else {
                    break;
                }
            }
            spans.push((s, last + 1));
            i = j;
        } else {
            i += 1;
        }
    }
    // 取最宽的一段作为整排（其余多半是按钮/文字）
    let (c0, c1) = *spans.iter().max_by_key(|(a, b)| b - a)?;
    let span_cells = c1 - c0;
    if span_cells < cols / 8 {
        return None;
    }

    // ---- 3) 按人数等分 ----
    let to_px = |cell: usize| (cell as f64 * cw as f64 / cols as f64) as i32;
    let span_x0 = to_px(c0);
    let span_w = to_px(c1) - span_x0;
    let band_y = (band0 as f64 * sh as f64 / rows as f64) as i32;
    let band_px_h = ((band1 - band0) as f64 * sh as f64 / rows as f64) as i32;
    if band_px_h < 20 || span_w < 120 {
        return None;
    }
    let slot = span_w as f64 / n as f64;
    // 卡片本体比等分格子窄一点（格子含缝），留 8% 给缝
    let card_w = (slot * 0.92).round().max(12.0) as i32;
    let cards: Vec<Card> = (0..n)
        .map(|k| {
            let off = (k as f64 * slot + slot * 0.04).round() as i32;
            Card {
                x: off,
                y: 0,
                w: card_w.min(span_w - off),
                h: band_px_h,
            }
        })
        .collect();
    Some((cards, (span_x0, band_y, span_w, band_px_h)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::RgbImage;

    /// 造一张「客户区底部横条」：深色底 + 一排彩色方块
    fn strip(w: u32, h: u32, n: usize, card: i32, gap: i32, y: i32) -> RgbImage {
        let mut img = RgbImage { width: w, height: h, data: vec![0u8; (w * h * 3) as usize] };
        for i in 0..(w * h) as usize {
            img.data[i * 3] = 18;
            img.data[i * 3 + 1] = 20;
            img.data[i * 3 + 2] = 25;
        }
        let span = n as i32 * card + (n as i32 - 1) * gap;
        let x0 = (w as i32 - span) / 2;
        // 每张卡一个明显不同的颜色，模拟英雄原画
        let palette = [
            (210, 120, 60), (60, 150, 210), (190, 70, 120), (90, 190, 120), (200, 180, 60),
            (120, 90, 210), (230, 130, 160), (70, 170, 190), (170, 160, 90), (140, 200, 220),
        ];
        for k in 0..n {
            let cx0 = x0 + k as i32 * (card + gap);
            let (cr, cg, cb) = palette[k % palette.len()];
            for yy in y..(y + card).min(h as i32) {
                for xx in cx0..(cx0 + card).min(w as i32) {
                    if xx < 0 {
                        continue;
                    }
                    let i = ((yy as u32 * w + xx as u32) * 3) as usize;
                    // 卡片内部加点明暗，像原画而不是纯色块
                    let shade = (((xx - cx0) + (yy - y)) % 24) as f32 / 24.0;
                    img.data[i] = (cr as f32 * (0.75 + shade * 0.25)) as u8;
                    img.data[i + 1] = (cg as f32 * (0.75 + shade * 0.25)) as u8;
                    img.data[i + 2] = (cb as f32 * (0.75 + shade * 0.25)) as u8;
                }
            }
        }
        img
    }

    #[test]
    fn finds_nine_bench_cards() {
        // 1920 客户区的底部 40% = 1920×432；9 张 62px 卡、缝 10，水平居中
        let img = strip(1920, 432, 9, 62, 10, 300);
        let (cards, band) = locate_in(&img, 9).expect("应能识别到替补席");
        assert_eq!(cards.len(), 9);
        // 整排宽度：9*62 + 8*10 = 638
        assert!((band.2 - 638).abs() < 20, "整排宽度 {} 应接近 638", band.2);
        // 高度就是卡片高度（±6px，降采样误差）
        assert!((band.3 - 62).abs() <= 6, "整排高度 {} 应接近 62", band.3);
        // 每张卡的中心应该落在真实卡片中心 ±8px 内
        let span = 9 * 62 + 8 * 10;
        let x0 = (1920 - span) / 2;
        for (k, c) in cards.iter().enumerate() {
            let want = x0 + k as i32 * (62 + 10) + 31 - band.0;
            let got = c.x + c.w / 2;
            assert!((got - want).abs() <= 8, "第 {} 张卡中心 {} 应接近 {}", k, got, want);
        }
    }

    #[test]
    fn works_at_low_resolution() {
        // 1024×576 客户区，底部 40% = 230；5 张 40px 卡、缝 6
        let img = strip(1024, 230, 5, 40, 6, 150);
        let (cards, band) = locate_in(&img, 5).expect("低分辨率也应识别");
        assert_eq!(cards.len(), 5);
        assert!((band.3 - 40).abs() <= 5, "高度 {} 应接近 40", band.3);
    }

    #[test]
    fn ignores_single_wide_button() {
        // 深色底 + 一条很宽的纯色条（模拟按钮），另加 9 张更窄的卡
        let mut img = strip(1920, 432, 9, 62, 10, 300);
        for yy in 40..90 {
            for xx in 0..1920 {
                let i = ((yy * 1920 + xx) * 3) as usize;
                img.data[i] = 40;
                img.data[i + 1] = 40;
                img.data[i + 2] = 42;
            }
        }
        let (cards, _band) = locate_in(&img, 9).expect("应仍然找到替补席");
        assert_eq!(cards.len(), 9);
    }

    #[test]
    fn rejects_plain_dark_strip() {
        let img = RgbImage { width: 1280, height: 288, data: vec![24u8; 1280 * 288 * 3] };
        assert!(locate_in(&img, 5).is_none(), "全灰的条不该识别出替补席");
    }
}
