// 単体モード（サービス未登録・パスワードなし）の E2E。
// 前提：`tsumikiwin-svc standalone --wslc <偽wslc>` を起動済みで、その 1 行目の URL を TSW_STANDALONE_URL に渡す。
import { chromium } from "playwright";
import assert from "node:assert/strict";

const LAUNCH = process.env.TSW_STANDALONE_URL;
if (!LAUNCH) { console.error("TSW_STANDALONE_URL が必要です"); process.exit(2); }
const origin = new URL(LAUNCH).origin;
const results = [];
async function step(name, fn) {
  try { await fn(); results.push([true, name]); console.log("ok   ", name); }
  catch (e) { results.push([false, name]); console.log("FAIL ", name, "\n     ", e.message.split("\n")[0]); }
}

const browser = await chromium.launch();
const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
const page = await ctx.newPage();
const pageErrors = [];
page.on("pageerror", (e) => pageErrors.push(String(e)));

await step("誤った起動トークンは拒否される", async () => {
  const r = await ctx.request.get(`${origin}/launch?k=wrong`, { maxRedirects: 0 });
  assert.equal(r.status(), 403);
});

await step("起動トークンがない画面は現在のユーザーで接続できない", async () => {
  await page.goto(origin);
  await page.waitForSelector(".login-wrap .msg.ng");
  assert.equal(await page.locator("#connect-current").isDisabled(), true);
  const r = await ctx.request.post(`${origin}/api/auth/current`, { headers: { "x-tsw-connect": "1" } });
  assert.equal(r.status(), 403);
});

await step("起動 URL を開くとログイン画面が出て、別のユーザーは押せない", async () => {
  await page.goto(LAUNCH);
  await page.waitForSelector("button.primary:not([disabled])");
  assert.equal(await page.locator("#connect-other").isDisabled(), true);
  assert.equal(await page.locator("input[type=password]").count(), 0);
});

await step("別のパソコンを選ぶと接続先の選択が出て、戻れる", async () => {
  await page.click("#connect-remote");
  await page.click("button.primary");
  await page.waitForSelector("#remote-picker .empty");
  await page.click("#picker-add");
  await page.fill("#remote-name", "見本");
  await page.fill("#remote-host", "srv.invalid");
  await page.click("#remote-save");
  await page.waitForSelector("#remote-picker [data-remote='見本']");
  await page.click("#picker-back");
  await page.waitForSelector("#connect-remote.on");
  await page.click("#connect-current");
});

await step("現在のユーザーで接続するとホームが出る", async () => {
  await page.click("button.primary");
  await page.waitForSelector(".stats");
  assert.equal(await page.locator(".login-wrap").count(), 0);
});

await step("コンテナ一覧が取得できる", async () => {
  await page.click("a.navitem:has-text('コンテナ')");
  await page.waitForSelector("table tbody tr");
  assert.match(await page.locator("table").innerText(), /web/);
});

await step("設定ページが単体モードを表示する", async () => {
  await page.click("a.navitem:has-text('設定')");
  await page.waitForFunction(() => document.querySelector("#mode-name")?.textContent.includes("単体モード"));
  assert.match(await page.locator("#mode-panel").innerText(), /未登録/);
});

await step("保存データに、この PC の行が出る", async () => {
  await page.waitForSelector("#data-panel tr[data-kind=local]");
  assert.match(await page.locator("#data-panel").innerText(), /ローカル・wslc/);
});

await step("設定からサービス管理を開ける。未登録で、Windows 以外では登録できない", async () => {
  await page.click("#open-service");
  await page.waitForFunction(() => document.querySelector("#service-state")?.textContent === "未登録");
  assert.equal(await page.locator("#register-btn").isDisabled(), true);
  assert.equal(await page.locator("#unregister-btn").count(), 0);
  assert.equal(await page.locator(".choice[data-value='manual']").isDisabled(), true);
  assert.match(await page.locator(".msg").first().innerText(), /Windows のみ/);
  // API でも拒否される
  const csrf = await page.evaluate(async () => (await (await fetch("/api/auth/me")).json()).csrf_token);
  const r = await ctx.request.post(`${origin}/api/service/register`, { headers: { "x-csrf-token": csrf } });
  assert.equal(r.status(), 409);
  await page.click("a.navitem:has-text('設定')");
  await page.waitForSelector("#autostart-list li");
});

// 画面は保存の完了より先に変わるため、保存と取り直しが終わるまで待つ
const saveAutostart = async (selector) => {
  const done = (method) => page.waitForResponse((r) => r.url().endsWith("/api/autostart") && r.request().method() === method);
  await Promise.all([done("PUT"), done("GET"), page.click(selector)]);
};

await step("設定でコンテナを自動起動にでき、起動順を変えられる", async () => {
  await page.waitForSelector("#autostart-list li[data-name='db']");
  assert.match(await page.locator("#autostart-when").innerText(), /単体モード/);
  await saveAutostart("li[data-name='db'] .seg button:has-text('自動')");
  await saveAutostart("li[data-name='web'] .seg button:has-text('自動')");
  await page.waitForFunction(() => document.querySelector("#auto-count")?.textContent === "2");
  await saveAutostart("li[data-name='web'] button[aria-label='先に起動']");
  await page.waitForFunction(() => document.querySelector("#autostart-list li")?.dataset.name === "web");
  const r = await ctx.request.get(`${origin}/api/autostart`);
  assert.deepEqual((await r.json()).containers, ["web", "db"]);
});

await step("単体モードでは、サインインしていない間の動作を有効にできず、理由が出る", async () => {
  await page.waitForSelector("#unattended-reason");
  assert.match(await page.locator("#unattended-reason").innerText(), /サービス/);
  assert.equal(await page.locator("#unattended .seg button:has-text('有効')").isDisabled(), true);
});

