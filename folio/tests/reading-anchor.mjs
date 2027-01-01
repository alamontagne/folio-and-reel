/**
 * Folio reading-position checks across two-pane / single-column layout changes.
 *
 *   node folio/tests/reading-anchor.mjs
 *
 * Serves nothing itself: pass FOLIO_URL (default http://127.0.0.1:8789/).
 * Requires Playwright. The public sample library starts with no saved
 * progress, so this test writes progress through PATCH /api/articles/{id}/progress
 * before opening the article, then asserts the mid-article paragraph stays
 * visible when folding between unfolded Duo book-spread and single-column.
 */
import { chromium } from "playwright";

const BASE = process.env.FOLIO_URL || "http://127.0.0.1:8789/";

const failures = [];
function assert(cond, msg) {
  if (!cond) failures.push(msg);
  console.log((cond ? "PASS " : "FAIL ") + msg);
}

async function listArticleIds() {
  const res = await fetch(new URL("api/articles?status=all&limit=20", BASE));
  if (!res.ok) throw new Error("GET /api/articles failed: " + res.status);
  const data = await res.json();
  return (data.items || []).map((item) => item.id).filter(Boolean);
}

async function simulateProgress(id, scrollProgress, paragraphIndex) {
  const current = await fetch(new URL("api/articles/" + encodeURIComponent(id), BASE));
  if (!current.ok) throw new Error("GET article failed for " + id + ": " + current.status);
  const article = await current.json();
  if (article.status === "done") {
    const reopen = await fetch(new URL("api/articles/" + encodeURIComponent(id) + "/reopen", BASE), { method: "POST" });
    if (!reopen.ok) throw new Error("POST reopen failed for " + id + ": " + reopen.status);
  }
  const res = await fetch(new URL("api/articles/" + encodeURIComponent(id) + "/progress", BASE), {
    method: "PATCH",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ scroll_progress: scrollProgress, scroll_y: 0, paragraph_index: paragraphIndex }),
  });
  if (!res.ok) throw new Error("PATCH progress failed for " + id + ": " + res.status);
}

async function openArticle(page, id) {
  const clicked = await page.evaluate((articleId) => {
    const tryClick = () => {
      const btn = document.querySelector(`[data-open="${articleId}"]`);
      if (!btn) return false;
      btn.click();
      return true;
    };
    if (tryClick()) return true;
    for (const filter of ["queue", "reading", "done"]) {
      const tab = document.querySelector(`.filter[data-filter="${filter}"]`);
      if (tab) tab.click();
      if (tryClick()) return true;
    }
    return false;
  }, id);
  if (!clicked) throw new Error("Could not find article " + id + " in the Folio queue");
  await page.waitForTimeout(200);
  const sheet = await page.evaluate(() => !document.querySelector("#sheetLayer").hidden);
  if (sheet) await page.evaluate(() => document.querySelector("[data-sheet-read]").click());
  await page.waitForSelector("#reader:not([hidden])");
  await page.waitForTimeout(400);
}

async function turnPage(page) {
  await page.evaluate(() => {
    const startX = 700, endX = 200;
    const sc = document.querySelector("#readerScroll");
    sc.dispatchEvent(new TouchEvent("touchstart", { changedTouches: [new Touch({ identifier: 1, target: sc, clientX: startX, clientY: 300 })] }));
    sc.dispatchEvent(new TouchEvent("touchend", { changedTouches: [new Touch({ identifier: 1, target: sc, clientX: endX, clientY: 300 })] }));
  });
  await page.waitForTimeout(250);
}

async function visibleState(page) {
  return page.evaluate(() => {
    const reader = document.querySelector("#readerScroll");
    const box = reader.getBoundingClientRect();
    const nodes = [...document.querySelectorAll("#prose [data-idx]")];
    const spread = document.body.classList.contains("book-spread");
    const visible = [];
    let best = null;
    for (const node of nodes) {
      const r = node.getBoundingClientRect();
      const left = Math.max(r.left, box.left);
      const right = Math.min(r.right, box.right);
      const top = Math.max(r.top, box.top);
      const bottom = Math.min(r.bottom, box.bottom);
      if (right - left <= 2 || bottom - top <= 2) continue;
      const hit = { idx: Number(node.dataset.idx), left, top, text: (node.textContent || "").replace(/\s+/g, " ").trim().slice(0, 80) };
      visible.push(hit.idx);
      if (!spread) {
        if (!best) best = hit;
        continue;
      }
      if (!best || hit.left < best.left - 2 || (Math.abs(hit.left - best.left) <= 2 && hit.top < best.top)) best = hit;
    }
    const title = document.querySelector(".prose-title");
    const titleRect = title ? title.getBoundingClientRect() : null;
    return {
      spread,
      layout: document.body.dataset.layout,
      idx: best ? best.idx : null,
      text: best ? best.text : "",
      visible,
      titleVisible: !!(titleRect && titleRect.bottom > box.top + 2 && titleRect.top < box.bottom - 2 && titleRect.right > box.left + 2 && titleRect.left < box.right - 2),
    };
  });
}

async function waitForLayout(page) {
  await page.waitForTimeout(320);
}

async function lengthenArticle(page) {
  await page.evaluate(() => {
    const prose = document.querySelector("#prose");
    const nodes = [...prose.querySelectorAll("[data-idx]")];
    let idx = nodes.length ? Number(nodes[nodes.length - 1].dataset.idx) + 1 : 100;
    let html = "";
    for (let i = 0; i < 28; i++) {
      html += `<p data-idx="${idx++}">Filler paragraph ${i} keeps this public sample long enough that a mid-article block is not on the first book spread. Folding should keep the current paragraph in view.</p>`;
    }
    const end = prose.querySelector(".reader-end");
    if (end) end.insertAdjacentHTML("beforebegin", html);
    else prose.insertAdjacentHTML("beforeend", html);
  });
  await page.waitForTimeout(200);
}

