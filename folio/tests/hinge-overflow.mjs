/**
 * Folio unfolded book-mode overflow checks.
 *
 *   node folio/tests/hinge-overflow.mjs
 *
 * Injects a long URL, unbroken token, wide image, and pre block, then asserts
 * nothing intersects the hinge band [center-20, center+20] on pages 1-3.
 * Also checks the resume pill stays out of the hinge.
 *
 * The public sample library starts with no saved progress, so this test
 * writes progress through PATCH /api/articles/{id}/progress before opening
 * the resume article.
 */
import { chromium } from "playwright";
import fs from "fs";
import path from "path";
import { fileURLToPath } from "url";

const BASE = process.env.FOLIO_URL || "http://127.0.0.1:8789/";
const HERE = path.dirname(fileURLToPath(import.meta.url));
const FIXTURE = fs.readFileSync(path.join(HERE, "fixtures/hinge-overflow.html"), "utf8");
const OUT = process.env.FOLIO_SHOTS || path.join(HERE, "../../.tmp-hinge-shots");
fs.mkdirSync(OUT, { recursive: true });

const failures = [];
function assert(cond, msg) {
  if (!cond) failures.push(msg);
  console.log((cond ? "PASS " : "FAIL ") + msg);
}

function intersectsBand(rect, bandLeft, bandRight) {
  return rect.right > bandLeft + 0.5 && rect.left < bandRight - 0.5 && rect.width > 0 && rect.height > 0;
}

async function collectBoxes(page) {
  return page.evaluate(() => {
    const boxes = [];
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
    let node;
    while ((node = walker.nextNode())) {
      const text = node.textContent.replace(/\s+/g, " ").trim();
      if (!text) continue;
      const el = node.parentElement;
      if (!el) continue;
      const style = getComputedStyle(el);
      if (style.display === "none" || style.visibility === "hidden" || Number(style.opacity) === 0) continue;
      if (el.closest("[hidden], .thumb-rail, .hinge, .book-mask")) continue;
      const range = document.createRange();
      range.selectNodeContents(node);
      let clip = null;
      for (let p = el; p; p = p.parentElement) {
        const ps = getComputedStyle(p);
        if (ps.overflow !== "visible" || ps.overflowX !== "visible" || ps.overflowY !== "visible") {
          clip = p.getBoundingClientRect();
          break;
        }
      }
      for (const r of range.getClientRects()) {
        let left = r.left, right = r.right, top = r.top, bottom = r.bottom;
        if (clip) {
          left = Math.max(left, clip.left);
          right = Math.min(right, clip.right);
          top = Math.max(top, clip.top);
          bottom = Math.min(bottom, clip.bottom);
        }
        const width = right - left, height = bottom - top;
        if (width < 1 || height < 1) continue;
        boxes.push({ kind: "text", text: text.slice(0, 80), left, right, top, bottom, width, height });
      }
    }
    for (const el of document.querySelectorAll(".prose a, .prose img, .prose pre, .prose code, .prose figure, .prose iframe, .prose video, .prose embed, #resumePill")) {
      const cs = getComputedStyle(el);
      if (cs.display === "none" || cs.visibility === "hidden" || Number(cs.opacity) === 0 || el.hidden) continue;
      for (const r of el.getClientRects()) {
        if (r.width < 1 || r.height < 1) continue;
        boxes.push({ kind: el.id === "resumePill" ? "resume" : el.tagName.toLowerCase(), text: (el.getAttribute("data-fixture") || el.alt || el.textContent || "").slice(0, 80), left: r.left, right: r.right, top: r.top, bottom: r.bottom, width: r.width, height: r.height });
      }
    }
    return boxes;
  });
}

