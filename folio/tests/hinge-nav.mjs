/**
 * Folio unfolded-Duo hinge + reader navigation checks.
 *
 *   node folio/tests/hinge-nav.mjs
 *
 * Serves nothing itself: pass FOLIO_URL (default http://127.0.0.1:8789/).
 * Requires Playwright. Asserts no text line box intersects the 40px hinge
 * band on unfolded Duo, and that Back / Escape / history / Previous / Next
 * return to or move through the queue.
 */
import { chromium } from "playwright";
import fs from "fs";
import path from "path";
import { fileURLToPath } from "url";

const BASE = process.env.FOLIO_URL || "http://127.0.0.1:8789/";
const OUT = process.env.FOLIO_SHOTS || path.join(path.dirname(fileURLToPath(import.meta.url)), "../../.tmp-hinge-shots");
fs.mkdirSync(OUT, { recursive: true });

const failures = [];
function assert(cond, msg) {
  if (!cond) failures.push(msg);
  console.log((cond ? "PASS " : "FAIL ") + msg);
}

function intersectsBand(rect, bandLeft, bandRight) {
  return rect.right > bandLeft + 0.5 && rect.left < bandRight - 0.5 && rect.width > 0 && rect.height > 0;
}

async function collectTextRects(page) {
  return page.evaluate(() => {
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    const rects = [];
    let node;
    while ((node = walker.nextNode())) {
      const text = node.textContent.replace(/\s+/g, " ").trim();
      if (!text) continue;
      const el = node.parentElement;
      if (!el) continue;
      const style = getComputedStyle(el);
      if (style.display === "none" || style.visibility === "hidden" || Number(style.opacity) === 0) continue;
      if (el.closest("[hidden], .thumb-rail, .hinge")) continue;
      const range = document.createRange();
      range.selectNodeContents(node);
      for (const r of range.getClientRects()) {
        if (r.width < 1 || r.height < 1) continue;
        rects.push({ text: text.slice(0, 80), left: r.left, right: r.right, top: r.top, bottom: r.bottom });
      }
    }
    return rects;
  });
}

async function overlayHinge(page) {
  await page.evaluate(() => {
    document.getElementById("hinge-debug-overlay")?.remove();
    const w = window.innerWidth;
    const band = document.createElement("div");
    band.id = "hinge-debug-overlay";
    band.style.cssText = `position:fixed;top:0;bottom:0;left:${w / 2 - 20}px;width:40px;background:rgba(255,0,0,0.35);border-left:1px solid red;border-right:1px solid red;z-index:99999;pointer-events:none`;
    document.body.appendChild(band);
  });
}

async function clearOverlay(page) {
  await page.evaluate(() => document.getElementById("hinge-debug-overlay")?.remove());
}

async function assertHingeClear(page, label) {
  const w = await page.evaluate(() => window.innerWidth);
  const h = await page.evaluate(() => window.innerHeight);
  const bandLeft = w / 2 - 20;
  const bandRight = w / 2 + 20;
  const rects = await collectTextRects(page);
  const hits = rects.filter((r) => intersectsBand(r, bandLeft, bandRight) && r.bottom > 0 && r.top < h);
  assert(hits.length === 0, `${label}: no text in hinge band [${bandLeft}, ${bandRight}] (hits=${hits.length}${hits[0] ? " e.g. " + JSON.stringify(hits[0]) : ""})`);
  return hits;
}

async function openFirstArticle(page) {
  await page.evaluate(() => document.querySelector("[data-open]").click());
  await page.waitForTimeout(200);
  const sheet = await page.evaluate(() => !document.querySelector("#sheetLayer").hidden);
  if (sheet) await page.evaluate(() => document.querySelector("[data-sheet-read]").click());
  await page.waitForSelector("#reader:not([hidden])");
  await page.waitForTimeout(350);
}

async function assertBarNoOverlap(page, label) {
  const overlap = await page.evaluate(() => {
    const ids = ["backBtn", "searchBtn", "tocBtn", "themeBtn", "focusBtn", "fontDown", "fontUp", "markDoneBtn"];
    const boxes = ids.map((id) => {
      const el = document.getElementById(id);
      const cs = getComputedStyle(el);
      const r = el.getBoundingClientRect();
      return { id, r, hidden: cs.display === "none" || cs.visibility === "hidden" || r.width < 1 };
    }).filter((b) => !b.hidden);
    const hits = [];
    for (let i = 0; i < boxes.length; i++) {
      for (let j = i + 1; j < boxes.length; j++) {
        const a = boxes[i].r, b = boxes[j].r;
        const ox = Math.min(a.right, b.right) - Math.max(a.left, b.left);
        const oy = Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top);
        if (ox > 1 && oy > 1) hits.push(boxes[i].id + "/" + boxes[j].id);
      }
    }
    return hits;
  });
  assert(overlap.length === 0, `${label}: reader bar controls do not overlap (${overlap.join(", ") || "ok"})`);
}