async function goToMidArticle(page) {
  const spread = await page.evaluate(() => document.body.classList.contains("book-spread"));
  if (spread) {
    for (let i = 0; i < 3; i++) await turnPage(page);
  } else {
    await page.evaluate(() => {
      const sc = document.querySelector("#readerScroll");
      sc.scrollTop = Math.round((sc.scrollHeight - sc.clientHeight) * 0.5);
      sc.dispatchEvent(new Event("scroll"));
    });
    await page.waitForTimeout(200);
  }
}

const ids = await listArticleIds();
if (!ids.length) {
  console.error("Need at least one sample article to run reading-anchor checks.");
  process.exit(1);
}
const articleId = ids[0];
await simulateProgress(articleId, 0.55, 4);

const browser = await chromium.launch({
  headless: true,
  executablePath: process.env.PLAYWRIGHT_CHROMIUM || process.env.CHROME_PATH || undefined,
});
const context = await browser.newContext({
  viewport: { width: 951, height: 669 },
  deviceScaleFactor: 2,
  hasTouch: true,
});
const page = await context.newPage();
await page.goto(BASE, { waitUntil: "networkidle" });
await page.waitForSelector("body[data-ready='true']");
await page.waitForTimeout(250);

await openArticle(page, articleId);
assert(await page.evaluate(() => document.body.classList.contains("book-spread")), "951 reader enters book-spread");
await lengthenArticle(page);
await goToMidArticle(page);

const before = await visibleState(page);
assert(before.idx != null && before.idx >= 2, `951 mid-article paragraph is visible before fold (idx=${before.idx}, text=${before.text || "none"})`);
assert(!before.titleVisible, "951 mid-article view is past the title before fold");
const midIdx = before.idx;

await page.setViewportSize({ width: 466, height: 678 });
await waitForLayout(page);
const folded = await visibleState(page);
assert(folded.layout === "single" && !folded.spread, "fold to 466x678 uses single-column reader");
assert(folded.visible.includes(midIdx), `fold keeps mid-article paragraph ${midIdx} visible (visible=${folded.visible.join(",") || "none"})`);
assert(!folded.titleVisible, "fold does not jump back to the article title");

await page.setViewportSize({ width: 951, height: 669 });
await waitForLayout(page);
const unfolded = await visibleState(page);
assert(unfolded.spread, "unfold to 951x669 returns to book-spread");
assert(unfolded.visible.includes(midIdx), `unfold keeps mid-article paragraph ${midIdx} visible (visible=${unfolded.visible.join(",") || "none"})`);
assert(!unfolded.titleVisible, "unfold does not jump back to the article title");

const progress = await fetch(new URL("api/articles/" + encodeURIComponent(articleId), BASE)).then((r) => r.json());
assert((progress.scroll_progress || 0) > 0.05, `progress stays mid-article after fold (scroll_progress=${progress.scroll_progress})`);
assert((progress.paragraph_index || 0) >= 2, `saved paragraph stays mid-article after fold (paragraph_index=${progress.paragraph_index})`);
await context.close();

const reverse = await browser.newContext({
  viewport: { width: 466, height: 678 },
  deviceScaleFactor: 2,
  hasTouch: true,
});
const foldedPage = await reverse.newPage();
await foldedPage.goto(BASE, { waitUntil: "networkidle" });
await foldedPage.waitForSelector("body[data-ready='true']");
await foldedPage.waitForTimeout(250);
await openArticle(foldedPage, articleId);
assert(await foldedPage.evaluate(() => document.body.dataset.layout === "single"), "466 reader starts single-column");
await lengthenArticle(foldedPage);
await goToMidArticle(foldedPage);
const singleBefore = await visibleState(foldedPage);
assert(singleBefore.idx != null && singleBefore.idx >= 2, `466 mid-article paragraph is visible before unfold (idx=${singleBefore.idx})`);
assert(!singleBefore.titleVisible, "466 mid-article view is past the title before unfold");
const singleMid = singleBefore.idx;

await foldedPage.setViewportSize({ width: 951, height: 669 });
await waitForLayout(foldedPage);
const spreadAfter = await visibleState(foldedPage);
assert(spreadAfter.spread, "unfold from single-column enters book-spread");
assert(spreadAfter.visible.includes(singleMid), `unfold keeps mid-article paragraph ${singleMid} visible (visible=${spreadAfter.visible.join(",") || "none"})`);
assert(!spreadAfter.titleVisible, "unfold from single-column does not jump back to the article title");
const spreadMid = spreadAfter.idx;

await foldedPage.setViewportSize({ width: 466, height: 678 });
await waitForLayout(foldedPage);
const singleAfter = await visibleState(foldedPage);
assert(singleAfter.layout === "single" && !singleAfter.spread, "fold back from book-spread returns to single-column");
assert(singleAfter.visible.includes(spreadMid), `fold back keeps mid-article paragraph ${spreadMid} visible (visible=${singleAfter.visible.join(",") || "none"})`);
assert(!singleAfter.titleVisible, "fold back does not jump to the article title");

await reverse.close();
await browser.close();

if (failures.length) {
  console.error("\n" + failures.length + " failure(s)");
  process.exit(1);
}
console.log("\nAll Folio reading-anchor checks passed.");
