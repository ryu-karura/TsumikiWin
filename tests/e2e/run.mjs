// TsuminiWin Web UI の E2E テスト（Playwright）。
// 前提：サービスを --dev-auth と偽 wslc 付きで起動済み（TSW_URL、既定 https://localhost:47800/）。
import { chromium } from "playwright";
import assert from "node:assert/strict";

const URL = process.env.TSW_URL ?? "https://localhost:47800/";
const results = [];
async function step(name, fn) {
  try { await fn(); results.push([true, name]); console.log("ok   ", name); }
  catch (e) { results.push([false, name]); console.log("FAIL ", name, "\n     ", e.message.split("\n")[0]); }
}

const browser = await chromium.launch();
const ctx = await browser.newContext({ ignoreHTTPSErrors: true, viewport: { width: 1440, height: 900 } });
const page = await ctx.newPage();
const pageErrors = [];
page.on("pageerror", (e) => pageErrors.push(String(e)));
await page.goto(URL);

await step("ログイン画面が表示される", async () => {
  await page.waitForSelector(".login-wrap");
  assert.match(await page.locator(".brand").first().innerText(), /TsuminiWin/);
  // --dev-auth は接続元を特定できないので「現在のユーザー」は押せず、別のユーザーが選ばれる
  await page.waitForSelector("input[type=password]");
  assert.equal(await page.locator("#connect-current").isDisabled(), true);
});

await step("誤ったパスワードはエラーを表示して画面に留まる", async () => {
  await page.fill("input[autocomplete=username]", ".\\dev");
  await page.fill("input[type=password]", "wrong");
  await page.click("button.primary");
  await page.waitForSelector(".msg.ng");
  assert.ok(await page.locator(".login-wrap").isVisible());
});

await step("ログインしてホームの統計カードが出る", async () => {
  await page.fill("input[type=password]", "dev");
  await page.click("button.primary");
  await page.waitForSelector(".stats");
  const nums = await page.locator(".stat strong").allInnerTexts();
  await page.waitForFunction(() => document.querySelectorAll(".stat strong")[0]?.textContent !== "0");
  assert.equal(nums.length, 4);
  assert.equal((await page.locator(".stat strong").first().innerText()).trim(), "1");
});

await step("サイドバーとフッターにセッション名が出る", async () => {
  assert.match(await page.locator(".side .user").innerText(), /wslc-cli-dev/);
  await page.locator("footer", { hasText: "3.0.5.0" }).waitFor();
});

await step("wslc 稼働中ランプが緑", async () => {
  await page.waitForSelector(".lamp.ok");
  assert.match(await page.locator(".top").innerText(), /wslc 稼働中/);
});

await step("ホームに収集したリソース使用量（現在値とグラフ枠）が出る", async () => {
  await page.click(".side a.navitem >> nth=0");
  // 収集間隔は 10 秒。最初のサンプルが来るまで待つ
  await page.locator(".cres", { hasText: "web" }).waitFor({ timeout: 30000 });
  assert.match(await page.locator(".cres").first().innerText(), /3\.2%/);
  assert.equal(await page.locator(".grid2 .panel").count(), 4);
});

await step("コンテナ一覧に行が出て、検索で絞り込める", async () => {
  await page.click(".side a.navitem >> text=コンテナ");
  await page.waitForSelector("tbody tr");
  assert.equal(await page.locator("tbody tr").count(), 2);
  await page.fill("input[placeholder*=検索]", "postgres");
  assert.equal(await page.locator("tbody tr").count(), 1);
  await page.fill("input[placeholder*=検索]", "");
});

await step("実行中コンテナに CPU・メモリ・PID が表示される", async () => {
  const row = page.locator("tbody tr", { hasText: "web" });
  await row.getByText("3.25%").waitFor();
  assert.match(await row.innerText(), /2\.492MiB \/ 14\.02GiB/);
  assert.match(await page.locator("tbody tr", { hasText: "db" }).innerText(), /—/);
});

await step("停止操作が完了メッセージを出す", async () => {
  await page.locator("tbody tr", { hasText: "web" }).locator("td.act button").first().click();
  await page.waitForSelector(".msg.ok");
  assert.match(await page.locator(".msg.ok").innerText(), /完了/);
});

await step("イメージ・ボリューム・ネットワークの画面が開く", async () => {
  for (const [label, heading] of [["イメージ", "イメージ"], ["ボリューム", "ボリューム"], ["ネットワーク", "ネットワーク"]]) {
    await page.click(`.side a.navitem >> text=${label}`);
    await page.waitForSelector(`h1:has-text("${heading}")`);
  }
});

await step("幅 760px でも横スクロールが出ない", async () => {
  await page.setViewportSize({ width: 760, height: 800 });
  await page.click(".side a.navitem >> nth=0");
  const overflow = await page.evaluate(() => document.documentElement.scrollWidth > document.documentElement.clientWidth);
  assert.equal(overflow, false);
  await page.setViewportSize({ width: 1440, height: 900 });
});

await step("ログアウトでログイン画面に戻る", async () => {
  await page.click("button:has-text('ログアウト')");
  await page.waitForSelector(".login-wrap");
});

await step("ページ内の JavaScript エラーがない", async () => {
  assert.deepEqual(pageErrors, []);
});

await browser.close();
const failed = results.filter(([ok]) => !ok).length;
console.log(`\n${results.length - failed}/${results.length} 件成功`);
process.exit(failed ? 1 : 0);