await step("常駐処理を停止・開始でき、スケジュールの画面にも出る", async () => {
  const state = (t) => page.waitForFunction((t) => document.querySelector("#worker-state")?.textContent === t, t);
  await state("動作中");
  assert.equal(await page.locator("#worker .tasks li").count(), 3);
  await page.click("#worker-toggle");
  await state("停止中");
  if (process.env.SHOT_DIR) await page.screenshot({ path: `${process.env.SHOT_DIR}/worker.png` });
  await page.click("a.navitem:has-text('スケジュール')");
  await page.waitForSelector("#schedule-stopped");
  await page.click("a.navitem:has-text('設定')");
  await state("停止中");
  await page.click("#worker-toggle");
  await state("動作中");
  await page.waitForSelector("#autostart-list li");
});

await step("自動起動を今すぐ実行すると結果が出る", async () => {
  await page.click("#autostart-run");
  await page.waitForSelector("#autostart-last");
  assert.match(await page.locator(".msg.ok").innerText(), /2 件すべて成功/);
  // 異常終了したときの再起動ポリシーと、最後に確認した回数
  const rst = (n) => page.locator(`#autostart-list li[data-name='${n}'] .rst`);
  await rst("db").waitFor();
  assert.match(await rst("db").innerText(), /on-failure:3.*3 回再起動した後、中止（終了コード 1）/);
  assert.match(await rst("web").innerText(), /再起動ポリシー no$/);
  if (process.env.SHOT_DIR) await page.screenshot({ path: `${process.env.SHOT_DIR}/settings.png` });
});

await step("コンテナ一覧に起動方法が出て、手動に戻せる", async () => {
  await page.click("a.navitem:has-text('コンテナ')");
  await page.waitForSelector("tr:has-text('db') button.pill.on");
  await saveAutostart("tr:has-text('db') button.pill");
  await page.waitForSelector("tr:has-text('db') button.pill:not(.on)");
  const r = await ctx.request.get(`${origin}/api/autostart`);
  assert.deepEqual((await r.json()).containers, ["web"]);
});

await step("公開ポートをブラウザーで開け、除外リストのポートはリンクにならない", async () => {
  const cell = page.locator("tr:has-text('web') td.ports");
  const link = cell.locator("a.portlink");
  await link.waitFor();
  assert.equal(await link.count(), 1);
  assert.match(await cell.innerText(), /8080 ↗\s*2525/);
  if (process.env.SHOT_PORTS) await page.screenshot({ path: process.env.SHOT_PORTS });
  await ctx.route("http://localhost:8080/**", (r) => r.fulfill({ body: "web" }));
  const [popup] = await Promise.all([ctx.waitForEvent("page"), link.click()]);
  await popup.waitForLoadState();
  assert.equal(popup.url(), "http://localhost:8080/");
  await popup.close();
});

await step("除外リストを変更でき、既定に戻せる", async () => {
  // 同じ場所に保存した、ほかの設定は残す
  const csrf = await page.evaluate(async () => (await (await fetch("/api/auth/me")).json()).csrf_token);
  await ctx.request.put(`${origin}/api/settings/user`, { headers: { "x-csrf-token": csrf }, data: { other: 1 } });
  const saved = async () => (await ctx.request.get(`${origin}/api/settings/user`)).json();
  await page.click("a.navitem:has-text('設定')");
  const text = page.locator("#browser-exclude");
  await page.waitForFunction(() => document.querySelector("#browser-exclude")?.value.includes("25"));
  const initial = await text.inputValue();
  if (process.env.SHOT_EXCLUDE) await page.screenshot({ path: process.env.SHOT_EXCLUDE, fullPage: true });
  await text.fill("80, smtp");
  await page.click("#browser-save");
  assert.match(await page.locator("#browser-panel .msg.ng").innerText(), /smtp/);
  assert.deepEqual(await saved(), { other: 1 });
  await text.fill("8000-8100");
  await page.click("#browser-save");
  await page.waitForSelector("#browser-panel .msg.ok");
  assert.deepEqual(await saved(), { other: 1, browser_exclude: "8000-8100" });
  await page.click("a.navitem:has-text('コンテナ')");
  await page.waitForSelector("a.portlink:has-text('2525')");
  assert.equal(await page.locator("a.portlink").count(), 1);
  await page.click("a.navitem:has-text('設定')");
  await page.waitForFunction(() => document.querySelector("#browser-exclude")?.value === "8000-8100");
  await page.click("#browser-reset");
  await page.waitForSelector("#browser-panel .msg.ok");
  assert.equal(await text.inputValue(), initial);
  assert.deepEqual(await saved(), { other: 1 });
});

const noOverflow = () => page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth);

await step("見本からバックアップの手順を登録して実行でき、手順ごとの記録が残る", async () => {
  await page.click("a.navitem:has-text('スケジュール')");
  assert.match(await page.locator("#schedule-when").innerText(), /単体モード/);
  await page.click("#schedule-add");
  await page.click("#sample-backup");
  const rows = page.locator(".sched-row");
  assert.equal(await rows.count(), 4);
  await page.click("#sched-save");
  await page.waitForSelector(".dialog .msg.ng:has-text('手順 1')"); // コンテナが空
  for (const i of [0, 1, 3]) await rows.nth(i).locator("[data-f=container]").fill("db");
  assert.equal(await rows.nth(3).locator("[data-f=run]").inputValue(), "always");
  await rows.nth(2).locator("[data-f=volume]").fill("data");
  await rows.nth(2).locator("[data-f=dir]").fill("C:\\backup");
  await page.fill("#sched-time", "03:30");
  await page.setViewportSize({ width: 420, height: 900 });
  assert.equal(await noOverflow(), true);
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.click("#sched-save");
  const row = page.locator(".sched[data-name='データベースのバックアップ']");
  await row.waitFor();
  assert.match(await row.innerText(), /毎日 03:30[\s\S]*db の停止を確認[\s\S]*必ず、db を起動/);
  await row.locator("button:has-text('今すぐ実行')").click();
  await row.locator(".badge.run:has-text('成功')").waitFor();
  await row.locator("button:has-text('記録')").click();
  await page.waitForSelector(".sched-history .mark");
  assert.match(await page.locator(".sched-history").innerText(), /C:\\backup\\data-\d{8}-\d{6}\.tar に書き出しました/);
  await page.click(".sched-history button:has-text('閉じる')");
  await page.setViewportSize({ width: 760, height: 900 });
  assert.equal(await noOverflow(), true);
  await page.setViewportSize({ width: 1440, height: 900 });
});