async function assertHingeClear(page, label) {
  const w = await page.evaluate(() => window.innerWidth);
  const h = await page.evaluate(() => window.innerHeight);
  const bandLeft = w / 2 - 20;
  const bandRight = w / 2 + 20;
  const boxes = await collectBoxes(page);
  const hits = boxes.filter((r) => intersectsBand(r, bandLeft, bandRight) && r.bottom > 0 && r.top < h);
  assert(hits.length === 0, `${label}: nothing in hinge band [${bandLeft}, ${bandRight}] (hits=${hits.length}${hits[0] ? " e.g. " + JSON.stringify(hits[0]) : ""})`);
  return hits;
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

async function listArticleIds() {
  const res = await fetch(new URL("api/articles?status=all&limit=20", BASE));
  if (!res.ok) throw new Error("GET /api/articles failed: " + res.status);
  const data = await res.json();
  return (data.items || []).map((item) => item.id).filter(Boolean);
}

async function simulateProgress(id, scrollProgress) {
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
    body: JSON.stringify({ scroll_progress: scrollProgress, scroll_y: 0, paragraph_index: 2 }),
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
  await page.waitForTimeout(350);
}

async function turnPage(page) {
  await page.evaluate(() => {
    const startX = 700, endX = 200;
    const sc = document.querySelector("#readerScroll");
    sc.dispatchEvent(new TouchEvent("touchstart", { changedTouches: [new Touch({ identifier: 1, target: sc, clientX: startX, clientY: 300 })] }));
    sc.dispatchEvent(new TouchEvent("touchend", { changedTouches: [new Touch({ identifier: 1, target: sc, clientX: endX, clientY: 300 })] }));
  });
  await page.waitForTimeout(200);
}

const ids = await listArticleIds();
if (ids.length < 2) {
  console.error("Need at least two sample articles to run overflow checks.");
  process.exit(1);
}
const overflowId = ids[0];
const resumeId = ids[1];
await simulateProgress(resumeId, 0.42);

const browser = await chromium.launch({ headless: true });
const context = await browser.newContext({ viewport: { width: 951, height: 669 }, deviceScaleFactor: 2, hasTouch: true });
const page = await context.newPage();
await page.goto(BASE, { waitUntil: "networkidle" });
await page.waitForSelector("body[data-ready='true']");
await page.waitForTimeout(250);

await openArticle(page, overflowId);
assert(await page.evaluate(() => document.body.classList.contains("book-spread")), "951 overflow fixture enters book-spread");

await page.evaluate((html) => {
  const prose = document.querySelector("#prose");
  const anchor = prose.querySelector(".prose-sub") || prose.firstElementChild;
  if (anchor) anchor.insertAdjacentHTML("afterend", html);
  else prose.insertAdjacentHTML("afterbegin", html);
}, FIXTURE);
await page.waitForTimeout(250);

const present = await page.evaluate(() => ({
  url: !!document.querySelector("[data-fixture='long-url'] a"),
  token: !!document.querySelector("[data-fixture='long-token']"),
  image: !!document.querySelector("[data-fixture='wide-image'] img"),
  pre: !!document.querySelector("[data-fixture='pre-block']"),
}));
assert(present.url && present.token && present.image && present.pre, "overflow fixtures are in the reader");

for (const pageNo of [1, 2, 3]) {
  await assertHingeClear(page, `951 overflow page ${pageNo}`);
  await overlayHinge(page);
  await page.screenshot({ path: path.join(OUT, `after-duo-951x669-overflow-page${pageNo}.png`) });
  await page.evaluate(() => document.getElementById("hinge-debug-overlay")?.remove());
  if (pageNo < 3) await turnPage(page);
}

await page.click("#backBtn");
await page.waitForTimeout(250);

await simulateProgress(resumeId, 0.42);
await page.reload({ waitUntil: "networkidle" });
await page.waitForSelector("body[data-ready='true']");
await page.waitForTimeout(250);

await openArticle(page, resumeId);
await page.waitForFunction(() => {
  const el = document.querySelector("#resumePill");
  return el && !el.hidden && /Resumed/.test(el.textContent || "");
});
const pill = await page.evaluate(() => {
  const el = document.querySelector("#resumePill");
  const r = el.getBoundingClientRect();
  return {
    hidden: el.hidden,
    visible: el.classList.contains("is-visible"),
    text: el.textContent,
    left: r.left,
    right: r.right,
    width: r.width,
  };
});
assert(!pill.hidden && /Resumed/.test(pill.text), `resume pill is shown (${pill.text || "missing"})`);
await assertHingeClear(page, "951 resume pill");
await overlayHinge(page);
await page.screenshot({ path: path.join(OUT, "after-duo-951x669-resume-pill.png") });

await context.close();
await browser.close();

if (failures.length) {
  console.error("\n" + failures.length + " failure(s)");
  process.exit(1);
}
console.log("\nAll Folio hinge overflow checks passed.");
console.log("Screenshots:", OUT);