async function shot(page, name) {
  await overlayHinge(page);
  await page.screenshot({ path: path.join(OUT, name) });
  await clearOverlay(page);
}

const browser = await chromium.launch({ headless: true });

async function withPage(size, fn) {
  const context = await browser.newContext({ viewport: size, deviceScaleFactor: 2, hasTouch: true });
  const page = await context.newPage();
  await page.goto(BASE, { waitUntil: "networkidle" });
  await page.waitForSelector("body[data-ready='true']");
  await page.waitForTimeout(250);
  try {
    await fn(page);
  } finally {
    await context.close();
  }
}

await withPage({ width: 951, height: 669 }, async (page) => {
  const layout = await page.evaluate(() => document.body.dataset.layout);
  assert(layout === "duo", "951x669 uses duo layout");
  await assertHingeClear(page, "951 queue");
  await shot(page, "after-duo-951x669-queue.png");

  await page.evaluate(() => {
    const sc = document.querySelector("#queueScroll");
    sc.scrollTop = 80;
    sc.dispatchEvent(new Event("scroll"));
  });
  const saved = await page.evaluate(() => document.querySelector("#queueScroll").scrollTop);

  await openFirstArticle(page);
  const reader = await page.evaluate(() => ({
    spread: document.body.classList.contains("book-spread"),
    back: getComputedStyle(document.querySelector("#backBtn")).display,
    backLabel: document.querySelector("#backBtn").textContent.replace(/\s+/g, " ").trim(),
    paneLeft: getComputedStyle(document.querySelector(".pane-left")).display,
  }));
  assert(reader.spread, "951 reader enters book-spread");
  assert(reader.back !== "none", "951 reader shows Back");
  assert(/Queue/.test(reader.backLabel), "951 Back is labelled Queue");
  await assertBarNoOverlap(page, "951 reader spread");
  await assertHingeClear(page, "951 reader spread");
  await shot(page, "after-duo-951x669-reader.png");

  const beforeTurn = await page.evaluate(() => getComputedStyle(document.querySelector("#prose")).transform);
  await page.evaluate(() => {
    const startX = 700, endX = 200;
    const sc = document.querySelector("#readerScroll");
    sc.dispatchEvent(new TouchEvent("touchstart", { changedTouches: [new Touch({ identifier: 1, target: sc, clientX: startX, clientY: 300 })] }));
    sc.dispatchEvent(new TouchEvent("touchend", { changedTouches: [new Touch({ identifier: 1, target: sc, clientX: endX, clientY: 300 })] }));
  });
  await page.waitForTimeout(200);
  const afterTurn = await page.evaluate(() => getComputedStyle(document.querySelector("#prose")).transform);
  assert(afterTurn && afterTurn !== "none" && afterTurn !== beforeTurn, `951 page turn moves the spread (${beforeTurn} -> ${afterTurn})`);
  await assertHingeClear(page, "951 reader page 2");
  await shot(page, "after-duo-951x669-reader-page2.png");

  await page.click("#focusBtn");
  await page.waitForTimeout(250);
  const revealed = await page.evaluate(() => ({
    spread: document.body.classList.contains("book-spread"),
    paneLeft: getComputedStyle(document.querySelector(".pane-left")).display,
    hinge: getComputedStyle(document.querySelector(".hinge")).display,
    reader: !document.querySelector("#reader").hidden,
  }));
  assert(!revealed.spread && revealed.paneLeft !== "none" && revealed.hinge !== "none" && revealed.reader, "951 sidebar toggle reveals queue left of hinge");
  await assertBarNoOverlap(page, "951 reader with queue revealed");
  await assertHingeClear(page, "951 reader with queue revealed");
  await shot(page, "after-duo-951x669-reader-list.png");

  const titleBefore = await page.evaluate(() => document.querySelector("#readerBarTitle").textContent);
  const nextBtn = page.locator(".reader-nav [data-open]", { hasText: "Next" });
  assert(await nextBtn.count() > 0, "951 reader shows Next");
  await nextBtn.click();
  await page.waitForTimeout(350);
  const titleAfter = await page.evaluate(() => document.querySelector("#readerBarTitle").textContent);
  assert(titleAfter && titleAfter !== titleBefore, `951 Next changes article (${titleBefore} -> ${titleAfter})`);
  const prevBtn = page.locator(".reader-nav [data-open]", { hasText: "Previous" });
  assert(await prevBtn.count() > 0, "951 reader shows Previous");
  await prevBtn.click();
  await page.waitForTimeout(350);
  const titleBack = await page.evaluate(() => document.querySelector("#readerBarTitle").textContent);
  assert(titleBack === titleBefore, "951 Previous restores the prior article");

  await page.click("#backBtn");
  await page.waitForTimeout(300);
  const closed = await page.evaluate(() => ({
    readerHidden: document.querySelector("#reader").hidden,
    paneLeft: getComputedStyle(document.querySelector(".pane-left")).display,
    spread: document.body.classList.contains("book-spread"),
    scroll: document.querySelector("#queueScroll").scrollTop,
  }));
  assert(closed.readerHidden && closed.paneLeft !== "none" && !closed.spread, "951 Back returns to the queue");
  assert(Math.abs(closed.scroll - saved) < 2, `951 Back preserves queue scroll (${saved} -> ${closed.scroll})`);
  await shot(page, "after-duo-951x669-back.png");

  await openFirstArticle(page);
  await page.keyboard.press("Escape");
  await page.waitForTimeout(250);
  assert(await page.evaluate(() => document.querySelector("#reader").hidden), "951 Escape closes the reader");

  await openFirstArticle(page);
  await page.goBack();
  await page.waitForTimeout(250);
  assert(await page.evaluate(() => document.querySelector("#reader").hidden && document.body.dataset.layout === "duo"), "951 browser back closes the reader");

  await page.click('[data-view="history"]');
  await page.waitForTimeout(250);
  await assertHingeClear(page, "951 history");
  await shot(page, "after-duo-951x669-history.png");
});

