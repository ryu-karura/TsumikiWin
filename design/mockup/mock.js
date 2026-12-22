// モックアップ用の画面切替のみ。データはすべてダミー（API・Rust には接続しない）
const titles = { home:'ホーム', map:'構成図', containers:'コンテナ', images:'イメージ', volumes:'ボリューム', networks:'ネットワーク', builds:'ビルド', jobs:'ジョブ・操作ログ', registry:'レジストリ', service:'サービス', settings:'設定' };
function route() {
  const h = (location.hash || '#login').slice(1);
  const login = h === 'login';
  document.getElementById('login').hidden = !login;
  document.getElementById('app').hidden = login;
  if (login) return;
  const p = titles[h] ? h : 'home';
  document.querySelectorAll('.page').forEach(s => s.classList.toggle('on', s.dataset.page === p));
  document.querySelectorAll('.navitem').forEach(a => a.classList.toggle('active', a.dataset.page === p));
  document.getElementById('crumb').textContent = 'Workspace / ' + titles[p];
}
addEventListener('hashchange', route);
route();
