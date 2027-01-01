/* ==========================================================================
   Folio — Quiet X Reader
   Queue, long-article summary sheet, distraction-free reader with persistent
   progress, history & stats. Layout adapts to iPhone, folded Duo, unfolded
   Duo (hinge-safe dual screen) and desktop.
   ========================================================================== */
(function () {
  "use strict";

  var API = window.FolioAPI;
  var PREFS_KEY = "folio.prefs.v1";
  var LONG_MIN = 6;
  var AUTO_DONE = 0.96;
  var FONT_STEPS = [17, 18, 19, 21, 23, 25];

  var $ = function (sel, root) { return (root || document).querySelector(sel); };
  var $$ = function (sel, root) { return Array.prototype.slice.call((root || document).querySelectorAll(sel)); };

  var state = {
    articles: [],
    filter: "queue",
    order: "desc",
    view: "queue",        // queue | history (dock)
    openId: null,         // article open in reader
    readerOpen: false,    // reader visible (single-screen: screen === reader)
    sheetId: null,
    fontIdx: 2,
    layout: "single",
    newIds: {},
    revealList: false,    // unfolded Duo: show queue beside the reader
    foldSide: false,      // side-by-side fold / book-spread viewport
  };

  var prefs = loadPrefs();
  state.fontIdx = typeof prefs.fontIdx === "number" ? prefs.fontIdx : 2;
  state.order = prefs.order === "asc" ? "asc" : "desc";
  state.focus = prefs.focus === true;
  state.filter = ["queue", "reading", "done"].indexOf(prefs.filter) !== -1 ? prefs.filter : "queue";

  function loadPrefs() { try { return JSON.parse(localStorage.getItem(PREFS_KEY) || "{}") || {}; } catch (e) { return {}; } }
  function savePrefs() {
    prefs.fontIdx = state.fontIdx; prefs.order = state.order; prefs.filter = state.filter;
    prefs.openId = state.openId; prefs.readerOpen = state.readerOpen; prefs.view = state.view;
    prefs.focus = !!state.focus;
    try { localStorage.setItem(PREFS_KEY, JSON.stringify(prefs)); } catch (e) {}
  }

  /* ------------------------------------------------------------ Utils */
  function esc(s) { return String(s == null ? "" : s).replace(/[&<>"']/g, function (c) { return { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]; }); }
  function byId(id) { for (var i = 0; i < state.articles.length; i++) if (state.articles[i].id === id) return state.articles[i]; return null; }
  function isLong(a) { return a.needs_summary_popup === true || (a.needs_summary_popup == null && (a.read_time_min || 0) >= LONG_MIN); }
  function isHidden(a) {
    if (a.dismissed) return true;
    if (a.snoozed_until && Date.parse(a.snoozed_until) > Date.now()) return true;
    return false;
  }
  function safeUrl(u) { return typeof u === "string" && /^https?:\/\//i.test(u) ? u : ""; }
  function mediaSrc(u) { return API.mediaUrl ? API.mediaUrl(u) : safeUrl(u); }
  function pct(r) { return Math.round(Math.max(0, Math.min(1, r || 0)) * 100); }
  function isDual() { return state.layout !== "single"; }

  var dateFmt = new Intl.DateTimeFormat("en-CA", { month: "short", day: "numeric" });
  var dateFmtYear = new Intl.DateTimeFormat("en-CA", { month: "short", day: "numeric", year: "numeric" });
  var timeFmt = new Intl.DateTimeFormat("en-CA", { hour: "numeric", minute: "2-digit" });
  function fmtDate(iso) {
    var d = new Date(iso); if (isNaN(d)) return "";
    return d.getFullYear() === new Date().getFullYear() ? dateFmt.format(d) : dateFmtYear.format(d);
  }
  function fmtSync(iso) {
    if (!iso) return "Not synced yet";
    var d = new Date(iso); var now = new Date();
    var sameDay = d.toDateString() === now.toDateString();
    return "Synced " + (sameDay ? timeFmt.format(d) : fmtDate(iso) + ", " + timeFmt.format(d));
  }
  var KIND = { x_article: "X Article", long_post: "Long post", post: "Post", external_link: "Linked article", thread: "Thread" };

  function sorted(list) {
    var dir = state.order === "asc" ? 1 : -1;
    return list.slice().sort(function (a, b) { return dir * (new Date(a.published_at) - new Date(b.published_at)); });
  }
  function counts() {
    var c = { all: state.articles.length, unread: 0, reading: 0, done: 0, open: 0, hidden: 0 };
    state.articles.forEach(function (a) {
      if (isHidden(a)) { c.hidden++; return; }
      if (a.status === "done") c.done++;
      else if (a.status === "reading") { c.reading++; c.open++; }
      else { c.unread++; c.open++; }
    });
    return c;
  }

  /* ------------------------------------------------------------ Layout */
  var HINGE_DEAD = 48;
  function viewportSegments() {
    var segs = window.viewport && window.viewport.segments;
    return segs && segs.length ? segs : null;
  }
  function sideFoldMetrics() {
    var w = window.innerWidth;
    var h = window.innerHeight || 1;
    var segs = viewportSegments();
    var side = false;
    var hingeStart = w / 2;
    var hingeEnd = w / 2;
    if (segs && segs.length >= 2) {
      var a = segs[0], b = segs[1];
      var left = a.left <= b.left ? a : b;
      var right = a.left <= b.left ? b : a;
      side = Math.abs(left.top - right.top) < 8 && left.left !== right.left;
      if (side) {
        hingeStart = left.left + left.width;
        hingeEnd = right.left;
      }
    } else if (window.matchMedia) {
      side = window.matchMedia("(horizontal-viewport-segments: 2)").matches;
    }
    if (!side && w >= 900 && w <= 1020 && h >= 620 && h <= 720) side = true;
    if (side && hingeEnd - hingeStart < HINGE_DEAD) {
      var mid = (hingeStart + hingeEnd) / 2;
      hingeStart = mid - HINGE_DEAD / 2;
      hingeEnd = mid + HINGE_DEAD / 2;
    }
    return { side: side, hingeStart: hingeStart, hingeEnd: hingeEnd, width: w };
  }
  function applyHingeMetrics() {
    var m = sideFoldMetrics();
    var root = document.documentElement;
    var dead = Math.max(HINGE_DEAD, m.hingeEnd - m.hingeStart);
    var mid = (m.hingeStart + m.hingeEnd) / 2;
    var start = mid - dead / 2;
    var end = mid + dead / 2;
    root.style.setProperty("--hinge-dead", dead + "px");
    root.style.setProperty("--hinge-half", (dead / 2) + "px");
    root.style.setProperty("--pane-left", start + "px");
    root.style.setProperty("--pane-right", (m.width - end) + "px");
    state.foldSide = !!m.side;
  }
  function detectLayout() {
    var w = window.innerWidth;
    var h = window.innerHeight || 1;
    // Real unfolded foldables are ~740–960 CSS px wide in landscape, not 1114.
    // Two-pane when wide (>= 960) or landscape-ish and at least 720px.
    var dual = w >= 960 || (w >= 720 && (w / h) >= 1.1);
    var next = !dual ? "single" : (w >= 1220 ? "desktop" : "duo");
    state.layout = next;
    document.body.dataset.layout = next;
    applyHingeMetrics();
  }
  /* Focus mode: only meaningful on split layouts while an article is open. */
  function applyFocus() {
    var foldReader = state.foldSide && state.readerOpen;
    var on = !!state.focus && !foldReader;
    document.body.classList.toggle("focus-mode", on);
    var btn = $("#focusBtn");
    if (!btn) return;
    if (foldReader) {
      var listShown = !!state.revealList;
      btn.setAttribute("aria-pressed", listShown ? "true" : "false");
      btn.setAttribute("aria-label", listShown ? "Hide queue" : "Show queue");
      btn.title = listShown ? "Hide queue (F)" : "Show queue (F)";
      return;
    }
    btn.setAttribute("aria-pressed", on ? "true" : "false");
    btn.setAttribute("aria-label", on ? "Exit focus mode" : "Focus mode");
    btn.title = on ? "Exit focus mode (F)" : "Focus mode (F)";
  }
  function setFocus(on) {
    if (state.foldSide && state.readerOpen) {
      var anchor = readerVisible() ? (lastAnchor || captureReadingAnchor()) : null;
      if (anchor) { restoring = true; layoutBusy = true; }
      state.revealList = !state.revealList;
      savePrefs();
      detectBookMode();
      applyFocus();
      syncScreens();
      if (anchor) restoreReadingAnchorSoon(anchor);
      return;
    }
    state.focus = !!on;
    savePrefs();
    applyFocus();
  }
  function focusAvailable() {
    return isDual() && document.body.dataset.right === "reader";
  }

  function syncScreens() {
    var body = document.body;
    var reader = $("#reader"), history = $("#history");
    if (isDual()) {
      body.dataset.screen = "dual";
      var showHistory = state.view === "history";
      history.hidden = !showHistory;
      var showReader = !showHistory && state.readerOpen && !!byId(state.openId);
      reader.hidden = !showReader;
      body.dataset.right = showHistory ? "history" : (showReader ? "reader" : "empty");
    } else {
      history.hidden = state.view !== "history";
      if (state.view === "history") {
        body.dataset.screen = "history";
        reader.hidden = true;
      } else if (state.readerOpen && byId(state.openId)) {
        body.dataset.screen = "reader";
        reader.hidden = false;
      } else {
        body.dataset.screen = "queue";
        reader.hidden = true;
      }
      body.dataset.right = body.dataset.screen;
    }
    $$(".rail-btn").forEach(function (b) {
      var active = b.dataset.view === state.view;
      b.classList.toggle("is-active", active);
      if (active) b.setAttribute("aria-current", "page"); else b.removeAttribute("aria-current");
    });
    moveDockIndicator();
  }
  function moveDockIndicator() {
    var active = $(".rail-btn.is-active");
    var ind = $("#railIndicator");
    if (!active || !ind) return;
    if (!active.offsetHeight) return; // rail hidden (reader) — reposition when it returns
    ind.style.height = active.offsetHeight + "px";
    ind.style.transform = "translateY(" + active.offsetTop + "px)";
  }

  /* ------------------------------------------------------------ Queue rendering */
  var CHECK = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m5 12.5 4.5 4.5L19 7.5"/></svg>';

  function rowState(a) {
    if (a.status === "done") return '<span class="row-state is-done">' + CHECK + 'Completed</span>';
    if (a.status === "reading" && a.scroll_progress > 0) return '<span class="row-state is-reading">' + pct(a.scroll_progress) + '% · Resume</span>';
    if (a.status === "reading") return '<span class="row-state is-reading">Resume</span>';
    return '<span class="row-state">Unread</span>';
  }

  function renderQueue() {
    var c = counts();
    $("#openCount").textContent = c.open;
    $("#openCountLabel").textContent = c.open === 1 ? "piece waiting" : "pieces waiting";
    $('[data-count="open"]').textContent = c.open;
    $('[data-count="reading"]').textContent = c.reading;
    $('[data-count="done"]').textContent = c.done;
    if ($('[data-count="hidden"]')) $('[data-count="hidden"]').textContent = c.hidden;
    $$(".filter").forEach(function (f) { f.setAttribute("aria-selected", f.dataset.filter === state.filter ? "true" : "false"); });
    var sortBtn = $("#sortBtn");
    sortBtn.dataset.order = state.order;
    $("#sortLabel").textContent = state.order === "asc" ? "Oldest" : "Newest";
    sortBtn.setAttribute("aria-label", "Sort order: " + (state.order === "asc" ? "oldest first" : "newest first") + ". Tap to change.");
    $("#syncTime").textContent = fmtSync(API.lastSyncAt);

    var q = (state.query || "").trim().toLowerCase();
    var list = state.articles.filter(function (a) {
      if (state.filter === "hidden") return isHidden(a);
      if (isHidden(a)) return false;
      if (state.filter === "queue") return a.status !== "done";
      if (state.filter === "reading") return a.status === "reading";
      return a.status === "done";
    });
    if (q) {
      list = list.filter(function (a) {
        return [a.title, a.author_name, a.author_handle, a.preview, a.body_text].join(" ").toLowerCase().indexOf(q) !== -1;
      });
    }
    list = sorted(list);
    list.sort(function (a, b) { return (b.pinned ? 1 : 0) - (a.pinned ? 1 : 0); });

    var ol = $("#queueList");
    ol.innerHTML = list.map(function (a) {
      var progress = a.status === "done" ? 1 : (a.scroll_progress || 0);
      var cls = "row" + (a.status === "done" ? " is-done" : "") + (a.id === state.openId && state.readerOpen ? " is-current" : "") + (state.newIds[a.id] ? " is-new" : "");
      return '<li class="' + cls + '" data-id="' + esc(a.id) + '">' +
        '<button class="row-btn" type="button" data-open="' + esc(a.id) + '">' +
          '<span class="row-meta"><span class="row-author"><b>' + esc(a.author_name) + '</b> <span class="handle">@' + esc(a.author_handle) + '</span></span>' +
          '<span class="row-date">' + esc(fmtDate(a.published_at)) + '</span></span>' +
          '<span class="row-title" role="heading" aria-level="2" style="display:block">' + esc(a.title) + '</span>' +
          '<span class="row-foot"><span class="row-time">' + a.read_time_min + ' min</span>' +
            (isLong(a) && a.status !== "done" ? '<span class="row-cue">Long · Summary</span>' : '') +
            rowState(a) + '</span>' +
          '<span class="row-track" aria-hidden="true"><span class="row-fill" style="transform:scaleX(' + progress.toFixed(3) + ')"></span></span>' +
        '</button></li>';
    }).join("");

    var empty = $("#queueEmpty");
    if (!list.length) {
      empty.hidden = false;
      var msg = state.filter === "reading" ? ["Nothing in progress", "Articles you start reading will wait here, right where you left them."]
        : state.filter === "done" ? ["Nothing finished yet", "Articles you complete or mark done will collect here."]
        : ["Your queue is clear", "Tap Sync to check for new to-read bookmarks."];
      empty.innerHTML = "<h3>" + msg[0] + "</h3><p>" + msg[1] + "</p>";
    } else empty.hidden = true;
  }

  /* ------------------------------------------------------------ Reader */
  var readerScroll = $("#readerScroll");
  var current = null;        // full article in reader
  var restoring = false;
  var saveTimer = null;
  var lastSavedRatio = -1;
  var resumeTimer = null;

  function applyFont() {
    document.documentElement.style.setProperty("--reader-size", FONT_STEPS[state.fontIdx] + "px");
    $("#fontDown").disabled = state.fontIdx === 0;
    $("#fontUp").disabled = state.fontIdx === FONT_STEPS.length - 1;
  }

  function renderBlocks(blocks) {
    var html = ""; var inList = false;
    (blocks || []).forEach(function (b, i) {
      var t = esc(b.text || "");
      if (b.type === "list_item") { if (!inList) { html += "<ul>"; inList = true; } html += '<li data-idx="' + i + '">' + t + "</li>"; return; }
      if (inList) { html += "</ul>"; inList = false; }
      if (b.type === "heading") html += '<h2 data-idx="' + i + '">' + t + "</h2>";
      else if (b.type === "quote") html += '<blockquote data-idx="' + i + '">' + t + "</blockquote>";
      else if (b.type === "code" || b.type === "pre") html += '<pre data-idx="' + i + '"><code>' + t + "</code></pre>";
      else if (b.type === "image") { var src = mediaSrc(b.url); if (src) html += '<figure data-idx="' + i + '"><img src="' + esc(src) + '" alt="' + esc(b.alt || "") + '" loading="lazy" />' + (b.alt ? "<figcaption>" + esc(b.alt) + "</figcaption>" : "") + "</figure>"; }
      else if (b.type) html += '<p data-idx="' + i + '">' + linkify(b.text || "") + "</p>";
    });
    if (inList) html += "</ul>";
    return html;
  }

  function endFooter(a) {
    var next = nextInQueue(a.id);
    if (a.status === "done") {
      var reason = a.completed_reason === "finished" ? "You reached the end." : "Marked done.";
      return '<footer class="reader-end is-done" data-testid="reader-end"><div class="end-mark">Completed</div>' +
        '<div class="end-actions">' + (next ? '<button class="btn btn-teal" type="button" data-next="' + esc(next.id) + '">Next in queue</button>' : '') +
        '<button class="btn btn-quiet" type="button" data-reopen="' + esc(a.id) + '">Return to queue</button></div>' +
        '<p class="end-note">' + reason + (next ? "" : " Nothing else is waiting.") + "</p></footer>";
    }
    return '<footer class="reader-end" data-testid="reader-end"><div class="end-mark">End</div>' +
      '<div class="end-actions"><button class="btn btn-primary" type="button" data-finish="' + esc(a.id) + '">Mark done</button></div></footer>';
  }

  function nextInQueue(excludeId) {
    var open = state.articles.filter(function (a) { return a.status !== "done" && a.id !== excludeId; });
    open = open.sort(function (a, b) { return new Date(b.published_at) - new Date(a.published_at); });
    return open.filter(function (a) { return a.status === "reading"; })[0] || open[0] || null;
  }
  function neighborIds(article) {
    if (article && (article.prev_id || article.next_id)) {
      return { prev: article.prev_id || null, next: article.next_id || null };
    }
    var ordered = state.articles.slice().sort(function (a, b) {
      return new Date(b.published_at) - new Date(a.published_at);
    });
    var idx = -1;
    for (var i = 0; i < ordered.length; i++) if (ordered[i].id === article.id) { idx = i; break; }
    return {
      prev: idx > 0 ? ordered[idx - 1].id : null,
      next: idx >= 0 && idx < ordered.length - 1 ? ordered[idx + 1].id : null
    };
  }

  function linkify(text) {
    var raw = String(text || "");
    var re = /(https?:\/\/[^\s<]+)/g;
    var out = "";
    var last = 0;
    var m;
    while ((m = re.exec(raw))) {
      out += esc(raw.slice(last, m.index));
      var href = safeUrl(m[1].replace(/[),.;]+$/, ""));
      out += href ? '<a href="' + esc(href) + '" target="_blank" rel="noopener noreferrer">' + esc(m[1]) + "</a>" : esc(m[1]);
      last = m.index + m[1].length;
    }
    out += esc(raw.slice(last));
    return out.replace(/\n/g, "<br />");
  }

  function postExtras(a) {
    var html = "";
    (a.media || []).forEach(function (m) {
      var src = mediaSrc(m.url);
      if (src) html += '<figure class="post-media"><img src="' + esc(src) + '" alt="" loading="lazy" /></figure>';
    });
    if (a.quoted_post) {
      html += '<aside class="quoted-post"><p class="quoted-kicker">Quoted post</p><p class="mono">@' + esc(a.quoted_post.author_handle || "") + '</p><p>' + esc(a.quoted_post.text || "") + "</p></aside>";
    }
    if (a.links && a.links.length) {
      html += '<ul class="post-links">' + a.links.map(function (l) {
        var href = safeUrl(l.url);
        return href ? '<li><a href="' + esc(href) + '" target="_blank" rel="noopener noreferrer">' + esc(l.label || href) + "</a></li>" : "";
      }).join("") + "</ul>";
    }
    var original = safeUrl(a.source_url);
    var external = safeUrl(a.external_url);
    html += '<div class="post-actions">';
    if (original) html += '<a class="btn btn-quiet" href="' + esc(original) + '" target="_blank" rel="noopener noreferrer">Open original</a>';
    if (external) html += '<button class="btn btn-primary" type="button" data-read-link="' + esc(external) + '">Read linked article</button>';
    html += '<button class="chip-btn" type="button" data-pin="' + esc(a.id) + '">' + (a.pinned ? "Unpin" : "Pin") + "</button>";
    html += '<button class="chip-btn" type="button" data-snooze="' + esc(a.id) + '">Snooze</button>';
    html += '<button class="chip-btn" type="button" data-dismiss="' + esc(a.id) + '">Dismiss</button>';
    html += "</div>";
    var heads = (a.blocks || []).filter(function (b) { return b.type === "heading"; });
    if (heads.length) {
      html += '<nav class="toc" id="tocNav" hidden><p class="quoted-kicker">Contents</p>' + heads.map(function (h, i) {
        return '<button type="button" data-toc="' + i + '">' + esc(h.text) + "</button>";
      }).join("") + "</nav>";
    }
    var nav = neighborIds(a);
    html += '<div class="reader-nav">';
    if (nav.prev) html += '<button class="chip-btn" type="button" data-open="' + esc(nav.prev) + '">Previous</button>';
    if (nav.next) html += '<button class="chip-btn" type="button" data-open="' + esc(nav.next) + '">Next</button>';
    html += "</div>";
    return html;
  }

  function renderReader(a) {
    var blocks = a.blocks && a.blocks.length ? a.blocks : String(a.body_text || "").split(/\n\s*\n/).map(function (t) { return { type: "paragraph", text: t }; });
    $("#prose").innerHTML =
      '<div class="prose-meta"><b>' + esc(a.author_name) + '</b><span class="mono">@' + esc(a.author_handle) + '</span><span class="mono">' + esc(fmtDate(a.published_at)) + '</span></div>' +
      '<h1 class="prose-title">' + esc(a.title) + '</h1>' +
      '<div class="prose-sub"><span>' + a.read_time_min + ' min read</span><span class="kind">' + esc(KIND[a.content_type] || "Post") + '</span>' +
        (API.isSample ? '<span>Sample data</span>' : '') + '</div>' +
      postExtras(a) +
      renderBlocks(blocks) +
      endFooter(a);
    $("#readerBarTitle").textContent = a.title;
    updateDoneButton(a);
  }

  function updateDoneButton(a) {
    var b = $("#markDoneBtn");
    var done = a && a.status === "done";
    b.classList.toggle("is-done", !!done);
    $("span", b).textContent = done ? "Done" : "Mark done";
    b.setAttribute("aria-pressed", done ? "true" : "false");
  }

  function refreshFooter() {
    if (!current) return;
    var f = $(".reader-end", $("#prose"));
    if (f) f.outerHTML = endFooter(current);
  }

  function bookSpreadOn() { return document.body.classList.contains("book-spread"); }
  var bookPage = 0;
  function bookSpreadStride() {
    var prose = $("#prose");
    if (!prose) return readerScroll.clientWidth;
    var cs = getComputedStyle(prose);
    var gap = parseFloat(cs.columnGap) || HINGE_DEAD;
    var padL = parseFloat(cs.paddingLeft) || 0;
    var padR = parseFloat(cs.paddingRight) || 0;
    var content = Math.max(0, prose.clientWidth - padL - padR);
    var colW = Math.max(0, (content - gap) / 2);
    return 2 * (colW + gap);
  }
  function bookPageCount() {
    var stride = bookSpreadStride();
    if (stride <= 0) return 1;
    var extra = Math.max(0, $("#prose").scrollWidth - $("#prose").clientWidth);
    return Math.max(1, Math.round(extra / stride) + 1);
  }
  function applyBookPage() {
    var prose = $("#prose");
    if (!prose) return;
    if (!bookSpreadOn()) {
      prose.style.transform = "";
      bookPage = 0;
      return;
    }
    var maxPage = Math.max(0, bookPageCount() - 1);
    if (bookPage > maxPage) bookPage = maxPage;
    if (bookPage < 0) bookPage = 0;
    prose.style.transform = "translateX(" + (-bookPage * bookSpreadStride()) + "px)";
  }
  function maxScroll() {
    if (bookSpreadOn()) return Math.max(0, bookPageCount() - 1);
    return Math.max(0, readerScroll.scrollHeight - readerScroll.clientHeight);
  }
  function ratioNow() {
    var m = maxScroll();
    // A short post that fits the viewport is not finished just because it cannot scroll.
    if (m <= 0) return current && current.status === "done" ? 1 : 0;
    var pos = bookSpreadOn() ? bookPage : readerScroll.scrollTop;
    return Math.max(0, Math.min(1, pos / m));
  }
  function turnBookPage(dir) {
    bookPage += dir;
    applyBookPage();
    rememberAnchor();
    persistProgress(true);
  }
  function readerVisible() {
    return state.readerOpen && !$("#reader").hidden && document.body.dataset.screen !== "history";
  }

  var lastAnchor = null;
  var pendingAnchor = null;
  var layoutTimer = 0;
  var layoutBusy = false;

  function readerBox() {
    return readerScroll.getBoundingClientRect();
  }
  function intersectReader(node, box) {
    var r = node.getBoundingClientRect();
    var left = Math.max(r.left, box.left);
    var right = Math.min(r.right, box.right);
    var top = Math.max(r.top, box.top);
    var bottom = Math.min(r.bottom, box.bottom);
    if (right - left <= 2 || bottom - top <= 2) return null;
    return { left: left, top: top, raw: r };
  }
  function captureReadingAnchor() {
    var prose = $("#prose");
    var box = readerBox();
    var spread = bookSpreadOn();
    var ratio = 0;
    try { ratio = ratioNow(); } catch (e) { ratio = 0; }
    if (!prose) return { start: true, idx: 0, fraction: 0, ratio: ratio };
    if (!spread && readerScroll.scrollTop <= 2) {
      return { start: true, idx: 0, fraction: 0, ratio: ratio };
    }
    if (spread && bookPage <= 0) {
      var title = $(".prose-title", prose);
      if (title && intersectReader(title, box)) {
        return { start: true, idx: 0, fraction: 0, ratio: ratio };
      }
    }
    var nodes = $$("[data-idx]", prose);
    var best = null;
    for (var i = 0; i < nodes.length; i++) {
      var hit = intersectReader(nodes[i], box);
      if (!hit) continue;
      if (!spread) {
        best = { node: nodes[i], hit: hit };
        break;
      }
      if (!best || hit.left < best.hit.left - 2 || (Math.abs(hit.left - best.hit.left) <= 2 && hit.top < best.hit.top)) {
        best = { node: nodes[i], hit: hit };
      }
    }
    if (!best) {
      if (!spread && readerScroll.scrollTop + readerScroll.clientHeight >= readerScroll.scrollHeight - 4 && nodes.length) {
        var last = nodes[nodes.length - 1];
        return { start: false, idx: Number(last.dataset.idx), fraction: 0, ratio: ratio };
      }
      return { start: spread && bookPage <= 0, idx: 0, fraction: 0, ratio: ratio };
    }
    var frac = 0;
    if (!spread && best.hit.raw.height > 0 && best.hit.raw.top < box.top) {
      frac = Math.max(0, Math.min(0.95, (box.top - best.hit.raw.top) / best.hit.raw.height));
    }
    return { start: false, idx: Number(best.node.dataset.idx), fraction: frac, ratio: ratio };
  }
  function rememberAnchor() {
    if (layoutBusy || restoring) return;
    if (!current || !readerVisible()) return;
    lastAnchor = captureReadingAnchor();
  }
  function pageForNode(node) {
    var prose = $("#prose");
    if (!prose || !node) return 0;
    var prev = prose.style.transform;
    prose.style.transform = "none";
    var stride = bookSpreadStride();
    var proseLeft = prose.getBoundingClientRect().left;
    var x = node.getBoundingClientRect().left - proseLeft;
    prose.style.transform = prev;
    if (stride <= 0) return 0;
    var page = Math.floor(Math.max(0, x + 1) / stride);
    var maxPage = Math.max(0, bookPageCount() - 1);
    if (page > maxPage) page = maxPage;
    return page;
  }
  function restoreReadingAnchor(anchor) {
    if (!anchor || !current || !readerScroll) return;
    if (anchor.start) {
      if (bookSpreadOn()) { bookPage = 0; applyBookPage(); }
      else { applyBookPage(); readerScroll.scrollTop = 0; }
      setProgressBar(ratioNow());
      return;
    }
    var node = anchor.idx != null ? $('#prose [data-idx="' + anchor.idx + '"]') : null;
    if (!node) {
      if (typeof anchor.ratio === "number") {
        if (bookSpreadOn()) { bookPage = Math.round(anchor.ratio * maxScroll()); applyBookPage(); }
        else { applyBookPage(); readerScroll.scrollTop = Math.round(anchor.ratio * maxScroll()); }
      }
      return;
    }
    if (bookSpreadOn()) {
      bookPage = pageForNode(node);
      applyBookPage();
    } else {
      applyBookPage();
      var box = readerBox();
      var nr = node.getBoundingClientRect();
      var frac = Math.max(0, Math.min(0.95, anchor.fraction || 0));
      readerScroll.scrollTop += (nr.top + frac * nr.height) - box.top;
    }
    setProgressBar(ratioNow());
  }
  function restoreReadingAnchorSoon(anchor) {
    if (!anchor) {
      restoring = false;
      layoutBusy = false;
      return;
    }
    restoring = true;
    layoutBusy = true;
    var apply = function () { restoreReadingAnchor(anchor); };
    apply();
    requestAnimationFrame(function () {
      apply();
      requestAnimationFrame(function () {
        apply();
        setTimeout(function () {
          apply();
          restoring = false;
          layoutBusy = false;
          lastAnchor = captureReadingAnchor();
          if (current && readerVisible()) persistProgress(true);
        }, 90);
      });
    });
  }
  function onViewportSignal() {
    if (current && readerVisible() && !pendingAnchor && !restoring) {
      pendingAnchor = lastAnchor || captureReadingAnchor();
      restoring = true;
      layoutBusy = true;
    } else if (layoutBusy && pendingAnchor) {
      restoring = true;
    }
    clearTimeout(layoutTimer);
    layoutTimer = setTimeout(finishLayoutTransition, 70);
  }
  function finishLayoutTransition() {
    var prev = state.layout;
    detectLayout();
    if (prev !== state.layout) syncScreens();
    detectBookMode();
    moveDockIndicator();
    var anchor = pendingAnchor;
    pendingAnchor = null;
    if (anchor && current && state.readerOpen) restoreReadingAnchorSoon(anchor);
    else layoutBusy = false;
  }

  function paragraphNow() {
    var anchor = lastAnchor && (layoutBusy || restoring) ? lastAnchor : captureReadingAnchor();
    return anchor && anchor.idx != null ? anchor.idx : 0;
  }

  function setProgressBar(r) { $("#readProgressFill").style.transform = "scaleX(" + Math.max(0, Math.min(1, r)).toFixed(4) + ")"; }

  function persistProgress(force) {
    if (!current || restoring) return;
    var r = ratioNow();
    setProgressBar(r);
    if (!force && Math.abs(r - lastSavedRatio) < 0.002) return;
    lastSavedRatio = r;
    var id = current.id;
    var payload = { scroll_progress: Number(r.toFixed(4)), scroll_y: Math.round(bookSpreadOn() ? bookPage : readerScroll.scrollTop), paragraph_index: paragraphNow() };
    API.saveProgress(id, payload);
    rememberAnchor();
    var a = byId(id);
    if (a) {
      a.scroll_progress = payload.scroll_progress; a.scroll_y = payload.scroll_y; a.paragraph_index = payload.paragraph_index;
      if (a.status === "unread" && payload.scroll_progress > 0.005) a.status = "reading";
      current.scroll_progress = payload.scroll_progress;
    }
    if (r >= AUTO_DONE && current.status !== "done" && maxScroll() > 0 && !state.suppressAutoDone) completeArticle(id, "finished");
    else updateQueueRow(id);
  }

  function updateQueueRow(id) {
    var a = byId(id);
    var row = a && document.querySelector('#queueList [data-id="' + id + '"]');
    if (!a || !row) { renderQueue(); return; }
    var fill = row.querySelector(".row-fill");
    if (fill) fill.style.transform = "scaleX(" + (a.status === "done" ? 1 : (a.scroll_progress || 0)).toFixed(3) + ")";
    row.classList.toggle("is-done", a.status === "done");
    row.classList.toggle("is-current", a.id === state.openId && state.readerOpen);
  }

  readerScroll.addEventListener("scroll", function () {
    if (restoring) return;
    setProgressBar(ratioNow());
    rememberAnchor();
    clearTimeout(saveTimer);
    saveTimer = setTimeout(persistProgress, 120);
  }, { passive: true });

  function showResumePill(text) {
    var pill = $("#resumePill");
    pill.textContent = text;
    pill.hidden = false;
    requestAnimationFrame(function () { pill.classList.add("is-visible"); });
    clearTimeout(resumeTimer);
    resumeTimer = setTimeout(function () {
      pill.classList.remove("is-visible");
      setTimeout(function () { pill.hidden = true; }, 260);
    }, 2600);
  }

  function restoreScroll(a) {
    restoring = true;
    var apply = function () {
      var m = maxScroll();
      var y = 0;
      if (a.scroll_progress > 0) {
        y = Math.round(a.scroll_progress * m);
        // Prefer the exact pixel if it agrees with the saved ratio (same layout).
        if (a.scroll_y > 0 && m > 0 && Math.abs(a.scroll_y / m - a.scroll_progress) < 0.03) y = Math.min(a.scroll_y, m);
      }
      if (bookSpreadOn()) {
        bookPage = a.scroll_progress > 0 ? Math.round(a.scroll_progress * Math.max(1, bookPageCount() - 1)) : 0;
        applyBookPage();
      } else {
        readerScroll.scrollTop = y;
        applyBookPage();
      }
      setProgressBar(m <= 0 ? 0 : y / m);
    };
    apply();
    requestAnimationFrame(function () {
      apply();
      setTimeout(function () { apply(); restoring = false; lastSavedRatio = ratioNow(); rememberAnchor(); }, 80);
    });
    if (a.status !== "done" && a.scroll_progress > 0.01 && a.scroll_progress < AUTO_DONE) showResumePill("Resumed at " + pct(a.scroll_progress) + "%");
  }

  var queueScrollTop = 0;
  var queueScrollLocked = false;
  var readerHistoryOn = false;
  var ignorePop = false;
  function rememberQueueScroll() {
    var sc = $("#queueScroll");
    if (sc && !state.readerOpen) {
      queueScrollTop = sc.scrollTop;
      queueScrollLocked = true;
    }
  }
  function restoreQueueScroll() {
    var sc = $("#queueScroll");
    if (!sc) return;
    sc.scrollTop = queueScrollTop;
  }
  function pushReaderHistory(id) {
    var payload = { folio: "reader", id: id };
    try {
      if (readerHistoryOn) history.replaceState(payload, "");
      else {
        history.pushState(payload, "");
        readerHistoryOn = true;
      }
    } catch (e) {}
  }
  function requestCloseReader() {
    closeReader();
  }

  function openReader(id, opts) {
    opts = opts || {};
    closeSheet(true);
    if (!state.readerOpen && !queueScrollLocked) rememberQueueScroll();
    return API.get(id).then(function (full) {
      var summary = byId(id);
      if (summary) full = Object.assign({}, full, { status: summary.status, scroll_progress: summary.scroll_progress, scroll_y: summary.scroll_y, completed_reason: summary.completed_reason });
      current = full;
      state.openId = id;
      state.readerOpen = true;
      lastAnchor = null;
      pendingAnchor = null;
      if (!opts.keepSpread) state.revealList = false;
      if (state.view === "history" && !opts.keepHistory) state.view = "queue";
      if (full.status === "unread") {
        full.status = "reading";
        if (summary) summary.status = "reading";
        API.saveProgress(id, { scroll_progress: full.scroll_progress || 0, scroll_y: full.scroll_y || 0, paragraph_index: full.paragraph_index || 0 });
      }
      renderReader(full);
      syncScreens();
      detectBookMode();
      applyFocus();
      bookPage = 0;
      applyBookPage();
      renderQueue();
      savePrefs();
      restoreScroll(full);
      if (!opts.silentHistory) pushReaderHistory(id);
      if (!opts.silent) readerScroll.focus({ preventScroll: true });
    });
  }

  function closeReader(opts) {
    opts = opts || {};
    persistProgress(true);
    state.readerOpen = false;
    state.revealList = false;
    lastAnchor = null;
    pendingAnchor = null;
    if (!opts.fromPop && readerHistoryOn) {
      readerHistoryOn = false;
      ignorePop = true;
      try { history.back(); } catch (e) { ignorePop = false; }
    } else {
      readerHistoryOn = false;
    }
    savePrefs();
    detectBookMode();
    applyFocus();
    syncScreens();
    renderQueue();
    restoreQueueScroll();
    requestAnimationFrame(restoreQueueScroll);
    queueScrollLocked = false;
  }

  /* ------------------------------------------------------------ Completion */
  function completeArticle(id, reason, opts) {
    opts = opts || {};
    var a = byId(id);
    if (!a || a.status === "done") return;
    if (current && current.id === id) persistProgressSnapshotOnly();
    API.markDone(id, reason).then(function (snapshot) {
      a.status = "done"; a.completed_reason = reason; a.completed_at = new Date().toISOString();
      a._snapshot = snapshot;
      if (current && current.id === id) { current.status = "done"; current.completed_reason = reason; updateDoneButton(current); refreshFooter(); }
      renderQueue();
      if (state.view === "history") renderHistory();
      if (reason === "marked_done" || opts.undo) {
        showToast("Marked done · " + truncate(a.title, 34), "Undo", function () { undoDone(id); });
      } else if (reason === "finished" && current && current.id === id) {
        showToast("Finished · added to History");
      }
    });
  }
  function persistProgressSnapshotOnly() {
    if (!current) return;
    var r = ratioNow();
    API.saveProgress(current.id, { scroll_progress: Number(r.toFixed(4)), scroll_y: Math.round(bookSpreadOn() ? bookPage : readerScroll.scrollTop), paragraph_index: paragraphNow() });
  }
  function undoDone(id) {
    var a = byId(id);
    if (!a) return;
    API.reopen(id, a._snapshot).then(function () {
      return reloadArticles();
    }).then(function () {
      var b = byId(id);
      state.suppressAutoDone = true;
      if (current && current.id === id && b) { current.status = b.status; current.completed_reason = null; updateDoneButton(current); refreshFooter(); }
      renderQueue();
      if (state.view === "history") renderHistory();
      showToast("Returned to queue");
    });
  }
  function truncate(s, n) { s = String(s || ""); return s.length > n ? s.slice(0, n - 1).trim() + "…" : s; }

  /* ------------------------------------------------------------ Summary sheet */
  var sheetLayer = $("#sheetLayer");
  var sheetReturnFocus = null;

  function openSheet(a) {
    state.sheetId = a.id;
    sheetReturnFocus = document.activeElement;
    var inProgress = a.status === "reading" && a.scroll_progress > 0;
    var summary = a.short_summary || a.preview || "A longer piece. Take a moment to decide whether now is the right time to read it.";
    var takeaways = (a.takeaways && a.takeaways.length) ? a.takeaways : [];
    $("#sheet").innerHTML =
      '<div class="sheet-grabber" aria-hidden="true"></div>' +
      '<div class="sheet-top"><span class="sheet-kicker">Long read · Summary</span>' +
        '<button class="sheet-close" type="button" data-sheet-close aria-label="Close summary"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" aria-hidden="true"><path d="M6 6l12 12M18 6 6 18"/></svg></button></div>' +
      '<h2 class="sheet-title" id="sheetTitle">' + esc(a.title) + '</h2>' +
      '<div class="sheet-meta"><span>' + esc(a.author_name) + '</span><span class="mono">@' + esc(a.author_handle) + '</span><span class="mono">' + esc(fmtDate(a.published_at)) + '</span>' +
        '<span class="mono">' + a.read_time_min + ' min</span>' +
        (inProgress ? '<span class="mono prog">' + pct(a.scroll_progress) + '% read</span>' : '') + '</div>' +
      '<p class="sheet-summary">' + esc(summary) + '</p>' +
      (takeaways.length ? '<ul class="sheet-takeaways">' + takeaways.map(function (t) { return "<li>" + esc(t) + "</li>"; }).join("") + "</ul>" : "") +
      '<div class="sheet-actions">' +
        '<button class="btn btn-primary" type="button" data-sheet-read="' + esc(a.id) + '" data-testid="sheet-continue">' + (inProgress ? "Continue to read" : "Read now") + '</button>' +
        '<button class="btn btn-quiet" type="button" data-sheet-done="' + esc(a.id) + '" data-testid="sheet-done">Mark done</button>' +
      '</div>';
    sheetLayer.hidden = false;
    document.body.classList.add("sheet-open");
    // Dual layouts: the sheet lives inside the right pane, never across the hinge.
    requestAnimationFrame(function () { sheetLayer.classList.add("is-open"); });
    setTimeout(function () { var b = $("[data-sheet-read]"); if (b) b.focus({ preventScroll: true }); }, 60);
  }

  function closeSheet(immediate) {
    if (sheetLayer.hidden) return;
    state.sheetId = null;
    document.body.classList.remove("sheet-open");
    sheetLayer.classList.remove("is-open");
    var hide = function () { sheetLayer.hidden = true; };
    if (immediate) hide(); else setTimeout(hide, 220);
    if (sheetReturnFocus && sheetReturnFocus.focus) { try { sheetReturnFocus.focus({ preventScroll: true }); } catch (e) {} }
  }

  function onArticleTap(id) {
    var a = byId(id);
    if (!a) return;
    rememberQueueScroll();
    if (isLong(a) && a.status !== "done") {
      if (isDual() && state.view === "history") { state.view = "queue"; syncScreens(); renderQueue(); }
      // Make sure the summary has its text (live list rows include short_summary).
      if (!a.short_summary && !API.isSample) {
        API.get(id).then(function (full) { openSheet(Object.assign({}, a, { short_summary: full.short_summary || full.preview })); });
      } else openSheet(a);
      return;
    }
    openReader(id);
  }

  /* ------------------------------------------------------------ History & stats */
  function startOfWeek(d) { var x = new Date(d); var day = (x.getDay() + 6) % 7; x.setHours(0, 0, 0, 0); x.setDate(x.getDate() - day); return x; }

  function renderHistory() {
    var c = counts();
    var rate = c.all ? c.done / c.all : 0;
    var done = state.articles.filter(function (a) { return a.status === "done"; })
      .sort(function (a, b) { return new Date(b.completed_at || 0) - new Date(a.completed_at || 0); });
    var minutes = done.reduce(function (n, a) { return n + (a.read_time_min || 0); }, 0);
    var remaining = state.articles.filter(function (a) { return a.status !== "done"; }).reduce(function (n, a) { return n + (a.read_time_min || 0); }, 0);

    // Weekly completions, last 8 weeks. Completions without a timestamp are not invented.
    var weeks = [];
    var thisWeek = startOfWeek(new Date());
    for (var i = 7; i >= 0; i--) { var s = new Date(thisWeek); s.setDate(s.getDate() - 7 * i); weeks.push({ start: s, n: 0 }); }
    done.forEach(function (a) {
      if (!a.completed_at) return;
      var t = new Date(a.completed_at);
      weeks.forEach(function (w, idx) {
        var end = idx < weeks.length - 1 ? weeks[idx + 1].start : new Date(w.start.getTime() + 7 * 864e5);
        if (t >= w.start && t < end) w.n++;
      });
    });
    var max = Math.max.apply(null, weeks.map(function (w) { return w.n; }).concat([1]));
    var wkFmt = new Intl.DateTimeFormat("en-CA", { month: "short", day: "numeric" });

    var html = '<div class="history-inner">' +
      '<p class="hist-kicker">History · ' + (API.isSample ? "Sample data" : "To-read bookmarks") + '</p>' +
      '<h2 class="hist-title">What you saved,<br />and what you read.</h2>' +
      '<div class="ledger">' +
        '<div class="ledger-main">' +
          '<div class="ledger-pair">' +
            '<div class="ledger-stat"><span class="n" data-testid="stat-saved">' + c.all + '</span><span class="l">Saved to read</span></div>' +
            '<div class="ledger-stat is-done"><span class="n" data-testid="stat-completed">' + c.done + '</span><span class="l">Completed</span></div>' +
            '<div class="ledger-rate"><span class="n" data-testid="stat-rate">' + Math.round(rate * 100) + '%</span><span class="l">Completion rate</span></div>' +
          '</div>' +
          '<div class="ledger-bar" aria-hidden="true"><span style="transform:scaleX(' + rate.toFixed(4) + ')"></span></div>' +
          '<p class="ledger-caption">' + c.done + ' of ' + c.all + ' saved bookmarks finished · ' + c.reading + ' in progress · ' + c.unread + ' unread</p>' +
        '</div>' +
        '<div class="mini"><span class="n" data-testid="stat-minutes">' + minutes + '<small>min</small></span><span class="l">Minutes read</span></div>' +
        '<div class="mini"><span class="n">' + remaining + '<small>min</small></span><span class="l">Still waiting in queue</span></div>' +
      '</div>' +
      '<section class="sparks" aria-label="Completed per week">' +
        '<div class="sparks-head"><h3>Sparks · completed by week</h3><span class="mono">Last 8 weeks</span></div>' +
        '<p class="sparks-note">Brushed gold for earlier weeks, seafoam teal for this week.</p>' +
        '<div class="spark-cols">' + weeks.map(function (w, idx) {
          var h = w.n ? Math.round(12 + (w.n / max) * 84) : 4;
          var cur = idx === weeks.length - 1;
          return '<div class="spark-col' + (cur ? " is-current" : "") + (w.n ? "" : " is-zero") + '" title="Week of ' + esc(wkFmt.format(w.start)) + ": " + w.n + '"><span class="spark-val">' + (w.n || "") + '</span><span class="spark-bar" style="height:' + h + 'px"></span></div>';
        }).join("") + '</div>' +
        '<div class="spark-labels">' + weeks.map(function (w, idx) { return '<span' + (idx === weeks.length - 1 ? ' class="is-current"' : "") + ">" + esc(wkFmt.format(w.start)) + "</span>"; }).join("") + "</div>" +
      '</section>' +
      '<div class="hist-section"><h3>Completed</h3><span class="mono">' + done.length + (done.length === 1 ? " piece" : " pieces") + '</span></div>' +
      (done.length ? '<ul class="hist-list" data-testid="history-list">' + done.map(function (a) {
        var when = a.completed_at ? fmtDate(a.completed_at) : "";
        var reason = a.completed_reason === "finished" ? "Read to the end" : "Marked done";
        return '<li class="hist-item" data-id="' + esc(a.id) + '"><div><p class="hist-item-title">' + esc(a.title) + '</p>' +
          '<p class="hist-item-meta">' + esc(a.author_name) + ' · <span class="mono">' + a.read_time_min + ' min</span>' + (when ? ' · <span class="mono">' + esc(when) + '</span>' : '') + ' · <span class="reason">' + reason + '</span></p></div>' +
          '<div class="hist-actions"><button class="chip-btn" type="button" data-reopen-read="' + esc(a.id) + '">Reopen</button>' +
          '<button class="chip-btn" type="button" data-return="' + esc(a.id) + '">Return to queue</button></div></li>';
      }).join("") + "</ul>" : '<p class="hist-empty">Nothing completed yet. Finish an article or tap Mark done, and it will be recorded here.</p>') +
      '</div>';
    $("#historyScroll").innerHTML = html;
  }

  function renderSanctuary() {
    var next = nextInQueue(null);
    var btn = $("#sanctuaryNext");
    if (next) {
      btn.hidden = false;
      var resume = next.status === "reading" && next.scroll_progress > 0;
      btn.textContent = resume ? "Resume reading" : "Start reading";
      btn.setAttribute("aria-label", (resume ? "Resume: " : "Start: ") + next.title);
      btn.dataset.next = next.id;
      $("#sanctuaryCopy").textContent = "Choose something from your to-read queue on the left, or pick up where you left off.";
    } else {
      btn.hidden = true;
      $("#sanctuaryCopy").textContent = state.articles.length ? "Your queue is clear. Tap Sync to check for new bookmarks." : "Tap Sync to pull your to-read bookmarks.";
    }
  }

  /* ------------------------------------------------------------ Toast */
  var toastTimer = null;
  function showToast(text, actionLabel, action) {
    var t = $("#toast");
    clearTimeout(toastTimer);
    t.innerHTML = "<span>" + esc(text) + "</span>" + (actionLabel ? '<button type="button">' + esc(actionLabel) + "</button>" : "");
    t.hidden = false;
    if (actionLabel) $("button", t).onclick = function () { hideToast(); action && action(); };
    requestAnimationFrame(function () { t.classList.add("is-visible"); });
    toastTimer = setTimeout(hideToast, actionLabel ? 5200 : 3000);
  }
  function hideToast() {
    var t = $("#toast");
    t.classList.remove("is-visible");
    setTimeout(function () { if (!t.classList.contains("is-visible")) t.hidden = true; }, 220);
  }

  /* ------------------------------------------------------------ Sync */
  var syncing = false;
  function finishReload(before, res, manual) {
    if (res && !res.mode && (res.added || 0) === 0 && (res.updated || 0) === 0 && (res.removed_from_folder || 0) === 0 && !manual) {
      return Promise.resolve(0);
    }
    return reloadArticles().then(function () {
      var fresh = state.articles.filter(function (a) { return !before[a.id]; });
      state.newIds = {};
      fresh.forEach(function (a) { state.newIds[a.id] = true; });
      renderAll();
      setTimeout(function () { state.newIds = {}; }, 1200);
      var added = fresh.length || (res && res.added) || 0;
      if (added > 0) showToast(added + (added === 1 ? " new bookmark" : " new bookmarks") + " added to your queue");
      else if (manual) showToast("Up to date · no new bookmarks");
      return added;
    });
  }

  // Webhook mode: the backend asked the sync worker to pull from X. Poll /api/health
  // every 3 s (up to 60 s) until last_synced_at moves past the pre-trigger value.
  function waitForWebhookSync(before, prevSyncedAt) {
    var deadline = Date.now() + 60000;
    function poll() {
      return new Promise(function (r) { setTimeout(r, 3000); }).then(function () {
        return API.syncStatus();
      }).then(function (cur) {
        if (cur !== undefined && cur !== null && cur !== prevSyncedAt) {
          return reloadArticles().then(function () {
            var fresh = state.articles.filter(function (a) { return !before[a.id]; });
            state.newIds = {};
            fresh.forEach(function (a) { state.newIds[a.id] = true; });
            renderAll();
            setTimeout(function () { state.newIds = {}; }, 1200);
            var n = state.articles.length;
            if (fresh.length > 0) showToast("+" + fresh.length + (fresh.length === 1 ? " new bookmark" : " new bookmarks"));
            else showToast("Synced from X · " + n + (n === 1 ? " article" : " articles"));
          });
        }
        if (Date.now() >= deadline) {
          showToast("Sync still running — refresh in a moment");
          return null;
        }
        return poll();
      });
    }
    return poll();
  }

  function doSync(manual) {
    if (syncing) return Promise.resolve();
    syncing = true;
    var btn = $("#syncBtn");
    btn.classList.add("is-syncing"); btn.disabled = true;
    var before = {};
    state.articles.forEach(function (a) { before[a.id] = true; });
    // Only an explicit Sync tap may trigger the X webhook; opening the app syncs locally.
    return API.sync({ local: !manual }).then(function (res) {
      if (res && res.mode === "webhook") {
        if (res.cooldown) {
          showToast("Sync already in progress");
          return null;
        }
        if (res.triggered) {
          showToast("Syncing from X…");
          return waitForWebhookSync(before, res.lastSyncedAt);
        }
      }
      return finishReload(before, res, manual);
    }).catch(function () {
      if (manual) showToast("Sync failed · showing saved bookmarks");
    }).then(function () {
      syncing = false;
      btn.classList.remove("is-syncing"); btn.disabled = false;
    });
  }

  /* ------------------------------------------------------------ Data */
  function reloadArticles() {
    return API.list().then(function (items) {
      // Keep snapshots for undo across reloads of the list.
      var snaps = {};
      state.articles.forEach(function (a) { if (a._snapshot) snaps[a.id] = a._snapshot; });
      state.articles = items.map(function (a) { if (snaps[a.id]) a._snapshot = snaps[a.id]; return a; });
      return state.articles;
    });
  }
  function renderAll() {
    renderQueue();
    renderSanctuary();
    if (state.view === "history") renderHistory();
    $("#sampleBadge").hidden = !API.isSample;
  }

  /* ------------------------------------------------------------ Events */
  document.addEventListener("click", function (e) {
    var t = e.target.closest("button");
    if (!t) {
      if (e.target.id === "sheetBackdrop") closeSheet();
      return;
    }
    if (t.dataset.open) {
      if (state.readerOpen && t.closest && t.closest(".reader-nav, .reader-end, .toc")) {
        openReader(t.dataset.open, { keepSpread: true });
      } else onArticleTap(t.dataset.open);
      return;
    }
    if (t.dataset.pin) { var pa = byId(t.dataset.pin); API.setQueue(t.dataset.pin, { pinned: !(pa && pa.pinned) }).then(reloadArticles).then(renderAll); return; }
    if (t.dataset.snooze) { var until = new Date(Date.now() + 864e5).toISOString(); API.setQueue(t.dataset.snooze, { snoozed_until: until }).then(reloadArticles).then(renderAll); return; }
    if (t.dataset.dismiss) { API.setQueue(t.dataset.dismiss, { dismissed: true }).then(reloadArticles).then(function () { closeReader(); renderAll(); }); return; }
    if (t.dataset.readLink) { API.importUrl(t.dataset.readLink).then(function (art) { return reloadArticles().then(function () { openReader(art.id); }); }).catch(function () { showToast("Could not fetch that article"); }); return; }
    if (t.dataset.toc != null) { var h = $$("#prose h2")[Number(t.dataset.toc)]; if (h) h.scrollIntoView({ block: "start" }); return; }
    if (t.dataset.sheetRead) { openReader(t.dataset.sheetRead); return; }
    if (t.dataset.sheetDone) { var sid = t.dataset.sheetDone; closeSheet(); completeArticle(sid, "marked_done", { undo: true }); return; }
    if (t.hasAttribute("data-sheet-close")) { closeSheet(); return; }
    if (t.dataset.next) { openReader(t.dataset.next); return; }
    if (t.dataset.finish) { completeArticle(t.dataset.finish, "marked_done", { undo: true }); return; }
    if (t.dataset.reopen || t.dataset.return) { undoDone(t.dataset.reopen || t.dataset.return); return; }
    if (t.dataset.reopenRead) { state.view = "queue"; openReader(t.dataset.reopenRead); return; }
    if (t.dataset.view) {
      state.view = t.dataset.view;
      if (state.view === "queue" && !isDual()) state.readerOpen = false;
      savePrefs(); syncScreens(); renderAll();
      if (state.view === "history") $("#historyScroll").scrollTop = 0;
      return;
    }
    if (t.dataset.filter) { state.filter = t.dataset.filter; savePrefs(); renderQueue(); return; }
  });

  $("#queueScroll").addEventListener("scroll", function () {
    if (!state.readerOpen && !queueScrollLocked) queueScrollTop = $("#queueScroll").scrollTop;
  }, { passive: true });
  $("#queueScroll").addEventListener("pointerdown", rememberQueueScroll, true);
  $("#syncBtn").addEventListener("click", function () { doSync(true); });
  $("#sortBtn").addEventListener("click", function () { state.order = state.order === "asc" ? "desc" : "asc"; savePrefs(); renderQueue(); });
  $("#backBtn").addEventListener("click", requestCloseReader);
  $("#historyBack").addEventListener("click", function () { state.view = "queue"; savePrefs(); syncScreens(); renderQueue(); });
  $("#markDoneBtn").addEventListener("click", function () {
    if (!current) return;
    if (current.status === "done") { undoDone(current.id); return; }
    completeArticle(current.id, "marked_done", { undo: true });
  });
  $("#focusBtn").addEventListener("click", function () { setFocus(!state.focus); });
  $("#fontDown").addEventListener("click", function () { changeFont(-1); });
  $("#fontUp").addEventListener("click", function () { changeFont(1); });
  function changeFont(d) {
    var next = Math.max(0, Math.min(FONT_STEPS.length - 1, state.fontIdx + d));
    if (next === state.fontIdx) return;
    var r = ratioNow();
    state.fontIdx = next; applyFont(); savePrefs();
    requestAnimationFrame(function () {
      restoring = true;
      if (bookSpreadOn()) { bookPage = Math.round(r * maxScroll()); applyBookPage(); }
      else readerScroll.scrollTop = Math.round(r * maxScroll());
      setTimeout(function () { restoring = false; }, 50);
    });
  }

  document.addEventListener("keydown", function (e) {
    if (e.key === "Escape") {
      if (!sheetLayer.hidden) { closeSheet(); return; }
      if (state.focus && focusAvailable()) { setFocus(false); return; }
      if (state.readerOpen) { requestCloseReader(); return; }
    }
    if ((e.key === "f" || e.key === "F") && !e.metaKey && !e.ctrlKey && !e.altKey && !e.repeat) {
      var t = e.target;
      if (t && (t.isContentEditable || /^(input|textarea|select)$/i.test(t.tagName))) return;
      if (!sheetLayer.hidden || !focusAvailable()) return;
      e.preventDefault();
      setFocus(!state.focus);
      return;
    }
    if (!sheetLayer.hidden && e.key === "Tab") {
      var f = $$("button", $("#sheet"));
      if (!f.length) return;
      var first = f[0], last = f[f.length - 1];
      if (e.shiftKey && document.activeElement === first) { e.preventDefault(); last.focus(); }
      else if (!e.shiftKey && document.activeElement === last) { e.preventDefault(); first.focus(); }
    }
  });

  window.addEventListener("resize", onViewportSignal);
  window.addEventListener("orientationchange", onViewportSignal);
  if (window.visualViewport) {
    window.visualViewport.addEventListener("resize", onViewportSignal);
  }
  if (window.matchMedia) {
    [
      "(horizontal-viewport-segments: 2)",
      "(vertical-viewport-segments: 2)",
      "(min-width: 720px) and (min-aspect-ratio: 11/10)",
      "(min-width: 960px)",
      "(orientation: landscape)"
    ].forEach(function (q) {
      var mq = window.matchMedia(q);
      if (mq.addEventListener) mq.addEventListener("change", onViewportSignal);
      else if (mq.addListener) mq.addListener(onViewportSignal);
    });
  }
  if (window.ResizeObserver) {
    var layoutRo = new ResizeObserver(function () { onViewportSignal(); });
    layoutRo.observe(document.documentElement);
  }
  if (window.viewport && window.viewport.addEventListener) {
    window.viewport.addEventListener("resize", onViewportSignal);
  }

  function flush() { if (current && readerVisible()) persistProgress(true); }
  window.addEventListener("pagehide", flush);
  document.addEventListener("visibilitychange", function () { if (document.visibilityState === "hidden") flush(); });

  /* ------------------------------------------------------------ Boot */
  try { history.replaceState({ folio: "root" }, ""); } catch (e) {}
  window.addEventListener("popstate", function () {
    if (ignorePop) { ignorePop = false; return; }
    if (!sheetLayer.hidden) { closeSheet(); return; }
    if (state.readerOpen) closeReader({ fromPop: true });
  });
  detectLayout();
  applyFont();
  applyFocus();

  API.init().then(function () {
    return reloadArticles();
  }).then(function () {
    // Restore where Andy left off.
    state.view = prefs.view === "history" ? "history" : "queue";
    renderAll();
    syncScreens();
    if (prefs.readerOpen && prefs.openId && byId(prefs.openId)) {
      return openReader(prefs.openId, { silent: true, keepHistory: true });
    }
  }).then(function () {
    // Refresh on open: pull new bookmarks quietly. In sample mode the first
    // sync only records the time; fresh samples arrive when Sync is tapped.
    // Live mode refreshes quietly on open. Sample mode waits for a manual Sync
    // so the two fresh sample bookmarks arrive when the button is tapped.
    if (!API.isSample) {
      API.syncStatus().then(function () { renderQueue(); });
      API.flushPending && API.flushPending();
      API.prefetchUnread && API.prefetchUnread(state.articles);
      handleShareTarget();
    }
    document.body.dataset.ready = "true";
  }).catch(function (err) {
    document.body.dataset.ready = "true";
    showToast(err && err.cancelled ? "API token required" : "Could not load Folio");
  });

  function handleShareTarget() {
    var params = new URLSearchParams(location.search);
    var url = params.get("url") || params.get("text") || "";
    var m = url.match(/https?:\/\/\S+/);
    if (!m || !API.importUrl) return;
    API.importUrl(m[0]).then(function (art) {
      return reloadArticles().then(function () { openReader(art.id); });
    }).catch(function () { showToast("Could not add that link"); });
  }

  function toggleSearch(on) {
    var row = $("#searchRow");
    if (!row) return;
    row.hidden = !on;
    if (on) $("#searchInput").focus();
    else { state.query = ""; $("#searchInput").value = ""; renderQueue(); }
  }
  $("#queueSearchBtn") && $("#queueSearchBtn").addEventListener("click", function () { toggleSearch($("#searchRow").hidden); });
  $("#searchBtn") && $("#searchBtn").addEventListener("click", function () { toggleSearch($("#searchRow").hidden); });
  $("#searchClose") && $("#searchClose").addEventListener("click", function () { toggleSearch(false); });
  $("#searchInput") && $("#searchInput").addEventListener("input", function () {
    state.query = $("#searchInput").value;
    renderQueue();
    if (state.query && current) jumpToMatch(state.query);
  });
  function jumpToMatch(q) {
    var nodes = $$("[data-idx]", $("#prose"));
    q = q.toLowerCase();
    for (var i = 0; i < nodes.length; i++) {
      if ((nodes[i].textContent || "").toLowerCase().indexOf(q) !== -1) {
        nodes[i].scrollIntoView({ block: "center" });
        nodes[i].classList.add("is-match");
        break;
      }
    }
  }

  $("#tocBtn") && $("#tocBtn").addEventListener("click", function () {
    var nav = $("#tocNav");
    if (nav) nav.hidden = !nav.hidden;
  });
  var THEMES = ["night", "sepia", "daylight"];
  function applyTheme() {
    var theme = prefs.theme || "night";
    document.body.dataset.theme = theme;
  }
  $("#themeBtn") && $("#themeBtn").addEventListener("click", function () {
    var cur = prefs.theme || "night";
    prefs.theme = THEMES[(THEMES.indexOf(cur) + 1) % THEMES.length];
    savePrefs();
    applyTheme();
  });
  applyTheme();

  function detectBookMode() {
    applyHingeMetrics();
    var w = window.innerWidth, h = window.innerHeight || 1;
    var segs = viewportSegments();
    var side = !!state.foldSide, stacked = false;
    if (segs && segs.length >= 2) {
      stacked = Math.abs(segs[0].left - segs[1].left) < 8 && segs[0].top !== segs[1].top;
    } else if (window.matchMedia) {
      stacked = window.matchMedia("(vertical-viewport-segments: 2)").matches;
    }
    if (!stacked && w >= 430 && w <= 500 && h >= 640 && h <= 720) stacked = false;
    var spread = side && state.readerOpen && !state.revealList;
    document.body.dataset.book = spread ? "spread" : (stacked ? "stacked" : "off");
    document.body.classList.toggle("book-spread", spread);
    document.body.classList.toggle("book-stacked", stacked);
    applyFocus();
    applyBookPage();
  }
  detectBookMode();

  var bookStartX = 0;
  readerScroll.addEventListener("touchstart", function (e) { bookStartX = e.changedTouches[0].clientX; }, { passive: true });
  readerScroll.addEventListener("touchend", function (e) {
    if (document.body.dataset.book !== "spread") return;
    var dx = e.changedTouches[0].clientX - bookStartX;
    if (Math.abs(dx) < 40) return;
    turnBookPage(dx < 0 ? 1 : -1);
  }, { passive: true });

  if ("serviceWorker" in navigator && (location.protocol === "https:" || location.hostname === "localhost" || location.hostname === "127.0.0.1")) {
    window.addEventListener("load", function () { navigator.serviceWorker.register("sw.js").catch(function () {}); });
  }
})();
