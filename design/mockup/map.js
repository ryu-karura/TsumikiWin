// 接続図のモック。データはすべてダミー（API・Rust には接続しない）
// - 項目は container list / inspect、image・volume・network list から得る想定
// - 通信（links）は wslc に情報が無い。環境変数の「コンテナ名:ポート」から推定し（by に変数名）、足りないものは利用者が登録する（by は空）
// - 待ち受けポート（listen）はイメージの EXPOSE と公開ポートから得る想定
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
  const env = (...names) => names.map((k) => ({ k, v: '' }));
  const mount = (src, dst, ro = false) => ({ src, dst, ro });
  // nets の先頭の枠にカードを置き、2 つ目以降の枠には「参加中」の行だけを出す
  let containers = [
    { id: 'web', image: 'nginx:latest', run: true, auto: true, nets: ['frontend'], listen: ['80'], ports: [{ host: '8080', to: '80' }], mounts: [mount('C:\\work\\site', '/usr/share/nginx/html', true)], links: [{ to: 'api', port: '3000', by: '' }], cpu: '0.5', mem: '256m', restart: 'always', env: [], cmd: '' },
    { id: 'api', image: 'myorg/api:2.1', run: true, auto: true, nets: ['backend', 'frontend'], listen: ['3000'], ports: [{ host: '3000', to: '3000' }], mounts: [mount('uploads', '/app/uploads')], links: [{ to: 'db', port: '5432', by: 'DATABASE_URL' }], cpu: '1', mem: '512m', restart: 'always', env: env('DATABASE_URL', 'LOG_LEVEL', 'PORT'), cmd: '' },
    { id: 'worker', image: 'myorg/api:2.1', run: true, auto: false, nets: ['backend'], listen: [], ports: [], mounts: [mount('uploads', '/app/uploads', true)], links: [{ to: 'db', port: '5432', by: 'DATABASE_URL' }], cpu: '', mem: '512m', restart: 'on-failure', env: env('DATABASE_URL', 'QUEUE'), cmd: 'node worker.js' },
    { id: 'db', image: 'postgres:17', run: true, auto: true, nets: ['backend'], listen: ['5432'], ports: [], mounts: [mount('pgdata', '/var/lib/postgresql/data')], links: [], cpu: '2', mem: '1g', restart: 'always', env: env('POSTGRES_DB', 'POSTGRES_PASSWORD'), cmd: '' },
    { id: 'batch', image: 'python:3.13', run: false, exit: 1, auto: false, nets: ['bridge'], listen: [], ports: [], mounts: [mount('C:\\data\\in', '/data', true)], links: [], cpu: '', mem: '', restart: 'no', env: env('MODE'), cmd: 'python /data/run.py' },
  ];
  const $ = (id) => document.getElementById(id);
  const esc = (s) => String(s).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
  const clone = (v) => JSON.parse(JSON.stringify(v));
  const key = (type, id) => type + '|' + id;
  const byId = (id) => containers.find((c) => c.id === id);
  const state = { sel: null, running: false, unused: true, before: null }; // before：編集中なら変更前の設定
  const shown = () => containers.filter((c) => !state.running || c.run);
  const usersOf = (type, id) => shown().filter((c) => type === 'image' ? c.image === id : type === 'net' ? c.nets.includes(id) : c.mounts.some((m) => m.src === id));
  const node = (type, id, cls, body) => `<button type="button" class="${cls}" data-key="${esc(key(type, id))}">${body}</button>`;
  const usage = (n) => n ? `<small>${n} 個のコンテナが使用</small>` : '<small>未使用</small>';
  const tag = (c) => c.run ? '<span class="tag ok">Running</span>' : `<span class="tag warn">Exited (${c.exit})</span>`;
  const icon = (s) => s.kind === 'volume' ? '▤' : '▭';

  // 通信が届くか。届くなら net に経路のネットワーク、届かないなら ng に理由
  function reach(c, l) {
    const t = byId(l.to);
    if (!t) return { ng: '相手のコンテナが無い' };
    const net = c.nets.find((n) => t.nets.includes(n));
    if (!net) return { ng: '同じネットワークにいない' };
    if (!t.run) return { net, ng: '相手が停止中' };
    if (t.listen.length && !t.listen.includes(l.port)) return { net, ng: `相手が ${l.port} で待ち受けていない` };
    return { net };
  }
  const incoming = (id) => containers.flatMap((c) => c.links.filter((l) => l.to === id).map((l) => ({ c, l })));

  // ---------- 図 ----------
  function card(c) {
    const ports = c.ports.filter((p) => p.host).map((p) => `<span class="mport">localhost:<b>${esc(p.host)}</b> → ${esc(p.to)}</span>`).join('') || '<span class="mnoport">PC への公開なし</span>';
    const chips = [c.cpu && `CPU ${c.cpu}`, c.mem && `メモリ ${c.mem}`, `再起動 ${c.restart}`, c.env.length && `環境変数 ${c.env.length}`, c.auto && '⏻ 自動起動'].filter(Boolean);
    const mounts = c.mounts.map((m) => `<span class="mmount" data-store="${esc(m.src)}"><span>${esc(m.dst || '（パス未入力）')}</span>${m.ro ? '<em>読取専用</em>' : ''}</span>`).join('');
    const bad = c.links.map((l) => [l, reach(c, l)]).filter(([, r]) => r.ng).map(([l, r]) => `<span class="mbad">⚠ ${esc(l.to)}:${esc(l.port)} に届かない（${esc(r.ng)}）</span>`).join('');
    const rel = `◈ ${esc(c.image)}　▤ ${esc(c.mounts.map((m) => m.src).join('、') || 'なし')}${c.links.length ? `　→ ${esc(c.links.map((l) => `${l.to}:${l.port}`).join('、'))}` : ''}`;
    const editing = state.before && state.before.id === c.id;
    return node('ct', c.id, 'mcard' + (c.run ? '' : ' off'), `<span class="mmain"><span class="mname"><b>${c.id}</b>${tag(c)}${ports}${editing ? '<span class="tag run">編集中</span>' : ''}</span><span class="mchips">${chips.map((x) => `<i>${esc(x)}</i>`).join('')}</span>${bad}<span class="mrel">${rel}</span></span><span class="mmounts">${mounts}</span>`);
  }
  function draw(keepDetail) {
    const vis = (type) => (x) => usersOf(type, x.id).length || state.unused || state.before;
    const cls = (type, x) => 'mnode ' + type + (usersOf(type, x.id).length ? '' : ' idle');
    $('map-images').innerHTML = images.filter(vis('image')).map((i) => node('image', i.id, cls('image', i), `<b>◈ ${esc(i.id)}</b><small>${i.size}</small>${usage(usersOf('image', i.id).length)}`)).join('');
    $('map-stores').innerHTML = stores.filter(vis('store')).map((s) => node('store', s.id, cls('store', s), `<b>${icon(s)} ${esc(s.id)}</b><small>${s.kind === 'volume' ? 'ボリューム' : 'この PC のフォルダ'}</small>${usage(usersOf('store', s.id).length)}`)).join('');
    const none = shown().filter((c) => !c.nets.length);
    $('map-nets').innerHTML = networks.filter(vis('net')).map((n) => {
      const members = usersOf('net', n.id), home = members.filter((c) => c.nets[0] === n.id), guest = members.filter((c) => c.nets[0] !== n.id);
      const head = node('net', n.id, 'mnethead', `<b>⌘ ${esc(n.id)}</b><small>${n.driver}</small><span class="grow"></span><small>${members.length ? members.length + ' 個が参加' : '未使用'}</small>`);
      return `<div class="mnet${members.length ? '' : ' idle'}" data-net="${esc(n.id)}">${head}${home.map(card).join('')}${guest.map((c) => node('ct', c.id, 'mguest', `<b>${c.id}</b> も参加中<small>カードは ${esc(c.nets[0])} の枠</small>`)).join('')}</div>`;
    }).join('') + (none.length ? `<div class="mnet idle"><div class="mnethead"><b>どのネットワークにも参加していない</b></div>${none.map(card).join('')}</div>` : '');
    paint(keepDetail);
  }
  function related() {
    if (!state.sel) return null;
    const [type, id] = state.sel.split('|'), set = new Set([state.sel]);
    if (type === 'ct') {
      const c = byId(id);
      if (state.before) { images.forEach((x) => set.add(key('image', x.id))); networks.forEach((x) => set.add(key('net', x.id))); stores.forEach((x) => set.add(key('store', x.id))); }
      set.add(key('image', c.image)); c.nets.forEach((n) => set.add(key('net', n))); c.mounts.forEach((m) => set.add(key('store', m.src)));
      c.links.forEach((l) => set.add(key('ct', l.to))); incoming(id).forEach((x) => set.add(key('ct', x.c.id)));
    } else usersOf(type, id).forEach((c) => set.add(key('ct', c.id)));
    return set;
  }
  function wires(rel) {
    const map = $('map-canvas'), box = map.getBoundingClientRect(), svg = $('map-wires');
    svg.setAttribute('viewBox', `0 0 ${box.width} ${box.height}`);
    const find = (sel, k, root = map) => [...root.querySelectorAll(sel)].find((e) => e.dataset.key === k);
    const at = (el) => { const r = el.getBoundingClientRect(); return { l: r.left - box.left, r: r.right - box.left, t: r.top - box.top, h: r.height, m: r.top - box.top + r.height / 2 }; };
    const mark = (on) => on === undefined ? '' : on ? ' hot' : ' dim';
    const out = [];
    // bend まで曲線、そこから先は水平（枠の見出しやポート番号に重ねない）
    const curve = (x1, y1, x2, y2, type, dash, on, bend = x2) => {
      const m = (x1 + bend) / 2;
      out.push(`<g class="${type}${mark(on)}"><path d="M${x1} ${y1}C${m} ${y1} ${m} ${y2} ${bend} ${y2}H${x2}"${dash ? ' stroke-dasharray="5 4"' : ''}/><circle cx="${x1}" cy="${y1}" r="3.5"/><circle cx="${x2}" cy="${y2}" r="3.5"/></g>`);
    };
    shown().forEach((c) => {
      const el = find('.mcard', key('ct', c.id)), a = at(el), im = at(find('.mnode', key('image', c.image)));
      const on = (k) => rel ? state.sel === key('ct', c.id) || state.sel === k : undefined;
      curve(im.r, im.m, a.l, a.m, 'image', false, on(key('image', c.image)), at(el.closest('.mnet')).l);
      el.querySelectorAll('.mmount').forEach((m, i) => {
        const k = key('store', m.dataset.store), to = find('.mnode', k);
        if (to) curve(a.r, at(m).m, at(to).l, at(to).m, 'store', c.mounts[i].ro, on(k));
      });
    });
    // 通信：枠の左の余白に、相手の待ち受けポートへ向かう矢印を描く。線は相手とポートごとに 1 列にまとめる
    map.querySelectorAll('.mnet[data-net]').forEach((frame) => {
      const net = frame.dataset.net, groups = new Map();
      shown().forEach((c) => c.links.forEach((l) => {
        const r = reach(c, l);
        if (r.ng || r.net !== net || !find('[data-key]', key('ct', l.to), frame)) return;
        const g = groups.get(l.to + ':' + l.port) || { to: l.to, port: l.port, from: [] };
        g.from.push(c.id); groups.set(l.to + ':' + l.port, g);
      }));
      const listens = usersOf('net', net).flatMap((c) => c.listen.map((p, i) => ({ c, p, i })));
      const socket = (id, i) => { const e = find('[data-key]', key('ct', id), frame), b = at(e); return { x: b.l, y: e.classList.contains('mcard') ? b.t + 15 + i * 21 : b.m }; };
      let lane = 0;
      groups.forEach((g) => {
        const s = socket(g.to, Math.max(0, byId(g.to).listen.indexOf(g.port))), x = s.x - 58 - 13 * lane++;
        g.from.forEach((id) => {
          const e = at(find('[data-key]', key('ct', id), frame)), y = e.t + e.h - 13, d = s.y > y ? 1 : -1;
          const on = rel ? [key('ct', id), key('ct', g.to), key('net', net)].includes(state.sel) : undefined;
          out.push(`<g class="link${mark(on)}"><path d="M${e.l} ${y}H${x + 8}Q${x} ${y} ${x} ${y + 8 * d}V${s.y - 8 * d}Q${x} ${s.y} ${x + 8} ${s.y}H${s.x - 48}"/><path class="head" d="M${s.x - 50} ${s.y - 4.5}l7 4.5l-7 4.5z"/><circle cx="${e.l}" cy="${y}" r="3.5"/></g>`);
        });
      });
      listens.forEach(({ c, p, i }) => {
        const s = socket(c.id, i), used = groups.has(c.id + ':' + p);
        const on = !rel || rel.has(key('ct', c.id));
        out.push(`<g class="sock${used ? ' used' : ''}${on ? '' : ' dim'}"><rect x="${s.x - 42}" y="${s.y - 9}" width="42" height="18" rx="5"/><text x="${s.x - 21}" y="${s.y + 4}" text-anchor="middle">${esc(p)}</text></g>`);
      });
    });
    svg.innerHTML = out.join('');
  }
  function paint(keepDetail) {
    const rel = related(), me = state.sel && state.sel.startsWith('ct|') && byId(state.sel.slice(3));
    // 同じネットワークにいて通信できる相手は、薄くしすぎない
    const peers = new Set(me && me.run ? containers.filter((o) => o.run && me.nets.some((n) => o.nets.includes(n))).map((o) => key('ct', o.id)) : []);
    $('map-canvas').classList.toggle('editing', !!state.before);
    $('map-canvas').querySelectorAll('[data-key]').forEach((e) => {
      const k = e.dataset.key, [type, id] = k.split('|');
      e.classList.toggle('dim', !!rel && !rel.has(k));
      e.classList.toggle('peer', peers.has(k));
      e.classList.toggle('sel', k === state.sel);
      e.classList.toggle('joined', !!state.before && type !== 'ct' && usersOf(type, id).includes(me));
      e.setAttribute('aria-pressed', k === state.sel);
    });
    $('map-running').disabled = $('map-unused').disabled = !!state.before;
    if (!keepDetail) detail();
    wires(rel);
  }

  // ---------- 詳細 ----------
  const kv = (rows) => `<dl class="kv">${rows.map(([k, v]) => `<dt>${k}</dt><dd>${v}</dd>`).join('')}</dl>`;
  function detail() {
    const el = $('map-detail');
    el.classList.toggle('open', !!state.sel);
    if (!state.sel) { el.innerHTML = '<p class="muted sm">図の項目を選ぶと、つながっているものだけを強調し、ここに設定を表示します。コンテナは、ここから設定を変更できます。</p>'; return; }
    if (state.before) { form(); return; }
    const [type, id] = state.sel.split('|'), used = usersOf(type, id);
    const head = (ic, kind, extra, btns) => `<div class="panelhead"><span>${ic} ${esc(id)}　<span class="muted sm">${kind}</span> ${extra}</span><span>${btns.map((b) => `<span class="btn${b === '削除' ? ' danger' : ''}">${b}</span>`).join(' ')} ${type === 'ct' ? '<button type="button" class="btn primary" data-do="edit">✎ 設定を変更</button> ' : ''}<button type="button" class="btn ghost" data-do="close">✕ 選択を解除</button></span></div>`;
    if (type === 'ct') {
      const c = byId(id), peers = containers.filter((o) => o !== c && o.run && c.nets.some((n) => o.nets.includes(n))).map((o) => o.id);
      const why = (l) => l.by ? `環境変数 ${esc(l.by)} から推定` : '手動で登録';
      const out = c.links.map((l) => { const r = reach(c, l); return `→ <b>${esc(l.to)}:${esc(l.port)}</b> <span class="muted">${r.ng ? `<span class="mbad">⚠ ${esc(r.ng)}</span>` : esc(r.net) + ' 経由'}・${why(l)}</span>`; }).join('<br>');
      const inn = incoming(id).map(({ c: s, l }) => `← <b>${s.id}</b> が ${esc(l.port)} へ <span class="muted">${why(l)}</span>`).join('<br>');
      el.innerHTML = head('▣', 'コンテナ', tag(c), [c.run ? '■ 停止' : '▶ 起動', 'ログ']) + '<div class="mcols">' +
        `<div><h3>通信</h3>${kv([['待ち受け', c.listen.map((p) => `<code>${esc(p)}</code>`).join(' ') || '不明・なし'], ['接続先', out || 'なし'], ['接続元', inn || 'なし'], ['この PC から', c.ports.map((p) => `localhost:${esc(p.host)} → ${esc(p.to)}`).join('<br>') || '接続できない（公開なし）'], ['ネットワーク', c.nets.map(esc).join('、') || 'なし'], ['通信できる相手', c.run ? peers.join('、') || 'なし' : 'なし（停止中）']])}</div>` +
        `<div><h3>イメージと保存先</h3>${kv([['元のイメージ', esc(c.image)], ...c.mounts.map((m) => [esc(m.dst), `← ${esc(m.src)}${m.ro ? '（読取専用）' : ''}`])])}</div>` +
        `<div><h3>設定</h3>${kv([['CPU / メモリ', `${esc(c.cpu) || '上限なし'} / ${esc(c.mem) || '上限なし'}`], ['再起動', c.restart], ['自動起動', c.auto ? '自動' : '手動'], ['環境変数', c.env.map((e) => `<code>${esc(e.k)}</code>`).join(' ') || 'なし'], ['起動コマンド', c.cmd ? `<code>${esc(c.cmd)}</code>` : 'イメージの既定']])}</div></div>`;
    } else if (type === 'image') {
      el.innerHTML = head('◈', 'イメージ', '', ['＋ このイメージで実行', '削除']) + kv([['使用中のコンテナ', used.map((c) => c.id).join('、') || 'なし（削除しても影響するコンテナはない）'], ['サイズ', images.find((i) => i.id === id).size]]);
    } else if (type === 'net') {
      const links = used.flatMap((c) => c.links.filter((l) => reach(c, l).net === id && !reach(c, l).ng).map((l) => `${c.id} → <b>${esc(l.to)}:${esc(l.port)}</b>`));
      el.innerHTML = head('⌘', 'ネットワーク', '', ['削除']) + kv([['参加中', used.map((c) => c.id).join('、') || 'なし'], ['通信', links.join('<br>') || 'なし'], ['参加の変更', 'コンテナを選び「設定を変更」から付け外しする']]);
    } else {
      const s = stores.find((x) => x.id === id);
      el.innerHTML = head(icon(s), s.kind === 'volume' ? 'ボリューム' : 'この PC のフォルダ', '', s.kind === 'volume' ? ['エクスポート', '削除'] : []) + kv([['使用中のコンテナ', used.map((c) => { const m = c.mounts.find((x) => x.src === id); return `${c.id} の <code>${esc(m.dst)}</code>${m.ro ? '（読取専用）' : '（読み書き）'}`; }).join('<br>') || 'なし'], ...(used.length > 1 ? [['注意', `${used.map((c) => c.id).join('、')} が同じ中身を共有している`]] : [])]);
    }
  }

  // ---------- 設定の変更 ----------
  const opts = (list, v) => list.map((x) => `<option${x === v ? ' selected' : ''}>${esc(x)}</option>`).join('');
  const inp = (path, v, ph = '', label = ph) => `<input data-f="${path}" value="${esc(v)}" placeholder="${esc(ph)}" aria-label="${esc(label)}">`;
  function form() {
    const c = byId(state.before.id);
    const rows = (name, list, body, add) => `${list.map((x, i) => `<div class="frow">${body(x, i)}<button type="button" class="ib" data-del="${name}.${i}" aria-label="この行を外す">✕</button></div>`).join('')}<button type="button" class="btn ghost" data-add="${name}">＋ ${add}</button>`;
    const now = '<em class="fnow">すぐ反映</em>', re = '<em class="fre">作り直し</em>';
    $('map-detail').innerHTML = `<div class="panelhead"><span>▣ ${c.id}　<span class="muted sm">設定を変更中。変更は図にすぐ表示される（反映は確認の後）。図のイメージ・ネットワーク・保存先をクリックしても付け外しできる</span></span></div>
      <div class="fgrid">
        <fieldset><legend>参加するネットワーク ${now}</legend><div class="fchecks">${networks.map((n) => `<label class="check"><input type="checkbox" data-net="${esc(n.id)}"${c.nets.includes(n.id) ? ' checked' : ''}> ${esc(n.id)}</label>`).join('')}</div>
          <legend class="sub">自動起動 ${now}</legend><label class="check"><input type="checkbox" data-f="auto"${c.auto ? ' checked' : ''}> 自動で起動する</label></fieldset>
        <fieldset><legend>接続先のコンテナとポート <em class="fnow">図の表示だけ</em></legend>${rows('links', c.links, (l, i) => l.by ? `<span class="fauto"><b>${esc(l.to)}:${esc(l.port)}</b><small>${esc(l.by)} から推定</small></span>` : `<select data-f="links.${i}.to" aria-label="接続先">${opts(containers.filter((o) => o !== c).map((o) => o.id), l.to)}</select>${inp(`links.${i}.port`, l.port, 'ポート')}`, '接続先を登録')}</fieldset>
        <fieldset><legend>この PC に公開するポート ${re}</legend>${rows('ports', c.ports, (p, i) => `${inp(`ports.${i}.host`, p.host, 'PC 側')}<span>→</span>${inp(`ports.${i}.to`, p.to, 'コンテナ側')}`, 'ポートを追加')}</fieldset>
        <fieldset class="wide"><legend>保存先 ${re}</legend>${rows('mounts', c.mounts, (m, i) => `<select data-f="mounts.${i}.src" aria-label="保存先">${opts(stores.map((s) => s.id), m.src)}</select><span>→</span>${inp(`mounts.${i}.dst`, m.dst, 'コンテナ内のパス')}<label class="check"><input type="checkbox" data-f="mounts.${i}.ro"${m.ro ? ' checked' : ''}> 読取専用</label>`, '保存先を追加')}</fieldset>
        <fieldset><legend>環境変数 ${re}</legend>${rows('env', c.env, (e, i) => `${inp(`env.${i}.k`, e.k, '名前')}${inp(`env.${i}.v`, e.v, '値は変更しない', '値')}`, '環境変数を追加')}</fieldset>
        <fieldset class="wide"><legend>イメージ・上限・起動 ${re}</legend><div class="fpair"><label>イメージ<select data-f="image">${opts(images.map((x) => x.id), c.image)}</select></label><label>再起動<select data-f="restart">${opts(['no', 'always', 'on-failure', 'unless-stopped'], c.restart)}</select></label><label>CPU 数${inp('cpu', c.cpu, '上限なし', 'CPU 数')}</label><label>メモリ${inp('mem', c.mem, '上限なし（例: 512m）', 'メモリ')}</label><label class="full">起動コマンド${inp('cmd', c.cmd, 'イメージの既定', '起動コマンド')}</label></div></fieldset>
      </div><div class="ffoot" id="map-foot"></div>`;
    foot();
  }
  // 変更点の一覧。now：作り直さずに反映できる（ネットワークの接続・切断、TsuminiWin 側の設定）
  function changes() {
    const a = state.before, b = byId(a.id), out = [];
    const add = (name, x, y, now) => { if (x !== y) out.push({ name, from: x || 'なし', to: y || 'なし', now: !!now }); };
    const j = (l, f) => l.map(f).join('、');
    add('ネットワーク', j([...a.nets].sort(), String), j([...b.nets].sort(), String), true);
    add('自動起動', a.auto ? '自動' : '手動', b.auto ? '自動' : '手動', true);
    add('接続先の表示', j(a.links, (l) => `${l.to}:${l.port}`), j(b.links, (l) => `${l.to}:${l.port}`), true);
    add('イメージ', a.image, b.image);
    add('公開ポート', j(a.ports, (p) => `${p.host}→${p.to}`), j(b.ports, (p) => `${p.host}→${p.to}`));
    const m = (x) => `${x.src}→${x.dst}${x.ro ? '（読取専用）' : ''}`;
    add('保存先', j(a.mounts, m), j(b.mounts, m));
    const e = (x) => x.k + (x.v ? '（値を変更）' : '');
    add('環境変数', j(a.env, e), j(b.env, e));
    add('CPU', a.cpu, b.cpu); add('メモリ', a.mem, b.mem); add('再起動', a.restart, b.restart); add('起動コマンド', a.cmd, b.cmd);
    return out;
  }
  function problems() {
    const c = byId(state.before.id), out = [], port = (v) => /^\d+$/.test(v) && +v >= 1 && +v <= 65535;
    c.ports.forEach((p, i) => {
      if (!port(p.host) || !port(p.to)) out.push('公開ポートは 1〜65535 の数字で入力する');
      const other = containers.find((o) => o !== c && o.ports.some((x) => x.host === p.host));
      if (p.host && other) out.push(`PC のポート ${p.host} は ${other.id} が使用中`);
      if (p.host && c.ports.findIndex((x) => x.host === p.host) !== i) out.push(`PC のポート ${p.host} が重複している`);
    });
    if (c.mounts.some((m) => !m.dst.startsWith('/'))) out.push('保存先のコンテナ内のパスは / から始める');
    if (c.links.some((l) => !port(l.port))) out.push('接続先のポートは 1〜65535 の数字で入力する');
    if (c.env.some((e) => !e.k.trim())) out.push('環境変数の名前が空');
    return [...new Set(out)];
  }
  function foot() {
    const ch = changes(), bad = problems(), re = ch.filter((x) => !x.now).length;
    $('map-foot').innerHTML = `<span class="sm">${bad.length ? `<span class="mbad">⚠ ${bad.map(esc).join(' / ')}</span>` : ch.length ? `変更 <b>${ch.length}</b> 件：${re ? '反映にはコンテナの作り直しが必要' : '作り直さずに反映できる'}` : '<span class="muted">まだ変更はない</span>'}</span><span class="grow"></span><button type="button" class="btn" data-do="cancel">キャンセル</button><button type="button" class="btn primary" data-do="review"${ch.length && !bad.length ? '' : ' disabled'}>変更を確認…</button>`;
  }
  function review() {
    const ch = changes(), re = ch.some((x) => !x.now), a = state.before, b = byId(a.id), steps = [];
    if (re) {
      steps.push('入力した設定を検査する', `コンテナ ${b.id} を停止して削除する`, `新しい設定で ${b.id} を作成して起動する${b.nets.length ? `（ネットワーク ${b.nets[0]}）` : ''}`);
      if (b.nets.length > 1) steps.push(`ネットワーク ${b.nets.slice(1).join('、')} に接続する`);
    } else {
      b.nets.filter((n) => !a.nets.includes(n)).forEach((n) => steps.push(`ネットワーク ${n} に接続する`));
      a.nets.filter((n) => !b.nets.includes(n)).forEach((n) => steps.push(`ネットワーク ${n} から切断する`));
    }
    if (ch.some((x) => x.name === '自動起動' || x.name === '接続先の表示')) steps.push('TsuminiWin の設定を保存する');
    dialog(`${b.id} の変更を確認`, `<table class="t"><thead><tr><th>項目</th><th>変更前</th><th>変更後</th></tr></thead><tbody>${ch.map((x) => `<tr><td>${x.name}</td><td class="muted">${esc(x.from)}</td><td><b>${esc(x.to)}</b></td></tr>`).join('')}</tbody></table>
      <h3>行うこと</h3><ol>${steps.map((s) => `<li>${esc(s)}</li>`).join('')}</ol>
      ${re ? '<div class="fwarn"><b>コンテナを作り直します。</b>作業中は停止します。コンテナの中だけにあるデータは失われます。ボリュームと PC のフォルダの中身は残ります。</div>' : ''}`, re ? '作り直して反映' : '反映', () => {
      if (re) b.run = true;
      b.env.forEach((e) => { e.v = ''; });
      state.before = null; draw();
    });
  }
  function dialog(title, body, ok, done) {
    const d = $('map-dialog');
    d.innerHTML = `<form method="dialog"><h2>${esc(title)}</h2>${body}<div class="ffoot"><span class="grow"></span><button type="button" class="btn" data-back>戻る</button><button class="btn primary" value="ok">${ok}</button></div></form>`;
    d.querySelector('[data-back]').onclick = () => d.close('');
    d.returnValue = ''; d.onclose = () => { if (d.returnValue === 'ok') done(d); };
    d.showModal();
  }
  function create(kind) {
    const net = kind === 'net', list = net ? networks : stores;
    dialog(net ? 'ネットワークを作成' : 'ボリュームを作成', '<label class="fname">名前<input id="map-new" required pattern="[A-Za-z0-9][A-Za-z0-9_.\\-]*" title="英数字で始まり、英数字と _ . - だけ" autocomplete="off"></label>', '作成', () => {
      const id = $('map-new').value;
      if (!list.some((x) => x.id === id)) list.push(net ? { id, driver: 'bridge' } : { id, kind: 'volume' });
      if (!state.before) { state.unused = $('map-unused').checked = true; }
      draw();
    });
  }
  // 付け直したときは元の順に戻す（カードを置く枠が変わらないように）
  const toggleNet = (c, n) => {
    const on = c.nets.includes(n) ? c.nets.filter((x) => x !== n) : [...c.nets, n], old = state.before.nets;
    c.nets = [...old.filter((x) => on.includes(x)), ...on.filter((x) => !old.includes(x))];
  };
  // 編集中に図の項目を押したら、そのコンテナとのつながりを付け外しする
  function toggle(k) {
    const c = byId(state.before.id), [type, id] = k.split('|');
    if (type === 'net') toggleNet(c, id);
    else if (type === 'image') c.image = id;
    else if (type === 'store') { if (c.mounts.some((m) => m.src === id)) c.mounts = c.mounts.filter((m) => m.src !== id); else c.mounts.push(mount(id, '/' + (id.split('\\').pop() || 'data'))); }
    else return;
    draw();
  }
  function select(k, el) {
    state.sel = k === state.sel ? null : k;
    paint(); reveal(el);
  }
  // 下に出るパネルで、選んだ項目が隠れないようにする
  function reveal(el) {
    if (!state.sel || !el) return;
    el.style.scrollMarginBottom = $('map-detail').offsetHeight + 28 + 'px'; el.style.scrollMarginTop = '80px';
    el.scrollIntoView({ block: 'nearest' });
  }
  $('map-canvas').addEventListener('click', (e) => {
    const make = e.target.closest('[data-create]'), n = e.target.closest('[data-key]');
    if (make) create(make.dataset.create); else if (n) { if (state.before) toggle(n.dataset.key); else select(n.dataset.key, n); }
  });
  $('map-detail').addEventListener('click', (e) => {
    const b = e.target.closest('button');
    if (!b) return;
    const c = state.sel && byId(state.sel.slice(3)), { do: act, add, del } = b.dataset;
    if (act === 'close') select(null);
    else if (act === 'edit') { state.before = clone(c); draw(); reveal(document.querySelector('.mcard.sel')); }
    else if (act === 'cancel') { containers = containers.map((x) => x.id === state.before.id ? state.before : x); state.before = null; draw(); }
    else if (act === 'review') review();
    else if (add) { c[add].push({ links: { to: containers.find((o) => o !== c).id, port: '', by: '' }, ports: { host: '', to: c.listen[0] || '' }, mounts: mount(stores[0].id, ''), env: { k: '', v: '' } }[add]); draw(); }
    else if (del) {
      const [name, i] = del.split('.'), gone = c[name].splice(+i, 1)[0];
      if (name === 'env') c.links = c.links.filter((l) => !l.by || l.by !== gone.k); // 推定の元が無くなる
      draw();
    }
  });
  $('map-detail').addEventListener('input', (e) => {
    const t = e.target;
    if (!state.before) return;
    const c = byId(state.before.id);
    if (t.dataset.net) toggleNet(c, t.dataset.net);
    else if (t.dataset.f) { const path = t.dataset.f.split('.'), last = path.pop(); path.reduce((o, k) => o[k], c)[last] = t.type === 'checkbox' ? t.checked : t.value; }
    draw(true); foot();
  });
  addEventListener('keydown', (e) => { if (e.key === 'Escape' && state.sel && !state.before && !$('map-dialog').open) select(null); });
  $('map-running').onchange = (e) => { state.running = e.target.checked; state.sel = null; draw(); };
  $('map-unused').onchange = (e) => { state.unused = e.target.checked; state.sel = null; draw(); };
  new ResizeObserver(() => { if ($('map-canvas').offsetWidth) wires(related()); }).observe($('map-canvas'));
  draw();
})();
