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

await step("登録ボタンは Windows 以外では押せない", async () => {
  assert.equal(await page.locator("#register-btn").isDisabled(), true);
});

await step("ページ内の JavaScript エラーがない", async () => {
  assert.deepEqual(pageErrors, []);
});

await browser.close();
const failed = results.filter(([ok]) => !ok).length;
console.log(`\n${results.length - failed}/${results.length} 件成功`);
process.exit(failed ? 1 : 0);