await withPage({ width: 1024, height: 720 }, async (page) => {
  assert(await page.evaluate(() => document.body.dataset.layout === "duo"), "iPad 1024x720 uses duo layout");
  await openFirstArticle(page);
  const ipad = await page.evaluate(() => ({
    spread: document.body.classList.contains("book-spread"),
    paneLeft: getComputedStyle(document.querySelector(".pane-left")).display,
    back: getComputedStyle(document.querySelector("#backBtn")).display,
  }));
  assert(!ipad.spread, "iPad reader stays out of Duo book-spread");
  assert(ipad.paneLeft !== "none", "iPad keeps the queue visible beside the reader");
  assert(ipad.back !== "none", "iPad reader shows Back");
  await assertBarNoOverlap(page, "iPad reader");
  await assertHingeClear(page, "iPad reader");
  await shot(page, "after-ipad-1024x720-reader.png");
  await page.click("#backBtn");
  await page.waitForTimeout(250);
  assert(await page.evaluate(() => document.querySelector("#reader").hidden), "iPad Back closes the reader");
});

await withPage({ width: 466, height: 678 }, async (page) => {
  assert(await page.evaluate(() => document.body.dataset.layout === "single"), "folded 466x678 stays single-pane");
  await shot(page, "after-folded-466x678-queue.png");
  await openFirstArticle(page);
  const folded = await page.evaluate(() => ({
    spread: document.body.classList.contains("book-spread"),
    back: getComputedStyle(document.querySelector("#backBtn")).display,
    cols: getComputedStyle(document.querySelector("#prose")).columnCount,
  }));
  assert(!folded.spread, "folded reader is not book-spread");
  assert(folded.back !== "none", "folded reader shows Back");
  await assertBarNoOverlap(page, "folded reader");
  assert(folded.cols === "auto" || folded.cols === "1", "folded reader is not two-column");
  await shot(page, "after-folded-466x678-reader.png");
  await page.click("#backBtn");
  await page.waitForTimeout(250);
  assert(await page.evaluate(() => document.querySelector("#reader").hidden && !document.querySelector("#paneLeft").hidden), "folded Back returns to the queue");
});

await withPage({ width: 390, height: 844 }, async (page) => {
  assert(await page.evaluate(() => document.body.dataset.layout === "single"), "iPhone 390x844 stays single-pane");
  await openFirstArticle(page);
  assert(await page.evaluate(() => getComputedStyle(document.querySelector("#backBtn")).display !== "none"), "iPhone reader shows Back");
  await assertBarNoOverlap(page, "iPhone reader");
  await shot(page, "after-iphone-390x844-reader.png");
  await page.keyboard.press("Escape");
  await page.waitForTimeout(250);
  assert(await page.evaluate(() => document.querySelector("#reader").hidden), "iPhone Escape closes the reader");
});

await browser.close();

if (failures.length) {
  console.error("\n" + failures.length + " failure(s)");
  process.exit(1);
}
console.log("\nAll Folio hinge/navigation checks passed.");
console.log("Screenshots:", OUT);