await step("証明書の見本は、変化が無い 2 回目にはリロードしない", async () => {
  await page.click("#schedule-add");
  await page.click("#sample-cert");
  for (const i of [0, 1]) await page.locator(".sched-row").nth(i).locator("[data-f=container]").fill("web");
  await page.click("#sched-save");
  const row = page.locator(".sched[data-name='証明書の更新を反映']");
  await row.locator("button:has-text('今すぐ実行')").click();
  await row.locator(":text('2 件の手順が終わりました')").waitFor();
  await row.locator("button:has-text('今すぐ実行')").click();
  await row.locator(":text('変化が無いため省略')").waitFor();
});

await step("スケジュールの手順を並べ替え・削除でき、無効化・削除できる", async () => {
  const row = page.locator(".sched[data-name='データベースのバックアップ']");
  await row.locator("button:has-text('編集')").click();
  const rows = page.locator(".sched-row");
  assert.equal(await rows.nth(2).locator("[data-f=dir]").inputValue(), "C:\\backup");
  await rows.nth(1).locator("[aria-label='手順を外す']").click();
  await rows.nth(2).locator("[aria-label='手順を前へ']").click();
  assert.equal(await rows.nth(1).locator("[data-f=op]").inputValue(), "start");
  await page.selectOption("#sched-kind", "interval");
  await page.fill("#sched-minutes", "120");
  await page.click("#sched-save");
  await page.locator(".sched:has-text('2 時間ごと')").waitFor();
  assert.equal(await row.locator(".sched-steps li").count(), 3);
  await row.locator("button.pill.on").click();
  await page.locator(".sched.off:has-text('予定なし')").waitFor();
  for (const n of [1, 0]) {
    page.once("dialog", (d) => d.accept());
    await page.locator(".sched button.danger").first().click();
    await page.waitForFunction((n) => document.querySelectorAll(".sched").length === n, n);
  }
});

await step("イメージから作成のみができ、設定が履歴に残る", async () => {
  await page.click("a.navitem:has-text('イメージ')");
  await page.locator("tbody tr", { hasText: "nginx" }).locator("button:has-text('コンテナ作成')").click();
  assert.equal(await page.inputValue("#run-image"), "nginx:latest");
  await page.fill("#run-name", "from-image");
  await page.fill("#run-env", "PW=himitsu\nMODE=dev");
  await page.click("#create-submit");
  await page.waitForSelector(".msg.ok");
  const log = await (await ctx.request.get(`${origin}/api/console`)).json();
  assert.ok(log.entries.some((e) => /container create .*--name from-image .*nginx:latest/.test(e.command)));
});

await step("履歴から入力でき、値の無い環境変数は確認のうえ指定しない", async () => {
  await page.locator("tbody tr", { hasText: "nginx" }).locator("button:has-text('コンテナ作成')").click();
  await page.waitForFunction(() => document.querySelectorAll("#history-select option").length === 2);
  await page.selectOption("#history-select", { index: 1 });
  assert.equal(await page.inputValue("#run-name"), "from-image");
  assert.equal(await page.inputValue("#run-env"), "PW=\nMODE=");
  assert.match(await page.locator("#masked-note").innerText(), /PW, MODE/);
  await page.fill("#run-env", "PW=\nMODE=prod");
  let asked = "";
  page.once("dialog", (d) => { asked = d.message(); d.accept(); });
  await page.click("#run-submit");
  await page.waitForFunction(() => !document.querySelector(".dialog"));
  assert.match(asked, /（PW）/);
  const log = await (await ctx.request.get(`${origin}/api/console`)).json();
  const run = log.entries.map((e) => e.command).find((c) => /container run .*from-image/.test(c));
  assert.match(run, /MODE=\*\*\*/);
  assert.ok(!run.includes("PW="));
});

await step("履歴をテンプレートに保存して選べ、イメージ欄は変わらない。履歴は消せる", async () => {
  await page.locator("tbody tr", { hasText: "nginx" }).locator("button:has-text('コンテナ作成')").click();
  await page.waitForFunction(() => document.querySelectorAll("#history-select option").length === 3);
  await page.selectOption("#history-select", { index: 1 });
  await page.fill("#run-image", "redis:7");
  await page.fill("#template-name", "tmpl");
  await page.click("#template-save");
  await page.waitForFunction(() => document.querySelectorAll("#template-select option").length === 2);
  await page.fill("#run-image", "nginx:1");
  await page.fill("#run-name", "x");
  await page.selectOption("#template-select", { index: 1 });
  assert.equal(await page.inputValue("#run-name"), "from-image");
  assert.equal(await page.inputValue("#run-image"), "nginx:1");
  assert.equal(await page.inputValue("#history-select"), "");
  await page.selectOption("#history-select", { index: 1 });
  assert.equal(await page.inputValue("#template-select"), "");
  await page.setViewportSize({ width: 760, height: 900 });
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth), 0);
  assert.equal(await page.evaluate(() => { const d = document.querySelector(".dialog"); return d.scrollWidth - d.clientWidth; }), 0);
  await page.setViewportSize({ width: 1440, height: 900 });
  if (process.env.SHOT) await page.screenshot({ path: process.env.SHOT });
  page.once("dialog", (d) => d.accept());
  await page.click("#history-remove");
  await page.waitForFunction(() => document.querySelectorAll("#history-select option").length === 2);
  page.once("dialog", (d) => d.accept());
  await page.click("#history-clear");
  await page.waitForFunction(() => document.querySelectorAll("#history-select option").length === 1);
  await page.click(".dialog button:has-text('キャンセル')");
});

