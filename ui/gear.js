(function () {
  const T = window.__TAURI__;
  const nameEl = document.getElementById('gName');
  const wrEl = document.getElementById('gWr');
  const wr2El = document.getElementById('gWr2');
  const modeEl = document.getElementById('gMode');
  const hintEl = document.getElementById('gHint');
  const dlEl = document.getElementById('gDl');
  const metaEl = document.getElementById('gMeta');
  const itsEl = document.getElementById('its');
  // 底色不透明度：控制台滑块改完由 Rust 下发；页面首次加载主动读一次设置，
  // 否则事件早于页面就绪就会被丢掉，表现为「拖了没反应，重启才生效」。
  function applyAlpha(v) {
    const a = Math.min(1, Math.max(0.3, Number(v)));
    if (!isFinite(a)) return;
    document.documentElement.style.setProperty('--gear-alpha', String(a));
  }
  if (T && T.core && T.core.invoke) {
    T.core.invoke('get_state')
      .then((r) => {
        const a = r && r.settings && r.settings.gear_alpha;
        if (a != null) applyAlpha(a);
      })
      .catch(() => {});
  }

  let lastSig = '';
  // 内容缩放系数：Rust 下发的已是 game_scale × 0.75（出装窗整体缩 25%），
  // 这里用同一个值 zoom 内容，窗口尺寸和内容才会完全贴合。
  // 低分辨率下 0.6×0.75=0.45，所以下限放宽到 0.35，别被旧 clamp(0.5) 截断。
  // 上报高度时用 scrollHeight（未缩放的 CSS px），不要再除 scale。
  let gs = 1;
  function applyScale(v) {
    const s = Math.min(2.5, Math.max(0.35, Number(v) || 1));
    if (Math.abs(s - gs) < 0.001) return;
    gs = s;
    document.documentElement.style.setProperty('--gs', String(s));
    requestAnimationFrame(fitToContent);
  }

  function esc(s) {
    return String(s == null ? '' : s).replace(/[&<>"']/g, (m) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[m]));
  }
  function pct2(v) { return v == null ? '—' : (v * 100).toFixed(2) + '%'; }
  function pct1(v) { return v == null ? '—' : (v * 100).toFixed(1) + '%'; }
  function games(g) {
    if (!g) return '0 局';
    if (g >= 1e4) return (g / 1e4).toFixed(2) + ' 万局';
    return g + ' 局';
  }

  // 数据里有的全部五件套路线（routes，按胜率降序）：
  // ←/→ 在全部路线间循环，↑ 回胜率最高（wr_idx = 0），↓ 回出场率最高（pr_idx）；Rust 轮询后下发 sel。
  function render(d) {
    if (!d || !d.hero) return;
    const routes = Array.isArray(d.routes) && d.routes.length
      ? d.routes
      : [d.wr_order, d.pr_order].filter(Boolean);
    const len = routes.length;
    let sel = Number(d.sel);
    if (!Number.isFinite(sel) || sel < 0 || sel >= len) sel = 0;
    const wrIdx = Number.isFinite(Number(d.wr_idx)) ? Math.max(0, Math.min(len - 1, Number(d.wr_idx))) : 0;
    const prIdx = Number.isFinite(Number(d.pr_idx)) && len ? Math.max(0, Math.min(len - 1, Number(d.pr_idx))) : -1;
    const o = len ? routes[sel] : null;
    const hw = d.hero.wr;
    const sig = String(d.hero.id) + '#' + sel + '/' + len + '#' + (o ? o.wr.toFixed(4) + '/' + (o.pr != null ? o.pr.toFixed(4) : '') + '/' + o.games : 'none') + '#' + (d.patch || '');
    if (sig === lastSig) return;
    lastSig = sig;

    if (modeEl) {
      const tag = sel === wrIdx ? '胜率最高' : (sel === prIdx ? '出场率最高' : '出装');
      modeEl.textContent = len > 1 ? `${tag} ${sel + 1}/${len}` : tag;
    }
    if (hintEl) hintEl.style.display = len > 1 ? '' : 'none';
    nameEl.textContent = d.hero.name || '未识别';
    wrEl.textContent = hw != null ? `全网 ${pct1(hw)}` + (d.hero.tier ? ` · ${d.hero.tier}` : '') : '';

    if (!o || !o.ids || !o.ids.length) {
      wr2El.textContent = '—';
      dlEl.textContent = '';
      metaEl.textContent = '';
      itsEl.innerHTML = '<div id="empty">这个英雄还没有五件套数据</div>';
      requestAnimationFrame(fitToContent);
      return;
    }

    wr2El.textContent = pct2(o.wr);
    const delta = hw != null ? o.wr - hw : null;
    if (delta == null) {
      dlEl.textContent = '';
      dlEl.className = '';
    } else {
      dlEl.textContent = (delta >= 0 ? '+' : '−') + Math.abs(delta * 100).toFixed(1);
      dlEl.className = delta >= 0 ? 'up' : 'dn';
    }
    metaEl.textContent = `${pct1(o.pr)} · ${games(o.games)}`;

    // 图标优先用随包内置的 PNG（游戏里访问 ddragon 常常超时，一失败就只剩文字），
    // 内置没有的（新装备/新版本）再回退到 ddragon，最后才隐藏。
    const ver = (d.patch || '16.23') + '.1';
    const names = o.names || [];
    itsEl.innerHTML = o.ids
      .map((id, i) => {
        const local = `icons/items/${id}.png`;
        const remote = `https://ddragon.leagueoflegends.com/cdn/${ver}/img/item/${id}.png`;
        const fb = `if(this.dataset.fb){this.src=this.dataset.fb;this.dataset.fb=''}else{this.style.visibility='hidden'}`;
        return `<div class="it"><img src="${local}" data-fb="${remote}" alt="" onerror="${fb}"><span title="${esc(names[i] || '')}">${esc(names[i] || '')}</span></div>`;
      })
      .join('');
    requestAnimationFrame(fitToContent);
  }

  // 按内容实测高度回报窗口：字体/DPI 不同也不会把中文名或下内边距切掉。
  // 用 scrollHeight（zoom 下仍是未缩放的 CSS px，直接就是 Rust 要的值），
  // 不要用 getBoundingClientRect 再除以 gs —— 那样 padding 会被多除一次。
  function fitToContent() {
    if (!T || !T.core || !T.core.invoke) return;
    const box = document.getElementById('box');
    const its = document.getElementById('its');
    if (!box || !its || !its.offsetHeight) return;
    // +1 兜住亚像素取整，避免最后一行字被裁一条边
    const need = Math.ceil(box.scrollHeight) + 1;
    try { T.core.invoke('gear_fit', { h: need }); } catch (e) {}
  }

  function clear() {
    lastSig = '';
    itsEl.innerHTML = '';
  }

  // 一次性把真实排版尺寸写进日志：窗口尺寸要按内容定，避免右侧留空白
  function logGeom(tag) {
    if (!T || !T.core || !T.core.invoke) return;
    const box = document.getElementById('box');
    const its = document.getElementById('its');
    // need：内容自然高度（图标区底边到面板顶 + 下内边距），用来定窗口高度
    const br = box.getBoundingClientRect();
    const ir = its.getBoundingClientRect();
    const need = Math.ceil(box.scrollHeight) + 1;
    const msg = `gear-geom[${tag}] inner=${innerWidth}x${innerHeight} dpr=${devicePixelRatio}`
      + ` box=${box.offsetWidth}x${box.offsetHeight} scrollH=${box.scrollHeight}`
      + ` its=${its.offsetWidth}x${its.offsetHeight} line=${its.scrollWidth} need=${need}`;
    try { T.core.invoke('ui_debug', { msg }); } catch (e) {}
  }
  logGeom('load');
  window.addEventListener('resize', () => logGeom('resize'));

  document.addEventListener('contextmenu', (e) => e.preventDefault());

  if (T && T.event && T.event.listen) {
    T.event.listen('gear-update', (ev) => {
      const p = typeof ev.payload === 'string' ? JSON.parse(ev.payload) : ev.payload;
      try { T.core.invoke('ui_debug', { msg: 'gear-update ' + (p && p.hero ? p.hero.name : '?') }); } catch (e) {}
      render(p);
    });
    T.event.listen('gear-clear', () => clear());
    // 控制台调整「出装窗透明度」时实时生效
    T.event.listen('gear-alpha', (ev) => {
      applyAlpha(typeof ev.payload === 'string' ? parseFloat(ev.payload) : ev.payload);
    });
    // 窗口尺寸随游戏分辨率变化时，Rust 下发新的缩放系数（只在变化时发一次）
    T.event.listen('gear-scale', (ev) => {
      const v = typeof ev.payload === 'string' ? parseFloat(ev.payload) : Number(ev.payload);
      applyScale(v);
    });
  }
})();
