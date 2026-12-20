// 単体モード（サービス未登録・ログイン不要）の E2E。
// 前提：`tsuminiwin-svc standalone --wslc <偽wslc>` を起動済みで、その 1 行目の URL を TSW_STANDALONE_URL に渡す。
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

await step("起動 URL を開くとログインなしでホームが出る", async () => {
  await page.goto(LAUNCH);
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

await step("設定でコンテナを自動起動にでき、起動順を変えられる", async () => {
  await page.waitForSelector("#autostart-list li[data-name='db']");
  assert.match(await page.locator("#autostart-when").innerText(), /単体モード/);
  await page.click("li[data-name='db'] .seg button:has-text('自動')");
  await page.click("li[data-name='web'] .seg button:has-text('自動')");
  await page.waitForFunction(() => document.querySelector("#auto-count")?.textContent === "2");
  await page.click("li[data-name='web'] button[aria-label='先に起動']");
  await page.waitForFunction(() => document.querySelector("#autostart-list li")?.dataset.name === "web");
  const r = await ctx.request.get(`${origin}/api/autostart`);
  assert.deepEqual((await r.json()).containers, ["web", "db"]);
});

await step("自動起動を今すぐ実行すると結果が出る", async () => {
  await page.click("#autostart-run");
  await page.waitForSelector("#autostart-last");
  assert.match(await page.locator(".msg.ok").innerText(), /2 件すべて成功/);
});

await step("コンテナ一覧に起動方法が出て、手動に戻せる", async () => {
  await page.click("a.navitem:has-text('コンテナ')");
  await page.waitForSelector("tr:has-text('db') button.pill.on");
  await page.click("tr:has-text('db') button.pill");
  await page.waitForSelector("tr:has-text('db') button.pill:not(.on)");
  const r = await ctx.request.get(`${origin}/api/autostart`);
  assert.deepEqual((await r.json()).containers, ["web"]);
});

await step("コンソールを開くと、操作で実行した wslc コマンドと結果が出る", async () => {
  await page.click("#console-toggle");
  await page.waitForSelector("#console");
  await page.click("a.navitem:has-text('コンテナ')");
  await page.locator("tbody tr", { hasText: "db" }).locator("td.act button").first().click();
  await page.waitForFunction(() => [...document.querySelectorAll("#console .cl-cmd")].some((e) => e.textContent.includes("wslc container start")), null, { timeout: 10000 });
  assert.match(await page.locator("#console .cl-entry.ok").last().innerText(), /成功/);
  // 既定では一覧取得は出さない。チェックで出す
  const queries = page.locator("#console .cl-entry", { has: page.locator(".cl-kind", { hasText: /^取得$/ }) });
  assert.equal(await queries.count(), 0);
  await page.check("#console-all");
  await queries.first().waitFor();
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

await step("狭い画面でも設定ページが横にはみ出さない", async () => {
  await page.setViewportSize({ width: 820, height: 900 });
  await page.click("a.navitem:has-text('設定')");
  await page.waitForSelector("#autostart-list li");
  const over = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  assert.equal(over, 0);
  await page.setViewportSize({ width: 1440, height: 900 });
});

await step("ページ内の JavaScript エラーがない", async () => {
  assert.deepEqual(pageErrors, []);
});

await browser.close();
const failed = results.filter(([ok]) => !ok).length;
console.log(`\n${results.length - failed}/${results.length} 件成功`);
process.exit(failed ? 1 : 0);