await step("イメージをビルドでき、シークレットの値は画面にも記録にも出ない", async () => {
  await page.click("#build-open");
  await page.fill("#build-context", '"C:\\work\\app"'); // 「パスのコピー」の引用符つき
  await page.fill("#build-tags", "app:1.0");
  await page.fill("#build-args", "VERSION=1");
  assert.equal(await page.locator("#build-args-warn").count(), 0);
  await page.fill("#build-args", "API_TOKEN=x");
  assert.match(await page.locator("#build-args-warn").innerText(), /API_TOKEN/);
  await page.fill("#build-args", "VERSION=1");
  await page.click("#secret-add");
  await page.click("#secret-add");
  const rows = page.locator(".secret-row");
  await rows.nth(0).locator(".secret-id").fill("aws_credentials");
  await rows.nth(0).locator(".secret-text").fill("C:\\keys\\credentials");
  await rows.nth(1).locator(".secret-id").fill("api_key");
  await rows.nth(1).locator("select").selectOption("value");
  const value = rows.nth(1).locator(".secret-text");
  assert.equal(await value.getAttribute("type"), "password");
  // 渡し方を変えると、入力した値は消える（伏せ字でない欄に出さない）
  await value.fill("himitsu-build");
  await rows.nth(1).locator("select").selectOption("env");
  assert.equal(await value.inputValue(), "");
  await rows.nth(1).locator("select").selectOption("value");
  await page.click("#build-submit");
  assert.match(await page.locator("#build-error").innerText(), /api_key: 値を入力/);
  await value.fill("himitsu-build");
  assert.match(await page.locator("#secret-example").innerText(), /id=aws_credentials[\s\S]*id=api_key,env=API_KEY/);
  for (const width of [760, 420]) {
    await page.setViewportSize({ width, height: 900 });
    if (width === 760) assert.equal(await noOverflow(), true);
    assert.equal(await page.evaluate(() => { const d = document.querySelector(".dialog"); return d.scrollWidth - d.clientWidth; }), 0, `幅 ${width}`);
  }
  await page.setViewportSize({ width: 1440, height: 1100 });
  if (process.env.SHOT_BUILD) await page.locator("#build-dialog").screenshot({ path: process.env.SHOT_BUILD });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.click("#build-submit");
  await page.waitForSelector(".msg.ok:has-text('ビルドを開始しました')");
  await page.click("a.navitem:has-text('ジョブ')");
  await page.locator("tr:has-text('app:1.0') button:has-text('ログ')").click();
  const log = await page.locator("pre.log").innerText();
  assert.match(log, /building C:\\work\\app/);
  assert.match(log, /api_key=\*\*\*/);
  await page.click(".dialog button:has-text('閉じる')");
  for (const url of ["jobs", "console"]) {
    assert.ok(!(await (await ctx.request.get(`${origin}/api/${url}`)).text()).includes("himitsu-build"), url);
  }
});

await step("共通のシークレットを登録し、コンテナの作成で選べる", async () => {
  await page.click("a.navitem:has-text('シークレット')");
  const row = page.locator("tr[data-secret='db_password']");
  await row.waitFor();
  assert.match(await row.innerText(), /web[\s\S]*db/);
  if (process.env.SHOT_SECRETS) await page.screenshot({ path: process.env.SHOT_SECRETS });
  await page.click("#shared-secret-add");
  await page.fill("#shared-secret-name", "db_password");
  await page.fill("#shared-secret-value", "himitsu-shared");
  await page.click("#shared-secret-save");
  assert.match(await page.locator("#shared-secret-error").innerText(), /既にあります/);
  assert.equal(await page.locator("#shared-secret-value").evaluate((e) => getComputedStyle(e).webkitTextSecurity), "disc");
  await page.fill("#shared-secret-name", "api_key");
  await page.fill("#shared-secret-value", "himitsu-shared\n2 行目");
  if (process.env.SHOT_SECRET_ADD) await page.locator(".dialog").screenshot({ path: process.env.SHOT_SECRET_ADD });
  await page.click("#shared-secret-save");
  await page.waitForSelector(".msg.ok:has-text('api_key を登録しました')");
  await row.locator("button:has-text('値を変更')").click();
  assert.equal(await page.locator("#shared-secret-value").inputValue(), "");
  await page.fill("#shared-secret-value", "himitsu-shared-2");
  await page.click("#shared-secret-save");
  await page.waitForSelector(".msg.ok:has-text('再起動')");
  await page.setViewportSize({ width: 420, height: 900 });
  assert.equal(await noOverflow(), true);
  await page.setViewportSize({ width: 1440, height: 900 });

  await page.click("a.navitem:has-text('コンテナ')");
  await page.click("button.primary:has-text('実行')");
  const box = page.locator("#run-secrets input[data-secret='db_password']");
  await box.check();
  const volumes = page.locator("#run-volumes");
  assert.equal(await volumes.inputValue(), "tsw-secret-db_password:/run/secrets/db_password:ro");
  if (process.env.SHOT_SECRET_RUN) await page.locator(".dialog").screenshot({ path: process.env.SHOT_SECRET_RUN });
  await volumes.fill("data:/data\ntsw-secret-db_password:/run/secrets/db_password:ro");
  await box.uncheck();
  assert.equal(await volumes.inputValue(), "data:/data");
  await page.click(".dialog button:has-text('キャンセル')");
  for (const url of ["jobs", "console", "secrets"]) {
    assert.ok(!(await (await ctx.request.get(`${origin}/api/${url}`)).text()).includes("himitsu-shared"), url);
  }
});

