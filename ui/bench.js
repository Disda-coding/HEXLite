// 替补席标注渲染：只画 Rust 算好的位置，不做识别、不发请求。
//
// 自适应规则（任何客户端分辨率、任何人数都不许溢出/叠字）：
//   1) 徽章宽度**永远等于卡片宽度**（左右各让 1px）—— 卡片之间本来就有缝，
//      相邻徽章不可能叠在一起；
//   2) 先试一行「51.8% T1」；用 canvas 量文字，放不下就缩字号；
//   3) 缩到 8.5px 仍放不下 → 换两行「51.8% / T1」；
//   4) 两行仍放不下（超窄卡）→ 继续缩到 7px，兜底去掉 % 保证不溢出；
//   5) 卡片下方还有空间时（Rust 量过），标注放到卡片下面，不挡头像。
(function () {
  const T = window.__TAURI__;
  const root = document.getElementById('root');
  const cv = document.createElement('canvas');
  const ctx = cv.getContext('2d');

  function esc(s) {
    return String(s == null ? '' : s).replace(/[&<>"']/g, (m) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[m]));
  }
  function textW(s, fs) {
    ctx.font = `800 ${fs}px "Bahnschrift","DIN Condensed","Microsoft YaHei UI",sans-serif`;
    return ctx.measureText(s).width;
  }
  function cls(wr) {
    const p = wr * 100;
    return p >= 54 ? 'hi' : p >= 51 ? 'good' : p >= 49 ? 'mid' : 'low';
  }

  let lastSig = '';

  /// 返回 {w, hgt, fs, two, dropPct}；maxH 是这块徽章能用的高度
  function layout(card, maxH) {
    const w = Math.max(8, Math.round(card.w - 2));
    if (w < 8 || maxH < 9) return null;
    const pct = (card.wr * 100).toFixed(1) + '%';
    const tier = card.tier ? String(card.tier) : '';
    const pad = w >= 40 ? 6 : 3;

    // ---- 一行 ----
    const fsMax1 = Math.min(20, maxH * 0.62);
    for (let fs = fsMax1; fs >= 8.5; fs -= 0.5) {
      const need = tier
        ? textW(pct, fs) + textW(tier, fs * 0.8) + 6 + pad + 5
        : textW(pct, fs) + pad;
      if (need <= w - 1) {
        return { w, hgt: Math.min(Math.round(maxH), Math.round(fs * 1.45) + 5), fs, tierFs: fs * 0.8, two: false };
      }
    }

    // ---- 两行 ----
    const fsMax2 = Math.min(13, maxH / 2.2);
    for (let fs = fsMax2; fs >= 7; fs -= 0.5) {
      const okMain = textW(pct, fs) + 2 <= w;
      const okTier = !tier || textW(tier, fs * 0.82) + 2 <= w;
      if (okMain && okTier) {
        return { w, hgt: Math.min(Math.round(maxH), Math.round(fs * 2.2) + 3), fs, tierFs: fs * 0.82, two: true };
      }
    }
    // ---- 兜底：去掉 % ----
    const fs = 7;
    return { w, hgt: Math.min(Math.round(maxH), 18), fs, tierFs: fs * 0.82, two: true, dropPct: true };
  }

  function render(p) {
    const cards = (p && p.cards) || [];
    if (T && T.core) {
      try {
        Promise.resolve(T.core.invoke('ui_debug', { msg: `bench render n=${cards.length} below=${(p && p.below) || 0}` })).catch(() => {});
      } catch (e) {}
    }
    if (!cards.length) { root.innerHTML = ''; lastSig = ''; return; }
    const below = Number(p.below || 0);       // > 0：标注放在卡片下方（不压头像）
    const bandH = Number(p.bandH || 0);
    const sig = JSON.stringify([cards.map((c) => [c.x, c.w, c.h, Math.round(c.wr * 1000), c.tier]), below]);
    if (sig === lastSig) return;
    lastSig = sig;

    root.innerHTML = cards
      .map((c) => {
        const maxH = below > 0 ? below - 2 : Math.min(34, Math.round(c.h * 0.46));
        const L = layout(c, maxH);
        if (!L) return '';
        const pct = L.dropPct ? (c.wr * 100).toFixed(0) : (c.wr * 100).toFixed(1) + '%';
        // 百分号单独包一层：小一号、压暗，数字仍按整串宽度量过，只会更宽松不会溢出
        const pctHtml = L.dropPct ? pct : pct.replace('%', '<em>%</em>');
        const tier = c.tier ? `<i style="font-size:${L.tierFs.toFixed(1)}px">${esc(c.tier)}</i>` : '';
        const top = below > 0 ? bandH + 2 : Math.round(c.h - L.hgt);
        const style =
          `left:${Math.round(c.x + 1)}px;top:${Math.round(top)}px;` +
          `width:${L.w}px;height:${L.hgt}px;font-size:${L.fs.toFixed(1)}px`;
        return `<div class="tag ${cls(c.wr)}${L.two ? ' two' : ''}" style="${style}">` +
          `<b>${pctHtml}</b>${tier}</div>`;
      })
      .join('');
  }

  if (T && T.event) {
    T.event.listen('bench-labels', (ev) => {
      const p = typeof ev.payload === 'string' ? JSON.parse(ev.payload) : ev.payload;
      render(p);
    });
  }
  // 告诉 Rust「页面已就绪」：WebView2 初始化晚于第一次 emit 时，事件会丢，
  // 拿不到 payload 就是一片透明（用户看到的就是「没标注」）
  if (T && T.core) {
    try { Promise.resolve(T.core.invoke('bench_ready')).catch(() => {}); } catch (e) {}
  }
  document.addEventListener('contextmenu', (e) => e.preventDefault());
})();
