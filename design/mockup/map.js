// 構成図のモック。データはすべてダミー。項目は container list / inspect、image・volume・network list から得る想定
(() => {
  const images = [
    { id: 'nginx:latest', size: '192 MB' }, { id: 'myorg/api:2.1', size: '412 MB' }, { id: 'postgres:17', size: '438 MB' },
    { id: 'python:3.13', size: '1.0 GB' }, { id: 'redis:7', size: '117 MB' },
  ];
  const networks = [{ id: 'frontend', driver: 'bridge' }, { id: 'backend', driver: 'bridge' }, { id: 'bridge', driver: '既定' }, { id: 'test-net', driver: 'bridge' }];
  const stores = [
    { id: 'C:\\work\\site', kind: 'folder' }, { id: 'uploads', kind: 'volume' }, { id: 'pgdata', kind: 'volume' },
    { id: 'C:\\data\\in', kind: 'folder' }, { id: 'cache', kind: 'volume' },
  ];
  // nets の先頭の枠にカードを置き、2 つ目以降の枠には「参加中」の行だけを出す
  const containers = [
    { id: 'web', image: 'nginx:latest', run: true, auto: true, nets: { frontend: '172.18.0.2' }, ports: [['8080', '80']], mounts: [['C:\\work\\site', '/usr/share/nginx/html', true]], cpu: '0.5', mem: '256 MB', restart: 'always', env: [], cmd: '' },
    { id: 'api', image: 'myorg/api:2.1', run: true, auto: true, nets: { backend: '172.19.0.3', frontend: '172.18.0.3' }, ports: [['3000', '3000']], mounts: [['uploads', '/app/uploads']], cpu: '1', mem: '512 MB', restart: 'always', env: ['DATABASE_URL', 'LOG_LEVEL', 'PORT'], cmd: '' },
    { id: 'worker', image: 'myorg/api:2.1', run: true, auto: false, nets: { backend: '172.19.0.4' }, ports: [], mounts: [['uploads', '/app/uploads', true]], cpu: '', mem: '512 MB', restart: 'on-failure', env: ['DATABASE_URL', 'QUEUE'], cmd: 'node worker.js' },
    { id: 'db', image: 'postgres:17', run: true, auto: true, nets: { backend: '172.19.0.2' }, ports: [], mounts: [['pgdata', '/var/lib/postgresql/data']], cpu: '2', mem: '1 GB', restart: 'always', env: ['POSTGRES_DB', 'POSTGRES_PASSWORD'], cmd: '' },
    { id: 'batch', image: 'python:3.13', run: false, exit: 1, auto: false, nets: { bridge: '' }, ports: [], mounts: [['C:\\data\\in', '/data', true]], cpu: '', mem: '', restart: 'no', env: ['MODE'], cmd: 'python /data/run.py' },
  ];
  const $ = (id) => document.getElementById(id);
  const esc = (s) => String(s).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
  const key = (type, id) => type + '|' + id;
  const state = { sel: null, running: false, unused: true };
  const shown = () => containers.filter((c) => !state.running || c.run);
  const usersOf = (type, id) => shown().filter((c) => type === 'image' ? c.image === id : type === 'net' ? id in c.nets : c.mounts.some((m) => m[0] === id));
  const node = (type, id, cls, body) => `<button type="button" class="${cls}" data-key="${esc(key(type, id))}" aria-pressed="false">${body}</button>`;
  const usage = (n) => n ? `<small>${n} 個のコンテナが使用</small>` : '<small>未使用</small>';
  const tag = (c) => c.run ? '<span class="tag ok">Running</span>' : `<span class="tag warn">Exited (${c.exit})</span>`;

  function card(c) {
    const ports = c.ports.length ? c.ports.map(([h, p]) => `<span class="mport">localhost:<b>${h}</b> → ${p}</span>`).join('') : '<span class="mnoport">ポート公開なし</span>';
    const chips = [c.cpu && `CPU ${c.cpu}`, c.mem && `メモリ ${c.mem}`, `再起動 ${c.restart}`, c.env.length && `環境変数 ${c.env.length}`, c.auto && '⏻ 自動起動'].filter(Boolean);
    const mounts = c.mounts.map(([s, d, ro]) => `<span class="mmount" data-store="${esc(s)}"><span>${esc(d)}</span>${ro ? '<em>読取専用</em>' : ''}</span>`).join('');
    return node('ct', c.id, 'mcard' + (c.run ? '' : ' off'), `<span class="mmain"><span class="mname"><b>${c.id}</b>${tag(c)}${ports}</span><span class="mchips">${chips.map((x) => `<i>${x}</i>`).join('')}</span><span class="mrel">◈ ${esc(c.image)}　▤ ${esc(c.mounts.map((m) => m[0]).join('、'))}</span></span><span class="mmounts">${mounts}</span>`);
  }
  function draw() {
    const vis = (type) => (x) => usersOf(type, x.id).length || state.unused;
    const cls = (type, x) => 'mnode ' + type + (usersOf(type, x.id).length ? '' : ' idle');
    $('map-images').innerHTML = images.filter(vis('image')).map((i) => node('image', i.id, cls('image', i), `<b>◈ ${esc(i.id)}</b><small>${i.size}</small>${usage(usersOf('image', i.id).length)}`)).join('');
    $('map-stores').innerHTML = stores.filter(vis('store')).map((s) => node('store', s.id, cls('store', s), `<b>${s.kind === 'volume' ? '▤' : '▭'} ${esc(s.id)}</b><small>${s.kind === 'volume' ? 'ボリューム' : 'この PC のフォルダ'}</small>${usage(usersOf('store', s.id).length)}`)).join('');
    $('map-nets').innerHTML = networks.filter(vis('net')).map((n) => {
      const members = usersOf('net', n.id);
      const home = members.filter((c) => Object.keys(c.nets)[0] === n.id);
      const guest = members.filter((c) => Object.keys(c.nets)[0] !== n.id);
      const head = node('net', n.id, 'mnethead', `<b>⌘ ${n.id}</b><small>${n.driver}</small><span class="grow"></span><small>${members.length ? members.length + ' 個が参加' : '未使用'}</small>`);
      return `<div class="mnet${members.length ? '' : ' idle'}">${head}${home.map(card).join('')}${guest.map((c) => node('ct', c.id, 'mguest', `<b>${c.id}</b>も参加中<small>カードは ${Object.keys(c.nets)[0]} の枠</small>`)).join('')}</div>`;
    }).join('');
    paint();
  }
  function related() {
    if (!state.sel) return null;
    const [type, id] = state.sel.split('|');
    const set = new Set([state.sel]);
    if (type === 'ct') {
      const c = containers.find((x) => x.id === id);
      set.add(key('image', c.image)); Object.keys(c.nets).forEach((n) => set.add(key('net', n))); c.mounts.forEach((m) => set.add(key('store', m[0])));
    } else usersOf(type, id).forEach((c) => set.add(key('ct', c.id)));
    return set;
  }
  function wires(rel) {
    const box = $('map-canvas').getBoundingClientRect(), svg = $('map-wires');
    svg.setAttribute('viewBox', `0 0 ${box.width} ${box.height}`);
    const find = (sel, k) => [...$('map-canvas').querySelectorAll(sel)].find((e) => e.dataset.key === k);
    const out = [];
    const line = (a, ay, b, type, dash, on) => {
      const r = b.getBoundingClientRect(), x1 = a - box.left, y1 = ay - box.top;
      const x2 = r.left - box.left, y2 = r.top + r.height / 2 - box.top, m = (x1 + x2) / 2;
      out.push(`<g class="${type}${on === false ? ' dim' : on ? ' hot' : ''}"><path d="M${x1} ${y1}C${m} ${y1} ${m} ${y2} ${x2} ${y2}"${dash ? ' stroke-dasharray="5 4"' : ''}/><circle cx="${x1}" cy="${y1}" r="3.5"/><circle cx="${x2}" cy="${y2}" r="3.5"/></g>`);
    };
    shown().forEach((c) => {
      const el = find('.mcard', key('ct', c.id)), im = find('.mnode', key('image', c.image)), er = el.getBoundingClientRect(), ir = im.getBoundingClientRect();
      const on = (k) => rel ? (state.sel === key('ct', c.id) || state.sel === k) : undefined;
      line(ir.right, ir.top + ir.height / 2, el, 'image', false, on(key('image', c.image)));
      el.querySelectorAll('.mmount').forEach((m, i) => {
        const r = m.getBoundingClientRect(), k = key('store', m.dataset.store);
        line(er.right, r.top + r.height / 2, find('.mnode', k), 'store', c.mounts[i][2], on(k));
      });
    });
    svg.innerHTML = out.join('');
  }
  const kv = (rows) => `<dl class="kv">${rows.map(([k, v]) => `<dt>${k}</dt><dd>${v}</dd>`).join('')}</dl>`;
  function detail() {
    const el = $('map-detail');
    el.classList.toggle('open', !!state.sel);
    if (!state.sel) { el.innerHTML = '<p class="muted sm">図の項目を選ぶと、つながっているものだけを強調し、ここに設定を表示します。</p>'; return; }
    const [type, id] = state.sel.split('|'), used = usersOf(type, id), names = used.map((c) => c.id).join('、');
    const head = (icon, kind, extra, btns) => `<div class="panelhead"><span>${icon} ${esc(id)}　<span class="muted sm">${kind}</span> ${extra}</span><span>${btns.map((b) => `<span class="btn${b === '削除' ? ' danger' : ''}">${b}</span>`).join(' ')} <button type="button" class="btn ghost" id="map-close">✕ 選択を解除</button></span></div>`;
    if (type === 'ct') {
      const c = containers.find((x) => x.id === id);
      const nets = Object.keys(c.nets), peers = containers.filter((o) => o !== c && o.run && nets.some((n) => n in o.nets)).map((o) => o.id);
      el.innerHTML = head('▣', 'コンテナ', tag(c), [c.run ? '■ 停止' : '▶ 起動', 'ログ', '作り直し']) + '<div class="mcols">' +
        `<div><h3>つながり</h3>${kv([['元のイメージ', esc(c.image)], ['ネットワーク', nets.map((n) => `${n}${c.nets[n] ? ` <code>${c.nets[n]}</code>` : ''}`).join('<br>')], ['通信できる相手', c.run ? peers.join('、') || 'なし' : 'なし（停止中）'], ['この PC から', c.ports.map(([h, p]) => `localhost:${h} → コンテナの ${p}`).join('<br>') || '接続できない（ポート公開なし）']])}</div>` +
        `<div><h3>保存先</h3>${kv(c.mounts.map(([s, d, ro]) => [esc(d), `← ${esc(s)}${ro ? '（読取専用）' : ''}`]))}</div>` +
        `<div><h3>設定</h3>${kv([['CPU / メモリ', `${c.cpu || '上限なし'} / ${c.mem || '上限なし'}`], ['再起動', c.restart], ['自動起動', c.auto ? '自動' : '手動'], ['環境変数', c.env.map((e) => `<code>${e}</code>`).join(' ') || 'なし'], ['起動コマンド', c.cmd ? `<code>${esc(c.cmd)}</code>` : 'イメージの既定']])}</div></div>`;
    } else if (type === 'image') {
      el.innerHTML = head('◈', 'イメージ', '', ['＋ このイメージで実行', '削除']) + kv([['使用中のコンテナ', names || 'なし（削除しても影響するコンテナはない）'], ['サイズ', images.find((i) => i.id === id).size]]);
    } else if (type === 'net') {
      el.innerHTML = head('⌘', 'ネットワーク', '', ['削除']) + kv([['参加中', used.map((c) => `${c.id}${c.nets[id] ? ` <code>${c.nets[id]}</code>` : ''}`).join('　') || 'なし'], ['意味', '同じ枠の中のコンテナは互いに通信できる']]);
    } else {
      const s = stores.find((x) => x.id === id);
      el.innerHTML = head(s.kind === 'volume' ? '▤' : '▭', s.kind === 'volume' ? 'ボリューム' : 'この PC のフォルダ', '', s.kind === 'volume' ? ['エクスポート', '削除'] : []) + kv([['使用中のコンテナ', used.map((c) => { const m = c.mounts.find((x) => x[0] === id); return `${c.id} の <code>${esc(m[1])}</code>${m[2] ? '（読取専用）' : '（読み書き）'}`; }).join('<br>') || 'なし'], ...(used.length > 1 ? [['注意', `${names} が同じ中身を共有している`]] : [])]);
    }
    $('map-close').onclick = () => select(null);
  }
  function paint() {
    const rel = related();
    const me = state.sel && state.sel.startsWith('ct|') && containers.find((c) => key('ct', c.id) === state.sel);
    // 選んだコンテナと通信できる相手は、薄くしすぎない
    const peers = new Set(me && me.run ? containers.filter((o) => o.run && Object.keys(me.nets).some((n) => n in o.nets)).map((o) => key('ct', o.id)) : []);
    $('map-canvas').querySelectorAll('[data-key]').forEach((e) => {
      e.classList.toggle('dim', !!rel && !rel.has(e.dataset.key));
      e.classList.toggle('peer', peers.has(e.dataset.key));
      e.classList.toggle('sel', e.dataset.key === state.sel);
      e.setAttribute('aria-pressed', e.dataset.key === state.sel);
    });
    detail(); wires(rel);
  }
  function select(k, el) {
    state.sel = k === state.sel ? null : k;
    paint();
    // 下に出る詳細パネルで、選んだ項目が隠れないようにする
    if (state.sel && el) { el.style.scrollMarginBottom = $('map-detail').offsetHeight + 28 + 'px'; el.scrollIntoView({ block: 'nearest' }); }
  }
  $('map-canvas').addEventListener('click', (e) => { const n = e.target.closest('[data-key]'); if (n) select(n.dataset.key, n); });
  addEventListener('keydown', (e) => { if (e.key === 'Escape' && state.sel) select(null); });
  $('map-running').onchange = (e) => { state.running = e.target.checked; state.sel = null; draw(); };
  $('map-unused').onchange = (e) => { state.unused = e.target.checked; state.sel = null; draw(); };
  new ResizeObserver(() => { if ($('map-canvas').offsetWidth) wires(related()); }).observe($('map-canvas'));
  draw();
})();