await step("起動中のコンテナだけでターミナルを開け、コマンドを実行できる", async () => {
  await page.click("a.navitem:has-text('コンテナ')");
  const button = (name) => page.locator("tbody tr", { hasText: name }).locator("button.term-open");
  await button("web").waitFor();
  assert.equal(await button("db").isDisabled(), true); // 停止中
  await button("web").click();
  const text = () => page.locator(".term-screen .xterm-rows").innerText();
  const shows = (t) => page.waitForFunction((t) => document.querySelector(".term-screen .xterm-rows")?.textContent.replaceAll("\u00a0", " ").includes(t), t);
  await shows("fake /bin/sh");
  assert.equal(await page.locator("#terminal-state").innerText(), "接続済み");
  // 開いたらすぐに打てる
  await page.keyboard.type("echo himitsu-term");
  await page.keyboard.press("Enter");
  await shows("exec: echo himitsu-term");
  if (process.env.SHOT_TERMINAL) await page.screenshot({ path: process.env.SHOT_TERMINAL });
  await page.keyboard.type("exit 3");
  await page.keyboard.press("Enter");
  await page.waitForSelector("#terminal-message:has-text('終了コード 3')");
  await page.click("#terminal-restart");
  await page.waitForFunction(() => document.querySelector("#terminal-state")?.textContent === "接続済み");
  await shows("fake /bin/sh");
  assert.ok(!(await text()).includes("himitsu-term"));
  await page.selectOption("#terminal-shell", "/bin/bash");
  await shows("fake /bin/bash");
  // Ctrl+V は貼り付けになる
  await ctx.grantPermissions(["clipboard-read", "clipboard-write"], { origin });
  await page.evaluate(() => navigator.clipboard.writeText("pasted-line"));
  await page.locator(".term-screen .xterm-helper-textarea").focus();
  await page.keyboard.press("Control+V");
  await page.keyboard.press("Enter");
  await shows("exec: pasted-line");
  for (const width of [760, 420]) {
    await page.setViewportSize({ width, height: 700 });
    if (width === 760) assert.equal(await noOverflow(), true);
    assert.equal(await page.evaluate(() => { const d = document.querySelector("#terminal-dialog"); return d.scrollWidth - d.clientWidth; }), 0, `幅 ${width}`);
  }
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.click("#terminal-dialog button:has-text('閉じる')");
  await page.waitForFunction(() => !document.querySelector("#terminal-dialog"));
  const log = await (await ctx.request.get(`${origin}/api/console`)).text();
  assert.match(log, /container exec --interactive --tty aaaa1111 \/bin\/sh/);
  assert.ok(!log.includes("himitsu-term"));
});

await step("コンソールを開くと、実行ごとのタブにコマンドと結果が出る", async () => {
  await page.click("#console-toggle");
  await page.waitForSelector("#console");
  await page.click("a.navitem:has-text('コンテナ')");
  await page.locator("tbody tr", { hasText: "db" }).locator("td.act button").first().click();
  await page.waitForSelector("#console .cl-tab[data-id] .cl-tab-main:has-text('コンテナ · container start')", { timeout: 10000 });
  await page.waitForFunction(() => document.querySelector("#console-detail .cl-status")?.textContent.includes("成功"));
  assert.match(await page.locator("#console-detail .cl-cmd").innerText(), /wslc container start bbbb2222/);
});

await step("並行実行は別のタブ、同じ画面の終わったタブは再利用する", async () => {
  // 偽 wslc は引数に hang を含むと終わらない＝実行中のまま
  const csrf = await page.evaluate(async () => (await (await fetch("/api/auth/me")).json()).csrf_token);
  page.evaluate((t) => fetch("/api/containers/actions", { method: "POST", headers: { "content-type": "application/json", "x-csrf-token": t, "x-tsw-screen": "containers" }, body: JSON.stringify({ action: "start", ids: ["hang"] }) }).then(() => {}, () => {}), csrf).catch(() => {});
  await page.waitForSelector("#console .cl-tab.run", { timeout: 10000 });
  const tabs = () => page.locator("#console .cl-tab[data-id]").count();
  // 実行中の hang のタブ＋前の db のタブ（終わっていたので hang に再利用された）
  assert.equal(await tabs(), 1);
  await page.locator("tbody tr", { hasText: "web" }).locator("td.act button").nth(1).click(); // 再起動
  await page.waitForSelector("#console .cl-tab-main:has-text('container restart')", { timeout: 10000 });
  assert.equal(await tabs(), 2, "実行中のタブには混ぜない");
  assert.equal(await page.locator("#console .cl-tab.run").count(), 1);
  // 同じ画面の次の実行は、終わった restart のタブを再利用する
  await page.locator("tbody tr", { hasText: "db" }).locator("td.act button").first().click();
  await page.waitForSelector("#console .cl-tab-main:has-text('container start bbbb2222')", { timeout: 10000 });
  assert.equal(await tabs(), 2);
  // 別の画面の実行は新しいタブ
  await page.click("a.navitem:has-text('ボリューム')");
  await page.evaluate((t) => fetch("/api/volumes/prune", { method: "POST", headers: { "content-type": "application/json", "x-csrf-token": t, "x-tsw-screen": "volumes" }, body: "{}" }), csrf);
  await page.waitForSelector("#console .cl-tab-main:has-text('ボリューム · volume prune')", { timeout: 10000 });
  assert.equal(await tabs(), 3);
  // 一覧タブには全部が 1 行ずつ
  await page.click("#console-tab-list");
  assert.ok((await page.locator("#console .cl-row").count()) >= 4);
});

await step("コンソールの表示は再読み込み後も保たれ、閉じられる", async () => {
  await page.reload();
  await page.waitForSelector("#console");
  await page.click("#console-close");
  assert.equal(await page.locator("#console").count(), 0);
  assert.equal(await page.locator("#console-toggle").getAttribute("aria-pressed"), "false");
  await page.click("#console-toggle");
  await page.waitForSelector("#console");
});

await step("接続図は積み木で出て、選ぶ・変えることができる", async () => {
  await page.click("a.navitem:has-text('接続図')");
  await page.waitForSelector(".btag[data-key='ct|web']");
  assert.equal(await page.locator(".btag:not(.guest)").count(), 2);
  assert.match(await page.locator(".btag[data-key='ct|web']").first().innerText(), /localhost:8080 → 80/);
  assert.match(await page.locator(".btag[data-key='ct|db']").first().innerText(), /ネットワーク内 5432/);
  // 環境変数に相手の名前があっても、つながっていなければ線は出ない
  await page.waitForFunction(() => document.querySelectorAll("#map-stage .bfloor .keep").length > 0);
  assert.equal(await page.locator("#map-stage .bfloor .link").count(), 0);
  await page.locator(".btag[data-key='ct|web']").first().click();
  assert.match(await page.locator("#map-detail").innerText(), /設定を変更/);
  // 編集中は、板のクリックでネットワークを付け外しできる。図にもすぐ反映する
  await page.click("#map-edit");
  const nets = () => page.locator("#map-detail input[data-net]:checked").count();
  const before = await nets();
  await page.locator(".btray[data-key='net|bridge'] text").dispatchEvent("click");
  assert.equal(await nets(), before - 1);
  // つながるネットワークは 1 つのタブ。つながりが切れると分かれ、編集中のコンテナのタブを開いたままにする
  const tabs = () => page.locator("#map-tabs [role=tab]").count();
  const joined = await tabs();
  for (const box of await page.locator("#map-detail input[data-net]:checked").all()) await box.uncheck();
  assert.match(await page.locator("#map-tabs [aria-selected=true]").innerText(), /ネットワークなし/);
  assert.equal(await page.locator(".btag[data-key='ct|web']").count(), 1);
  assert.ok((await tabs()) > joined);
  await page.click("#map-cancel");
  await page.keyboard.press("Escape");
  // 見せ方の選択は、画面を移っても残る
  await page.click("#map-lines");
  await page.waitForSelector(".mcard");
  await page.click("a.navitem:has-text('ホーム')");
});

await step("接続図の線の図に、つながりと公開ポートが出る", async () => {
  await page.click("a.navitem:has-text('接続図')");
  await page.waitForSelector(".mcard[data-key='ct|web']");
  assert.equal(await page.locator(".mcard").count(), 2);
  assert.match(await page.locator(".mcard[data-key='ct|web']").innerText(), /localhost:8080 → 80/);
  assert.match(await page.locator(".mcard[data-key='ct|db']").innerText(), /ネットワーク内 5432\s*PC への公開なし/);
  await page.waitForFunction(() => document.querySelectorAll("#map-wires .store").length === 4);
  assert.equal(await page.locator("#map-wires .link").count(), 0);
  assert.ok(!(await page.locator("#map-canvas").innerText()).includes("確認できない"));
  await page.click(".mcard[data-key='ct|db']");
  assert.match(await page.locator("#map-live").innerText(), /なし（停止中）/);
  assert.match(await page.locator("#map-restarts").innerText(), /on-failure:3\s*3 回再起動した後、中止/);
  assert.match(await page.locator(".mcard[data-key='ct|db']").innerText(), /⚠ 再起動を中止/);
  assert.ok(!(await page.content()).includes("himitsu"), "環境変数の値は画面に出さない");
});

await step("接続図で設定を変え、確認してから反映できる", async () => {
  await page.click(".mcard[data-key='ct|db'].sel"); // 選択を外す
  await page.click(".mcard[data-key='ct|web']");
  assert.equal(await page.locator("#map-detail a.portlink").getAttribute("href"), "http://localhost:8080");
  await page.click("#map-edit");
  assert.equal(await page.locator("#map-review").isDisabled(), true);
  // ネットワークだけなら作り直さない。図にはすぐ反映する
  await page.uncheck("#map-detail input[data-net='bridge']");
  assert.match(await page.locator(".ffoot").innerText(), /作り直さずに/);
  assert.match(await page.locator(".mnet[data-net='bridge']").innerText(), /未使用/);
  // 不正な入力では進めない。入力中に入力欄のフォーカスを失わない
  const host = page.locator("#map-ports input").first();
  await host.fill("99999");
  assert.equal(await page.locator("#map-review").isDisabled(), true);
  await host.fill("");
  await host.pressSequentially("8081");
  assert.match(await page.locator(".mcard[data-key='ct|web']").innerText(), /localhost:8081/);
  await page.click(".mnode[data-key='store|data']"); // 図のクリックで保存先を付ける
  assert.equal(await page.locator("#map-mounts .frow").count(), 3);
  // 再起動の上限の回数は on-failure のときだけ
  const max = page.locator("#map-restart-max");
  assert.equal(await max.isDisabled(), true);
  await page.selectOption("#map-detail select[aria-label='再起動']", "on-failure");
  await max.fill("0");
  assert.equal(await page.locator("#map-review").isDisabled(), true);
  await max.fill("5");
  if (process.env.SHOT_DIR) await page.screenshot({ path: `${process.env.SHOT_DIR}/map-edit.png`, fullPage: true });
  await page.click("#map-review");
  assert.match(await page.locator("#map-confirm").innerText(), /作り直します[\s\S]*失われます/);
  await page.click("#map-apply");
  await page.waitForSelector(".msg.ok:has-text('変更を反映しました')");
  assert.equal(await page.locator("#map-review").count(), 0);
  const log = await (await ctx.request.get(`${origin}/api/console`)).json();
  const create = log.entries.map((e) => e.command).find((c) => /container create .*--name web /.test(c));
  assert.match(create, /--publish 8081:80 .*data:\/data/);
  assert.match(create, /--restart on-failure:5/);
  assert.match(create, /DATABASE_URL=\*\*\*/);
});

await step("今つながっている接続だけが、相手のポートへの矢印になる", async () => {
  // 実物の図に、db を動かして web からつないだ状態を重ねる
  const live = await (await ctx.request.get(`${origin}/api/map`)).json();
  const [web, db] = live.containers;
  Object.assign(db, { running: true, state: "running", unread: true });
  web.links = [{ to: "db", port: 5432, net: "backend" }];
  await page.route("**/api/map", (r) => r.fulfill({ json: live }));
  const reopen = async () => { await page.click("a.navitem:has-text('ホーム')"); await page.click("a.navitem:has-text('接続図')"); };
  await reopen();
  await page.waitForFunction(() => document.querySelectorAll("#map-wires .link").length === 1);
  assert.deepEqual(await page.locator("#map-wires .sock.used text").allTextContents(), ["5432"]);
  assert.match(await page.locator(".mcard[data-key='ct|db']").innerText(), /接続を確認できない/);
  await page.click(".mcard[data-key='ct|web']");
  assert.match(await page.locator("#map-live").innerText(), /→ db:5432 backend 経由/);
  if (process.env.SHOT_DIR) await page.locator("main").screenshot({ path: `${process.env.SHOT_DIR}/map-live.png` });
  await page.click("#map-blocks");
  await page.waitForFunction(() => document.querySelectorAll("#map-stage .bfloor .link").length === 1);
  assert.deepEqual(await page.locator("#map-stage .bport").allTextContents(), ["5432"]);
  await page.unroute("**/api/map");
  await reopen();
  await page.waitForFunction(() => document.querySelectorAll("#map-stage .bfloor .link").length === 0);
});

await step("狭い画面でも接続図が横にはみ出さない", async () => {
  for (const view of ["#map-lines", "#map-blocks"]) {
    await page.click(view);
    for (const width of [1101, 760]) {
      await page.setViewportSize({ width, height: 900 });
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth), 0, `${view} 幅 ${width}`);
    }
    await page.setViewportSize({ width: 1440, height: 900 });
  }
  await page.setViewportSize({ width: 1440, height: 900 });
});

await step("新しい版があると知らせ、変更履歴を見て、サービスの停止を確認してから更新する", async () => {
  // 実物の状態に、偽の新しいリリースと稼働中のサービスを重ねる（GitHub には接続しない）
  const base = await (await ctx.request.get(`${origin}/api/update`)).json();
  assert.match(base.changelog, /^## 0\./m);
  const notes = "### 追加\n- 新しい `機能`<img src=x>\n  - 補足\n### 修正\n- 直した";
  const status = { ...base, supported: true, reason: null, needs_admin: false, service_running: true, checked_at: 1790000000,
    releases: [{ version: "99.0.0", notes, published_at: "2026-12-30T00:00:00Z", url: "https://github.com/ryu-karura/TsumikiWin/releases/tag/v99.0.0" }] };
  const checks = [], applied = [];
  await page.route("**/api/update", (r) => r.fulfill({ json: status }));
  await page.route("**/api/update/check", (r) => { checks.push(r.request().postDataJSON().force); return r.fulfill({ json: status }); });
  await page.route("**/api/update/apply", (r) => { applied.push(r.request().postDataJSON()); return r.fulfill({ status: 502, json: { ok: false, error: "更新の試験の失敗" } }); });
  await page.reload();
  await page.click("#update-badge");
  await page.waitForSelector("#update-notes .item");
  assert.deepEqual(checks, [false]);
  assert.equal(await page.locator("#update-notes img").count(), 0);
  assert.equal(await page.locator("#update-notes code").first().textContent(), "機能");
  if (process.env.SHOT_UPDATE) await page.screenshot({ path: process.env.SHOT_UPDATE });
  // 手動の確認
  await page.click("#update-check");
  await page.waitForFunction(() => document.querySelector("#update-check").textContent.includes("更新を確認"));
  assert.deepEqual(checks, [false, true]);
  // サービスの停止の確認。やめれば更新しない
  await page.click("#update-apply");
  await page.locator("#update-dialog", { hasText: "サービスを停止して更新しますか" }).waitFor();
  const link = page.locator("#update-release a");
  assert.equal(await link.getAttribute("href"), "https://github.com/ryu-karura/TsumikiWin/releases/tag/v99.0.0");
  assert.equal(await link.getAttribute("target"), "_blank");
  if (process.env.SHOT_UPDATE) await page.screenshot({ path: process.env.SHOT_UPDATE.replace(".png", "-dialog.png") });
  await page.click("#update-dialog button:has-text('キャンセル')");
  assert.deepEqual(applied, []);
  await page.click("#update-apply");
  await page.click("#update-confirm");
  await page.locator("#update-panel .msg.ng", { hasText: "更新の試験の失敗" }).waitFor();
  assert.deepEqual(applied, [{ version: "99.0.0", stop_service: true }]);
  // 変更履歴
  await page.click("#update-history");
  await page.locator("#history-dialog h3", { hasText: "0.7.0" }).waitFor();
  await page.click("#history-dialog button:has-text('閉じる')");
  // 狭い画面でもはみ出さない
  await page.setViewportSize({ width: 760, height: 900 });
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth), 0);
  await page.setViewportSize({ width: 1440, height: 900 });
});

await step("自動の更新確認をオフにすると、確認も表示もしない", async () => {
  await page.locator("#update-auto").uncheck();
  await page.waitForSelector("#update-badge", { state: "detached" });
  await page.waitForFunction(async () => (await (await fetch("/api/settings/user")).json()).update_check === false);
  let checks = 0;
  page.on("request", (r) => { if (r.url().endsWith("/api/update/check")) checks++; });
  await page.reload();
  await page.click("a.navitem:has-text('設定')");
  await page.waitForSelector("#update-notes");
  await page.waitForFunction(() => !document.querySelector("#update-auto").disabled);
  assert.equal(await page.locator("#update-auto").isChecked(), false);
  assert.equal(await page.locator("#update-badge").count(), 0);
  assert.equal(checks, 0);
  await page.unroute("**/api/update");
  await page.unroute("**/api/update/check");
  await page.unroute("**/api/update/apply");
  // この環境（Linux）では、更新できない理由を返す
  const st = await (await ctx.request.get(`${origin}/api/update`)).json();
  if (process.platform !== "win32") assert.equal(st.supported, false);
});

await step("狭い画面でも設定ページが横にはみ出さない", async () => {
  await page.setViewportSize({ width: 820, height: 900 });
  await page.click("a.navitem:has-text('設定')");
  await page.waitForSelector("#autostart-list li");
  const over = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  assert.equal(over, 0);
  await page.setViewportSize({ width: 1440, height: 900 });
});

await step("テンプレートのファイルを読み込むと、設定と手順が入り、作成できる", async () => {
  const file = (n) => new URL(`../../templates/${n}.json`, import.meta.url).pathname;
  await page.click("a.navitem:has-text('コンテナ')");
  await page.click("button:has-text('コンテナ実行')");
  await page.setInputFiles("#template-file", { name: "x.json", mimeType: "application/json", buffer: Buffer.from('{"spec":{"image":"a","ports":"80:80"}}') });
  await page.locator(".dialog .msg.ng", { hasText: "spec.ports" }).waitFor();
  assert.equal(await page.inputValue("#run-image"), "");
  for (const n of ["apache2", "mailpit", "redmine-web", "redmine-db"]) {
    await page.setInputFiles("#template-file", file(n));
    await page.waitForFunction((n) => document.querySelector("#run-name").value === n, n);
    assert.equal(await page.inputValue("#template-name"), n);
    assert.ok(await page.locator(".template-steps li").count() > 1);
  }
  assert.equal(await page.locator(".dialog .msg.ng").count(), 0);
  assert.equal(await page.locator("input[data-secret=db_password]").isChecked(), true);
  if (process.env.SHOT_TEMPLATE) await page.screenshot({ path: process.env.SHOT_TEMPLATE });
  await page.setViewportSize({ width: 760, height: 900 });
  assert.equal(await page.evaluate(() => { const d = document.querySelector(".dialog"); return d.scrollWidth - d.clientWidth; }), 0);
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.click("#create-submit");
  await page.waitForFunction(() => !document.querySelector(".dialog"));
  const log = await (await ctx.request.get(`${origin}/api/console`)).json();
  assert.ok(log.entries.some((e) => /container create .*redmine_pgdata:\/var\/lib\/postgresql/.test(e.command)));
});

await step("SSH 接続先を登録・変更・削除でき、今の対象が分かる", async () => {
  await page.click("a.navitem:has-text('接続先')");
  await page.locator("#remote-current", { hasText: "この PC（wslc）" }).waitFor();
  assert.equal(await page.locator("#remote-mark").count(), 0);
  await page.click("#remote-add");
  await page.fill("#remote-name", "確認用");
  await page.fill("#remote-host", "-oProxyCommand=x");
  await page.click("#remote-save");
  await page.waitForSelector("#remote-dialog .msg.ng");
  await page.fill("#remote-host", "server.example.com");
  await page.fill("#remote-user", "ubuntu");
  assert.equal(await page.inputValue("#remote-engine"), "auto");
  await page.selectOption("#remote-engine", "podman");
  await page.selectOption("#remote-auth", "password");
  assert.equal(await page.locator("#remote-key").count(), 0);
  await page.click("#remote-save");
  const row = page.locator("tr[data-remote='確認用']");
  await row.waitFor();
  await row.locator("button:has-text('編集')").click();
  assert.equal(await page.inputValue("#remote-engine"), "podman");
  await page.fill("#remote-port", "2222");
  await page.click("#remote-save");
  await page.locator("tr[data-remote='確認用']", { hasText: "ubuntu@server.example.com:2222" }).waitFor();
  // パスワードを入れるまで接続できない
  await row.locator("button.primary").click();
  assert.equal(await page.isDisabled("#connect-submit"), true);
  await page.click("#connect-dialog button:has-text('キャンセル')");
  await page.setViewportSize({ width: 420, height: 900 });
  assert.equal(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth), 0);
  await page.setViewportSize({ width: 1440, height: 900 });
  await row.locator("button.danger").click();
  await page.waitForSelector("#remote-remove-dialog");
  assert.equal(await page.isChecked("#remote-remove-data"), false);
  await page.click("#remote-remove");
  await row.waitFor({ state: "detached" });
  // ログイン画面で登録した分は残る
  assert.equal(await page.locator("tr[data-remote='見本']").count(), 1);
});

await step("ログアウトするとログイン画面に戻り、再び接続できる", async () => {
  await page.click("button:has-text('ログアウト')");
  await page.click("button.primary:not([disabled])");
  await page.waitForSelector(".stats");
});

await step("ページ内の JavaScript エラーがない", async () => {
  assert.deepEqual(pageErrors, [], pageErrors.join("\n"));
});

await browser.close();
const failed = results.filter(([ok]) => !ok).length;
console.log(`\n${results.length - failed}/${results.length} 件成功`);
process.exit(failed ? 1 : 0);
