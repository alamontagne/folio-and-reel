/* ==========================================================================
   Reel — Quiet X Video
   Queue, zero-chrome cinema player with tap-to-reveal HUD, timestamp resume,
   Save to Plex, and History & Stats.
   ========================================================================== */
(function () {
  "use strict";

  var api = window.ReelAPI;
  var $ = function (s, r) { return (r || document).querySelector(s); };
  var $$ = function (s, r) { return Array.prototype.slice.call((r || document).querySelectorAll(s)); };

  var HUD_IDLE_MS = 4000;
  var FINISH_AT = 0.95;

  var state = {
    layout: "single",
    view: "queue",        // queue | history
    screen: "queue",      // single-screen: queue | player | history
    filter: "queue",
    order: "desc",
    videos: [],
    openId: null,
    playerOpen: false,
    newIds: {},
    hudVisible: false,
    resumeShownFor: null
  };

  var video = $("#video");
  var player = $("#player");

  /* ------------------------------------------------------------ Helpers */
  function esc(s) {
    return String(s == null ? "" : s).replace(/[&<>"']/g, function (c) {
      return { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c];
    });
  }
  function fmt(sec) {
    sec = Math.max(0, Math.floor(sec || 0));
    var h = Math.floor(sec / 3600), m = Math.floor((sec % 3600) / 60), s = sec % 60;
    var mm = h ? String(m).padStart(2, "0") : String(m);
    return (h ? h + ":" : "") + mm + ":" + String(s).padStart(2, "0");
  }
  function fmtDate(iso) {
    var d = new Date(iso);
    if (isNaN(d)) return "";
    return new Intl.DateTimeFormat("en-US", { month: "short", day: "numeric" }).format(d);
  }
  function byId(id) { return state.videos.filter(function (v) { return v.id === id; })[0] || null; }
  function isDual() { return state.layout !== "single"; }
  function durationOf(v) {
    if (video && isFinite(video.duration) && video.duration > 0 && state.openId === v.id) return video.duration;
    return v.duration_sec || 0;
  }

  var ICON_CHECK = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="m5 12.5 4.5 4.5L19 7.5"/></svg>';
  var ICON_PLAY = '<svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><path d="M8 5.5v13l10.5-6.5z"/></svg>';

  function plexBadge(v) {
    if (v.plex_status === "saved") return '<span class="plex-badge" data-testid="plex-badge">' + ICON_CHECK + 'In Plex</span>';
    if (v.plex_status === "queued" || v.plex_status === "downloading") return '<span class="plex-badge is-pending">Saving to Plex</span>';
    return "";
  }

  /* ------------------------------------------------------------ Layout */
  function detectLayout() {
    var w = window.innerWidth;
    var h = window.innerHeight || 1;
    // Two-pane master/detail: wide screens (>=960), or unfolded-Duo landscape
    // (>=720 wide and wider than tall by at least 11:10). Real unfolded Duo
    // reports ~720-900 CSS px, narrower than the old 1080 threshold.
    var twoPane = w >= 960 || (w >= 720 && (w / h) >= 11 / 10);
    state.layout = !twoPane ? "single" : (w >= 1220 ? "desktop" : "duo");
    document.body.dataset.layout = state.layout;
  }

  function syncScreens() {
    var body = document.body;
    var history = $("#history");
    if (isDual()) {
      body.dataset.screen = "dual";
      var showHistory = state.view === "history";
      history.hidden = !showHistory;
      var showPlayer = !showHistory && state.playerOpen && !!byId(state.openId);
      player.hidden = !showPlayer;
      body.dataset.right = showHistory ? "history" : (showPlayer ? "player" : "empty");
    } else {
      history.hidden = state.view !== "history";
      if (state.view === "history") {
        body.dataset.screen = "history";
        player.hidden = true;
      } else if (state.playerOpen && byId(state.openId)) {
        body.dataset.screen = "player";
        player.hidden = false;
      } else {
        body.dataset.screen = "queue";
        player.hidden = true;
      }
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
    if (!active.offsetHeight) return; // rail retracted (playback) — reposition when it returns
    ind.style.height = active.offsetHeight + "px";
    ind.style.transform = "translateY(" + active.offsetTop + "px)";
  }

  /* ------------------------------------------------------------ Queue */
  function counts() {
    var c = { all: state.videos.length, open: 0, watching: 0, watched: 0, plex: 0 };
    state.videos.forEach(function (v) {
      if (v.status === "watched") c.watched++;
      else { c.open++; if (v.status === "in_progress") c.watching++; }
      if (v.plex_status === "saved") c.plex++;
    });
    return c;
  }

  function sorted(list) {
    return list.slice().sort(function (a, b) {
      var d = new Date(a.published_at) - new Date(b.published_at);
      return state.order === "desc" ? -d : d;
    });
  }

  function renderQueue() {
    var c = counts();
    $("#openCount").textContent = String(c.open);
    $("#openCountLabel").textContent = c.open === 1 ? "video to watch" : "videos to watch";
    $('[data-count="open"]').textContent = String(c.open);
    $('[data-count="watching"]').textContent = String(c.watching);
    $('[data-count="watched"]').textContent = String(c.watched);
    $$(".filter").forEach(function (f) { f.setAttribute("aria-selected", f.dataset.filter === state.filter ? "true" : "false"); });

    var q = (state.query || "").trim().toLowerCase();
    var list = state.videos.filter(function (v) {
      if (state.filter === "queue") return v.status !== "watched";
      if (state.filter === "watching") return v.status === "in_progress";
      return v.status === "watched";
    });
    if (state.duration === "short") list = list.filter(function (v) { return (v.duration_sec || 0) < 120; });
    if (state.duration === "half") list = list.filter(function (v) { return v.status === "in_progress" && (v.progress || 0) >= 0.4 && (v.progress || 0) < 0.95; });
    if (state.duration === "plex") list = list.filter(function (v) { return v.plex_status === "saved"; });
    if (q) list = list.filter(function (v) { return [v.title, v.text, v.author_name, v.author_handle].join(" ").toLowerCase().indexOf(q) !== -1; });
    list = sorted(list);

    var html = list.map(function (v) {
      var dur = v.duration_sec || 0;
      var watched = v.status === "watched";
      var watching = v.status === "in_progress" && v.current_time_sec > 0;
      var prog = watched ? 1 : (dur > 0 ? Math.min(1, v.current_time_sec / dur) : v.progress || 0);
      var stateLabel;
      if (watched) stateLabel = '<span class="row-state is-watched">' + ICON_CHECK + 'Watched</span>';
      else if (watching) stateLabel = '<span class="row-state is-watching">' + Math.round(prog * 100) + '%</span>';
      else stateLabel = '<span class="row-state">Unwatched</span>';
      var foot = watching
        ? '<span class="row-time">' + fmt(v.current_time_sec) + ' / ' + fmt(dur) + ' · Resume</span>'
        : "";
      return '<li class="row' + (watched ? " is-watched" : "") + (v.id === state.openId && state.playerOpen ? " is-current" : "") + (state.newIds[v.id] ? " is-new" : "") + '" data-id="' + esc(v.id) + '">' +
        '<button class="row-btn" type="button" data-open="' + esc(v.id) + '" aria-label="' + esc(v.title) + ', ' + fmt(dur) + '">' +
          '<span class="thumb">' +
            '<img src="' + esc((api.mediaUrl && api.mediaUrl(v.thumbnail_url)) || v.thumbnail_url || "") + '" width="148" height="83" alt="" loading="lazy" decoding="async" onerror="this.style.visibility=\'hidden\'" />' +
            '<span class="thumb-play">' + ICON_PLAY + '</span>' +
            '<span class="thumb-dur mono">' + fmt(dur) + '</span>' +
          '</span>' +
          '<span class="row-body">' +
            '<span class="row-meta"><span class="row-author"><b>' + esc(v.author_name) + '</b> <span class="handle">@' + esc(v.author_handle) + '</span></span><span class="row-date">' + esc(fmtDate(v.published_at)) + '</span></span>' +
            '<span class="row-title">' + esc(v.title) + '</span>' +
            '<span class="row-foot">' + foot + plexBadge(v) + stateLabel + '</span>' +
            (prog > 0 ? '<span class="row-track"><span class="row-fill" style="transform:scaleX(' + prog.toFixed(4) + ')"></span></span>' : "") +
          '</span>' +
        '</button></li>';
    }).join("");
    $("#queueList").innerHTML = html;

    var empty = $("#queueEmpty");
    if (!list.length) {
      empty.hidden = false;
      var msg = state.filter === "watching" ? ["Nothing in progress.", "Videos you pause partway through wait here."]
        : state.filter === "watched" ? ["Nothing watched yet.", "Finished videos collect here and in History."]
        : ["Your queue is clear.", "Tap Sync to check the “to-watch” folder for new videos."];
      empty.innerHTML = "<h3>" + msg[0] + "</h3><p>" + msg[1] + "</p>";
    } else empty.hidden = true;
  }

  function renderSyncTime() {
    var t = api.lastSyncAt;
    $("#syncTime").textContent = t ? "Synced " + new Intl.DateTimeFormat("en-US", { hour: "numeric", minute: "2-digit" }).format(new Date(t)) : "Not synced yet";
  }

  /* ------------------------------------------------------------ History */
  function weekBuckets() {
    var now = new Date();
    var start = new Date(now.getFullYear(), now.getMonth(), now.getDate());
    var dow = (start.getDay() + 6) % 7; // Monday = 0
    start.setDate(start.getDate() - dow);
    var weeks = [];
    for (var i = 7; i >= 0; i--) {
      var s = new Date(start); s.setDate(s.getDate() - 7 * i);
      var e = new Date(s); e.setDate(e.getDate() + 7);
      weeks.push({ start: s, end: e, count: 0 });
    }
    state.videos.forEach(function (v) {
      if (v.status !== "watched" || !v.completed_at) return;
      var d = new Date(v.completed_at);
      weeks.forEach(function (w) { if (d >= w.start && d < w.end) w.count++; });
    });
    return weeks;
  }

  function renderHistory() {
    var c = counts();
    var rate = c.all ? Math.round((c.watched / c.all) * 100) : 0;
    var watchedSec = 0;
    state.videos.forEach(function (v) {
      if (v.status === "watched" && v.completed_reason === "finished") watchedSec += v.duration_sec || 0;
      else watchedSec += Math.min(v.max_time_sec || 0, v.duration_sec || Infinity);
    });
    var minutes = Math.round(watchedSec / 60);
    var weeks = weekBuckets();
    var max = Math.max.apply(null, weeks.map(function (w) { return w.count; }).concat([1]));
    var totalWeeks = weeks.reduce(function (n, w) { return n + w.count; }, 0);

    var cols = weeks.map(function (w, i) {
      var h = w.count ? Math.max(8, Math.round((w.count / max) * 96)) : 4;
      var cur = i === weeks.length - 1;
      var mix = Math.round((i / (weeks.length - 1)) * 100);
      return '<div class="spark-col' + (cur ? " is-current" : "") + (w.count ? "" : " is-zero") + '" style="--mix:' + mix + '%"><span class="spark-val">' + (w.count || "") + '</span><span class="spark-bar" style="height:' + h + 'px"></span></div>';
    }).join("");
    var labels = weeks.map(function (w, i) {
      var cur = i === weeks.length - 1;
      return '<span class="' + (cur ? "is-current" : "") + '">' + (cur ? "Now" : fmtDate(w.start.toISOString())) + '</span>';
    }).join("");

    var watchedList = state.videos.filter(function (v) { return v.status === "watched"; })
      .sort(function (a, b) { return new Date(b.completed_at || 0) - new Date(a.completed_at || 0); });

    var items = watchedList.map(function (v) {
      var reason = v.completed_reason === "finished" ? "Finished" : "Marked watched";
      return '<li class="hist-item" data-id="' + esc(v.id) + '">' +
        '<span class="hist-thumb"><img src="' + esc(v.thumbnail_url || "") + '" width="96" height="54" alt="" loading="lazy" /></span>' +
        '<div><p class="hist-item-title">' + esc(v.title) + '</p>' +
        '<p class="hist-item-meta"><span>' + esc(v.author_name) + '</span><span class="mono">@' + esc(v.author_handle) + '</span><span class="mono">' + (v.completed_at ? esc(fmtDate(v.completed_at)) : "") + '</span><span class="reason">' + reason + '</span>' + plexBadge(v) + '</p></div>' +
        '<div class="hist-actions"><button class="chip-btn" type="button" data-reopen="' + esc(v.id) + '" data-play="1">Reopen</button><button class="chip-btn" type="button" data-reopen="' + esc(v.id) + '">Return to queue</button></div>' +
        '</li>';
    }).join("");

    $("#historyScroll").innerHTML = '<div class="history-inner">' +
      '<p class="hist-kicker">To-watch · History</p>' +
      '<h2 class="hist-title">What you’ve watched</h2>' +
      '<div class="ledger">' +
        '<div class="ledger-main"><div class="ledger-pair">' +
          '<div class="ledger-stat"><span class="n" data-testid="stat-saved">' + c.all + '</span><span class="l">Saved to watch</span></div>' +
          '<div class="ledger-stat is-done"><span class="n" data-testid="stat-watched">' + c.watched + '</span><span class="l">Watched</span></div>' +
          '<div class="ledger-rate"><span class="n" data-testid="stat-rate">' + rate + '%</span><span class="l">Completion rate</span></div>' +
        '</div>' +
        '<div class="ledger-bar" aria-hidden="true"><span style="transform:scaleX(' + (rate / 100).toFixed(4) + ')"></span></div>' +
        '<p class="ledger-caption">' + c.open + ' still waiting · ' + c.watching + ' in progress</p></div>' +
        '<div class="mini"><span class="n" data-testid="stat-minutes">' + minutes + '<small>min</small></span><span class="l">Minutes watched</span></div>' +
        '<div class="mini is-plex"><span class="n" data-testid="stat-plex">' + c.plex + '</span><span class="l">Saved to Plex · X Videos</span></div>' +
      '</div>' +
      '<section class="sparks" aria-label="Weekly watches">' +
        '<div class="sparks-head"><h3>Weekly watches</h3><span class="mono">' + totalWeeks + ' in 8 weeks</span></div>' +
        '<p class="sparks-note">Videos finished or marked watched, by week.</p>' +
        '<div class="spark-cols">' + cols + '</div><div class="spark-labels">' + labels + '</div>' +
      '</section>' +
      '<div class="hist-section"><h3>Watched history</h3><span class="mono">' + watchedList.length + '</ videos</span></div>' +
      (items ? '<ol class="hist-list">' + items + '</ol>' : '<p class="hist-empty">Nothing watched yet. Finish a video or tap Mark watched and it will appear here.</p>') +
      '</div>';
  }

  function renderSanctuary() {
    var resume = state.videos.filter(function (v) { return v.status === "in_progress" && v.current_time_sec > 0; })
      .sort(function (a, b) { return new Date(b.published_at) - new Date(a.published_at); })[0];
    var btn = $("#sanctuaryNext");
    if (resume) {
      btn.hidden = false;
      btn.textContent = "Continue “" + (resume.title.length > 34 ? resume.title.slice(0, 32).trim() + "…" : resume.title) + "” at " + fmt(resume.current_time_sec);
      btn.dataset.open = resume.id;
      $("#sanctuaryCopy").textContent = "Pick up where you left off, or choose another video.";
    } else {
      btn.hidden = true;
      $("#sanctuaryCopy").textContent = "Choose a video from your to-watch queue.";
    }
  }

  function renderAll() {
    renderQueue();
    renderSyncTime();
    renderHistory();
    renderSanctuary();
    syncScreens();
  }

  /* ------------------------------------------------------------ Toast */
  var toastTimer = null;
  function toast(msg, actionLabel, action) {
    var t = $("#toast");
    clearTimeout(toastTimer);
    t.innerHTML = "<span>" + esc(msg) + "</span>" + (actionLabel ? '<button type="button">' + esc(actionLabel) + "</button>" : "");
    t.hidden = false;
    requestAnimationFrame(function () { t.classList.add("is-visible"); });
    if (actionLabel) {
      $("button", t).addEventListener("click", function () { hideToast(); if (action) action(); });
    }
    toastTimer = setTimeout(hideToast, actionLabel ? 5200 : 3200);
  }
  function hideToast() {
    var t = $("#toast");
    t.classList.remove("is-visible");
    setTimeout(function () { if (!t.classList.contains("is-visible")) t.hidden = true; }, 220);
  }

  /* ------------------------------------------------------------ Session */
  function saveSession() {
    api.setSession({ openId: state.openId, playerOpen: state.playerOpen, view: state.view, filter: state.filter, order: state.order });
  }

  /* ------------------------------------------------------------ HUD */
  var hudTimer = null;
  function setHud(visible) {
    state.hudVisible = !!visible;
    player.dataset.hud = visible ? "visible" : "hidden";
    if (visible) requestAnimationFrame(moveDockIndicator);
    $("#hud").setAttribute("aria-hidden", visible ? "false" : "true");
    $$("#hud button, #hud .timeline").forEach(function (el) { el.tabIndex = visible ? 0 : -1; });
    clearTimeout(hudTimer);
    if (visible && !video.paused && !video.ended) {
      hudTimer = setTimeout(function () { if (!scrubbing) setHud(false); }, HUD_IDLE_MS);
    }
  }
  function bumpHud() {
    if (state.hudVisible) setHud(true);
  }

  /* ------------------------------------------------------------ Player */
  var pendingSeek = null;
  var lastSaved = 0;
  var remoteTimer = null;
  var autoCompletedFor = null;
  var loadToken = 0;

  function currentVideo() { return byId(state.openId); }

  function updateTimeUI() {
    var v = currentVideo();
    if (!v) return;
    var dur = isFinite(video.duration) && video.duration > 0 ? video.duration : (v.duration_sec || 0);
    var t = video.currentTime || 0;
    var p = dur > 0 ? Math.min(1, t / dur) : 0;
    $("#hudTime").textContent = fmt(t) + " / " + fmt(dur);
    $("#timeNow").textContent = fmt(t);
    $("#timeLeft").textContent = "−" + fmt(Math.max(0, dur - t));
    $("#timelineFill").style.transform = "scaleX(" + p.toFixed(4) + ")";
    $("#timelineKnob").style.left = (p * 100).toFixed(3) + "%";
    $("#timeline").setAttribute("aria-valuenow", String(Math.round(p * 100)));
    $("#timeline").setAttribute("aria-valuetext", fmt(t) + " of " + fmt(dur));
  }

  function updatePlayUI() {
    var paused = video.paused || video.ended;
    player.dataset.state = video.ended ? "ended" : (paused ? "paused" : "playing");
    $("#playLabel").textContent = paused ? "Play" : "Pause";
    $("#playBtn").setAttribute("aria-label", paused ? "Play" : "Pause");
  }

  function updatePlexUI() {
    var v = currentVideo();
    if (!v) return;
    var st = v.plex_status || "none";
    var btn = $("#plexBtn");
    btn.dataset.plex = st;
    $("#plexLabel").textContent = st === "saved" ? "In Plex" : (st === "queued" || st === "downloading" ? "Saving max quality…" : (st === "failed" ? "Retry Plex save" : "Save to Plex"));
    btn.setAttribute("aria-label", st === "saved" ? "Saved to Plex, X Videos" : "Save to Plex, X Videos, max quality");
  }

  function updateWatchedUI() {
    var v = currentVideo();
    if (!v) return;
    var w = v.status === "watched";
    $("#watchedLabel").textContent = w ? "Watched" : "Mark watched";
    $("#watchedBtn").setAttribute("aria-pressed", w ? "true" : "false");
  }

  function persistPosition(force) {
    var v = currentVideo();
    if (!v || !state.playerOpen) return;
    if (video.getAttribute("src") && v.video_url && video.getAttribute("src") !== v.video_url && !(state.offlineSrc && video.getAttribute("src") === state.offlineSrc)) return;
    if (pendingSeek != null) return;
    var dur = isFinite(video.duration) && video.duration > 0 ? video.duration : (v.duration_sec || 0);
    var t = video.currentTime || 0;
    if (!force && Math.abs(t - lastSaved) < 0.25) return;
    lastSaved = t;
    if (v.status === "watched" && t === 0) return;
    api.saveProgress(v.id, { current_time_sec: t, duration_sec: dur }, { localOnly: true });
    v.current_time_sec = t;
    if (dur > 0) v.progress = t / dur;
    v.max_time_sec = Math.max(v.max_time_sec || 0, t);
    if (v.status === "unread" && t > 0) v.status = "in_progress";
    clearTimeout(remoteTimer);
    remoteTimer = setTimeout(function () {
      api.saveProgress(v.id, { current_time_sec: video.currentTime || t, duration_sec: dur });
    }, 900);
  }

  function showResumePill(t) {
    var pill = $("#resumePill");
    pill.textContent = "Resumed at " + fmt(t);
    pill.hidden = false;
    requestAnimationFrame(function () { pill.classList.add("is-visible"); });
    clearTimeout(showResumePill.timer);
    showResumePill.timer = setTimeout(function () {
      pill.classList.remove("is-visible");
      setTimeout(function () { pill.hidden = true; }, 260);
    }, 3200);
  }

  function hideEndCard() { $("#endCard").hidden = true; }

  function nextInQueue(afterId) {
    var open = sorted(state.videos.filter(function (v) { return v.status !== "watched" && v.id !== afterId; }));
    return open[0] || null;
  }

  function showEndCard() {
    var v = currentVideo();
    if (!v) return;
    $("#endTitle").textContent = v.title;
    var next = nextInQueue(v.id);
    var nb = $("#nextBtn");
    nb.hidden = !next;
    if (next) nb.dataset.open = next.id;
    $("#endCard").hidden = false;
    setHud(false);
  }

  function completeIfFinished() {
    var v = currentVideo();
    if (!v) return;
    var dur = isFinite(video.duration) && video.duration > 0 ? video.duration : 0;
    if (!dur) return;
    var p = (video.currentTime || 0) / dur;
    if ((p >= FINISH_AT || video.ended) && v.status !== "watched" && autoCompletedFor !== v.id + "@" + dur) {
      autoCompletedFor = v.id + "@" + dur;
      persistPosition(true);
      api.markWatched(v.id, "finished").then(function () {
        return refresh();
      }).then(function () {
        updateWatchedUI();
        if (video.ended) showEndCard();
      });
    } else if (video.ended && v.status === "watched") {
      showEndCard();
    }
  }

  function tryPlay() {
    var pr = video.play();
    if (pr && pr.catch) pr.catch(function (err) {
      // Sound blocked without a user gesture: keep the picture moving muted and offer sound.
        if (err && err.name === "NotAllowedError" && !video.muted) {
        video.muted = true;
        var unmute = $("#unmuteBtn");
        if (unmute) unmute.hidden = false;
        var p2 = video.play();
        if (p2 && p2.catch) p2.catch(function () { setHud(true); updatePlayUI(); });
        return;
      }
      setHud(true); updatePlayUI();
    });
  }
  // Called synchronously inside a tap so iPadOS Safari keeps the user gesture for playback with sound.
  function playFromGesture() {
    video.muted = false;
    if (video.error) { retryVideo(); return; }
    tryPlay();
  }

  /* Playback errors: say so instead of sitting on a still poster. */
  var playerError = $("#playerError");
  function showPlayerError(msg) {
    var v = currentVideo();
    $("#playerErrorCopy").textContent = msg || "The video source didn’t respond. Check the connection and try again, or open the post on X.";
    var link = $("#playerOpenX");
    if (v && v.source_url) { link.href = v.source_url; link.hidden = false; } else { link.hidden = true; }
    playerError.hidden = false;
    setHud(true);
  }
  function hidePlayerError() { playerError.hidden = true; }
  function retryVideo() {
    var v = currentVideo();
    if (!v) return;
    hidePlayerError();
    var src = v.video_url || "";
    video.removeAttribute("src");
    video.load();
    video.setAttribute("src", src);
    video.load();
    video.muted = false;
    tryPlay();
  }
  video.addEventListener("error", function () {
    if (!state.playerOpen || !video.getAttribute("src")) return;
    var code = video.error ? video.error.code : 0;
    showPlayerError(code === 4 ? "This video isn’t available from X right now (the source was refused or removed)." : null);
  });
  video.addEventListener("playing", hidePlayerError);
  video.addEventListener("loadeddata", hidePlayerError);

  function openVideo(id, opts) {
    opts = opts || {};
    var v = byId(id);
    if (!v) return;
    if (state.playerOpen && state.openId && state.openId !== id) persistPosition(true);
    state.openId = id;
    state.playerOpen = true;
    state.view = "queue";
    hideEndCard();
    hidePlayerError();
    var token = ++loadToken;
    pendingSeek = null;
    lastSaved = 0;
    $("#hudTitle").textContent = v.title;
    $("#hudHandle").textContent = "@" + v.author_handle;
    $("#hudDate").textContent = fmtDate(v.published_at);
    video.poster = v.thumbnail_url || "";
    var src = v.video_url || "";
    if (video.getAttribute("src") !== src) {
      video.setAttribute("src", src);
      video.load();
    }
    var resumeAt = (v.status !== "watched" && v.current_time_sec > 0.5) ? v.current_time_sec : 0;
    if (v.status === "watched") resumeAt = 0;

    function onReady() {
      if (token !== loadToken) return;
      var dur = video.duration;
      if (resumeAt > 0 && isFinite(dur) && resumeAt < dur * FINISH_AT) {
        pendingSeek = resumeAt;
        try { video.currentTime = resumeAt; } catch (e) {}
        if (opts.showResume !== false) showResumePill(resumeAt);
      } else {
        pendingSeek = null;
      }
      updateTimeUI();
      if (opts.autoplay !== false) tryPlay();
      else { video.pause(); updatePlayUI(); }
    }
    if (video.readyState >= 1 && video.getAttribute("src") === src) onReady();
    else video.addEventListener("loadedmetadata", onReady, { once: true });

    setHud(!!opts.hud);
    updatePlexUI();
    updateWatchedUI();
    updatePlayUI();
    saveSession();
    renderAll();
  }

  function closePlayer() {
    persistPosition(true);
    video.pause();
    video.removeAttribute("src");
    video.load();
    state.playerOpen = false;
    setHud(false);
    hideEndCard();
    saveSession();
    syncScreens();
    renderQueue();
  }

  video.addEventListener("seeked", function () {
    if (pendingSeek != null && Math.abs(video.currentTime - pendingSeek) < 1.5) pendingSeek = null;
    updateTimeUI();
  });
  video.addEventListener("loadedmetadata", updateTimeUI);
  video.addEventListener("durationchange", updateTimeUI);
  video.addEventListener("timeupdate", function () {
    updateTimeUI();
    persistPosition(false);
    completeIfFinished();
    // Keep the queue card's progress fresh without a full re-render storm.
    var row = $('.row[data-id="' + state.openId + '"] .row-fill');
    if (row && isFinite(video.duration) && video.duration > 0) row.style.transform = "scaleX(" + Math.min(1, video.currentTime / video.duration).toFixed(4) + ")";
  });
  video.addEventListener("play", function () { updatePlayUI(); hideEndCard(); if (state.hudVisible) setHud(true); });
  video.addEventListener("pause", function () {
    updatePlayUI();
    persistPosition(true);
    if (state.playerOpen && !video.ended && $("#endCard").hidden) setHud(true);
  });
  video.addEventListener("ended", function () {
    updatePlayUI();
    completeIfFinished();
  });

  // Tap the stage: reveal or hide the HUD. Controls inside the HUD never toggle it.
  $("#stage").addEventListener("click", function (e) {
    if (e.target.closest("#hud button, #hud .timeline, .end-card, .player-tools, .player-error")) return;
    if (!$("#endCard").hidden) return;
    setHud(!state.hudVisible);
  });
  $("#hud").addEventListener("pointerdown", bumpHud);

  $("#playBtn").addEventListener("click", function () {
    if (video.paused || video.ended) {
      if (video.ended) { try { video.currentTime = 0; } catch (e) {} }
      playFromGesture();
    } else video.pause();
    bumpHud();
  });

  $("#backBtn").addEventListener("click", closePlayer);

  $("#watchedBtn").addEventListener("click", function () {
    var v = currentVideo();
    if (!v) return;
    if (v.status === "watched") { bumpHud(); return; }
    persistPosition(true);
    video.pause();
    var id = v.id;
    api.markWatched(id, "marked_watched").then(function (snapshot) {
      hideEndCard();
      return refresh().then(function () {
        updateWatchedUI();
        toast("Marked watched", "Undo", function () {
          api.reopen(id, snapshot).then(refresh).then(function () { updateWatchedUI(); });
        });
      });
    });
  });

  var plexPolls = {};
  function pollPlex(id, tries) {
    clearTimeout(plexPolls[id]);
    if (tries > 120) {
      toast("Plex save is still running. Open the video again to refresh.");
      return;
    }
    plexPolls[id] = setTimeout(function () {
      api.plexState(id).then(function (st) {
        var v = byId(id);
        if (v && st) v.plex_status = st;
        updatePlexUI();
        renderQueue();
        if (st === "saved") toast("Saved to Plex · X Videos");
        else if (st === "failed") toast("Plex save failed. Tap Save to Plex to retry.");
        else pollPlex(id, tries + 1);
      });
    }, 1500);
  }

  $("#plexBtn").addEventListener("click", function () {
    var v = currentVideo();
    if (!v) return;
    bumpHud();
    if (v.plex_status === "saved" || v.plex_status === "queued" || v.plex_status === "downloading") return;
    var id = v.id;
    $("#plexBtn").dataset.plex = "saving";
    $("#plexLabel").textContent = "Saving max quality…";
    api.archivePlex(id).then(function (st) {
      toast("Queued max-quality save to Plex · X Videos");
      return refresh().then(function () {
        updatePlexUI();
        if (st === "saved") { toast("Saved to Plex · X Videos"); return; }
        if (api.isSample) {
          setTimeout(function () {
            api.setPlex(id, "saved");
            refresh().then(function () { updatePlexUI(); toast("Saved to Plex · X Videos"); });
          }, 1600);
        } else pollPlex(id, 0);
      });
    }).catch(function () {
      api.setPlex(id, "failed");
      refresh().then(function () { updatePlexUI(); toast("Plex save failed. Tap Save to Plex to retry."); });
    });
  });

  $("#nextBtn").addEventListener("click", function () {
    var id = $("#nextBtn").dataset.open;
    if (id) openVideo(id);
  });
  $("#replayBtn").addEventListener("click", function () {
    hideEndCard();
    try { video.currentTime = 0; } catch (e) {}
    tryPlay();
  });

  /* Timeline scrubbing */
  var scrubbing = false;
  var wasPlaying = false;
  function seekFromEvent(e) {
    var rail = $(".timeline-rail");
    var r = rail.getBoundingClientRect();
    var x = Math.max(0, Math.min(1, (e.clientX - r.left) / r.width));
    var dur = isFinite(video.duration) ? video.duration : 0;
    if (dur > 0) {
      pendingSeek = null;
      try { video.currentTime = x * dur; } catch (err) {}
      updateTimeUI();
    }
  }
  var timeline = $("#timeline");
  timeline.addEventListener("pointerdown", function (e) {
    e.preventDefault();
    e.stopPropagation();
    scrubbing = true;
    wasPlaying = !video.paused;
    timeline.classList.add("is-scrubbing");
    try { timeline.setPointerCapture(e.pointerId); } catch (err) {}
    seekFromEvent(e);
  });
  timeline.addEventListener("pointermove", function (e) { if (scrubbing) seekFromEvent(e); });
  function endScrub(e) {
    if (!scrubbing) return;
    scrubbing = false;
    timeline.classList.remove("is-scrubbing");
    persistPosition(true);
    renderQueue();
    bumpHud();
  }
  timeline.addEventListener("pointerup", endScrub);
  timeline.addEventListener("pointercancel", endScrub);
  timeline.addEventListener("click", function (e) { e.stopPropagation(); });
  timeline.addEventListener("keydown", function (e) {
    var dur = video.duration || 0;
    if (e.key === "ArrowRight") { video.currentTime = Math.min(dur, video.currentTime + 5); e.preventDefault(); }
    if (e.key === "ArrowLeft") { video.currentTime = Math.max(0, video.currentTime - 5); e.preventDefault(); }
    persistPosition(true);
  });

  /* ------------------------------------------------------------ Focus mode + full screen */
  var FOCUS_KEY = "reel.focus.v1";
  try { state.focus = localStorage.getItem(FOCUS_KEY) === "1"; } catch (e) { state.focus = false; }
  function applyFocus() {
    var on = !!state.focus;
    document.body.classList.toggle("focus-mode", on);
    var btn = $("#focusBtn");
    btn.setAttribute("aria-pressed", on ? "true" : "false");
    btn.setAttribute("aria-label", on ? "Exit focus mode" : "Focus mode");
    btn.title = on ? "Exit focus mode (F)" : "Focus mode (F)";
  }
  function setFocus(on) {
    state.focus = !!on;
    try { localStorage.setItem(FOCUS_KEY, on ? "1" : "0"); } catch (e) {}
    applyFocus();
  }
  function focusAvailable() { return isDual() && document.body.dataset.right === "player" && !player.hidden; }
  $("#focusBtn").addEventListener("click", function (e) { e.stopPropagation(); setFocus(!state.focus); bumpHud(); });

  var stageEl = $("#stage");
  function isAppleTouch() {
    var ua = navigator.userAgent || "";
    if (/iPad|iPhone|iPod/.test(ua)) return true;
    return navigator.platform === "MacIntel" && navigator.maxTouchPoints > 1;
  }
  function fsActive() {
    return !!(document.fullscreenElement || document.webkitFullscreenElement || video.webkitDisplayingFullscreen);
  }
  function updateFsUI() {
    var on = fsActive();
    player.dataset.fs = on ? "on" : "off";
    $("#fsBtn").setAttribute("aria-label", on ? "Exit full screen" : "Full screen");
    $("#fsBtn").title = on ? "Exit full screen" : "Full screen";
  }
  function enterNativeVideoFs() {
    if (typeof video.webkitEnterFullscreen !== "function") return false;
    try { video.webkitEnterFullscreen(); return true; } catch (e) { return false; }
  }
  function enterFullscreen() {
    // iPadOS Safari only full-screens the <video> itself (native player); container fullscreen is unsupported there.
    if (isAppleTouch() && enterNativeVideoFs()) return;
    var req = stageEl.requestFullscreen || stageEl.webkitRequestFullscreen;
    if (req) {
      try {
        var pr = req.call(stageEl);
        if (pr && pr.catch) pr.catch(function () { if (!enterNativeVideoFs() && video.webkitSupportsFullscreen) enterNativeVideoFs(); });
        return;
      } catch (e) {}
    }
    if (!enterNativeVideoFs()) showPlayerError("Full screen isn\u2019t available in this browser.");
  }
  function exitFullscreen() {
    if (video.webkitDisplayingFullscreen && typeof video.webkitExitFullscreen === "function") { try { video.webkitExitFullscreen(); } catch (e) {} return; }
    var ex = document.exitFullscreen || document.webkitExitFullscreen;
    if (ex && (document.fullscreenElement || document.webkitFullscreenElement)) { try { ex.call(document); } catch (e) {} }
  }
  $("#fsBtn").addEventListener("click", function (e) {
    e.stopPropagation();
    if (fsActive()) exitFullscreen(); else enterFullscreen();
    bumpHud();
  });
  ["fullscreenchange", "webkitfullscreenchange", "webkitbeginfullscreen", "webkitendfullscreen"].forEach(function (ev) {
    document.addEventListener(ev, updateFsUI);
    video.addEventListener(ev, updateFsUI);
  });
  updateFsUI();
  applyFocus();

  // Keyboard: space toggles play when the player is open.
  document.addEventListener("keydown", function (e) {
    if (!state.playerOpen || player.hidden) return;
    if (e.target && /input|textarea/i.test(e.target.tagName)) return;
    if (e.key === "Escape" && state.focus && focusAvailable() && !fsActive()) { setFocus(false); return; }
    if ((e.key === "f" || e.key === "F") && !e.metaKey && !e.ctrlKey && !e.altKey && !e.repeat && focusAvailable()) { e.preventDefault(); setFocus(!state.focus); return; }
    if (e.code === "Space" && !(e.target && e.target.closest && e.target.closest("button"))) {
      e.preventDefault();
      if (video.paused) tryPlay(); else video.pause();
      setHud(true);
    }
    if (e.key === "ArrowRight") { video.currentTime = Math.min(video.duration || 0, (video.currentTime || 0) + 10); persistPosition(true); }
    if (e.key === "ArrowLeft") { video.currentTime = Math.max(0, (video.currentTime || 0) - 10); persistPosition(true); }
    if (e.key === "m" || e.key === "M") { video.muted = !video.muted; }
  });

  window.addEventListener("pagehide", function () { persistPosition(true); saveSession(); });
  document.addEventListener("visibilitychange", function () { if (document.visibilityState === "hidden") { persistPosition(true); saveSession(); } });

  /* ------------------------------------------------------------ Data */
  function refresh() {
    return api.list().then(function (items) {
      state.videos = items;
      renderAll();
      return items;
    });
  }

  /* ------------------------------------------------------------ Controls */
  $("#queueList").addEventListener("click", function (e) {
    var b = e.target.closest("[data-open]");
    if (b) { openVideo(b.dataset.open); playFromGesture(); }
  });
  $("#sanctuaryNext").addEventListener("click", function () {
    var id = $("#sanctuaryNext").dataset.open;
    if (id) { openVideo(id); playFromGesture(); }
  });
  $("#playerRetry").addEventListener("click", function (e) { e.stopPropagation(); retryVideo(); });
  $("#playerError").addEventListener("click", function (e) { e.stopPropagation(); });

  $$(".filter").forEach(function (f) {
    f.addEventListener("click", function () { state.filter = f.dataset.filter; saveSession(); renderQueue(); });
  });

  $("#sortBtn").addEventListener("click", function () {
    state.order = state.order === "desc" ? "asc" : "desc";
    $("#sortBtn").dataset.order = state.order;
    $("#sortLabel").textContent = state.order === "desc" ? "Newest" : "Oldest";
    $("#sortBtn").setAttribute("aria-label", "Sort order: " + (state.order === "desc" ? "newest" : "oldest") + " first");
    saveSession();
    renderQueue();
  });

  var syncing = false;
  function sleep(ms) { return new Promise(function (r) { setTimeout(r, ms); }); }

  function showAdded(before, res, prefix) {
    return refresh().then(function () {
      var added = state.videos.filter(function (v) { return !before[v.id]; });
      state.newIds = {};
      added.forEach(function (v) { state.newIds[v.id] = true; });
      renderQueue();
      setTimeout(function () { state.newIds = {}; }, 1200);
      var n = added.length || (res && res.added) || 0;
      if (prefix) toast(n ? prefix + " · " + n + (n === 1 ? " new video" : " new videos") : prefix);
      else toast(n ? n + (n === 1 ? " new video" : " new videos") + " from “to-watch”" : "You’re up to date");
    });
  }

  // Webhook mode: wait (up to 60 s, polling every 3 s) until the pushed seed advances last_synced_at.
  function waitForWebhookSync(previous, before) {
    var deadline = Date.now() + 60000;
    function poll() {
      return api.syncStatus().then(function (st) {
        var now = st && st.lastSyncedAt;
        if (now && now !== previous) {
          api.setLastSyncAt && api.setLastSyncAt(now);
          renderSyncTime();
          return showAdded(before, null, "Synced from X");
        }
        if (Date.now() >= deadline) {
          return refresh().then(function () { toast("Still syncing from X. Pull again in a minute."); });
        }
        return sleep(3000).then(poll);
      }, function () {
        if (Date.now() >= deadline) { toast("Sync check failed. Check the connection."); return; }
        return sleep(3000).then(poll);
      });
    }
    return sleep(3000).then(poll);
  }

  // Only an explicit tap on Sync calls POST /api/sync; opening the app never does.
  $("#syncBtn").addEventListener("click", function () {
    if (syncing) return;
    syncing = true;
    var btn = $("#syncBtn");
    btn.classList.add("is-syncing");
    btn.disabled = true;
    var before = {};
    state.videos.forEach(function (v) { before[v.id] = true; });
    api.sync().then(function (res) {
      if (res && res.mode === "webhook") {
        if (res.cooldown || !res.triggered) {
          toast("Sync already in progress");
          return refresh();
        }
        toast("Syncing from X…");
        return waitForWebhookSync(res.lastSyncedAt, before);
      }
      return showAdded(before, res);
    }).catch(function () {
      toast("Sync failed. Check the connection and try again.");
    }).then(function () {
      syncing = false;
      btn.classList.remove("is-syncing");
      btn.disabled = false;
    });
  });

  $$(".rail-btn").forEach(function (b) {
    b.addEventListener("click", function () {
      var view = b.dataset.view;
      if (view === "history") {
        if (state.playerOpen) { persistPosition(true); video.pause(); }
        state.view = "history";
      } else {
        state.view = "queue";
        if (!isDual()) state.playerOpen = false;
      }
      saveSession();
      renderAll();
    });
  });
  $("#historyBack").addEventListener("click", function () { state.view = "queue"; saveSession(); renderAll(); });

  $("#historyScroll").addEventListener("click", function (e) {
    var b = e.target.closest("[data-reopen]");
    if (!b) return;
    var id = b.dataset.reopen;
    api.reopen(id).then(refresh).then(function () {
      if (b.dataset.play) {
        state.view = "queue";
        openVideo(id);
      } else toast("Returned to queue");
    });
  });

  window.addEventListener("resize", function () {
    detectLayout();
    syncScreens();
  });

  /* ------------------------------------------------------------ Boot */
  detectLayout();
  api.init().then(function () {
    $("#sampleBadge").hidden = !api.isSample;
    return refresh();
  }).then(function () {
    var s = api.getSession();
    if (s) {
      if (s.filter) state.filter = s.filter;
      if (s.order) {
        state.order = s.order;
        $("#sortBtn").dataset.order = s.order;
        $("#sortLabel").textContent = s.order === "desc" ? "Newest" : "Oldest";
      }
      if (s.view === "history") state.view = "history";
      if (s.playerOpen && s.openId && byId(s.openId) && state.view !== "history") {
        // Reload mid-watch: restore the exact second. Start paused so the
        // restored frame and the "Resumed at" pill are visible immediately.
        openVideo(s.openId, { autoplay: false, hud: false });
        return;
      }
    }
    renderAll();
    api.flushPending && api.flushPending();
    api.syncStatus && api.syncStatus().then(function (st) {
      if (st && st.lastSyncedAt) { api.setLastSyncAt(st.lastSyncedAt); renderSyncTime(); }
    }).catch(function () {});
  }).catch(function (err) {
    toast(err && err.cancelled ? "API token required" : "Could not load Reel");
  });

  function bindPlayerExtras() {
    var speeds = [1, 1.25, 1.5, 1.75, 2];
    $("#skipBackBtn") && $("#skipBackBtn").addEventListener("click", function (e) { e.stopPropagation(); video.currentTime = Math.max(0, video.currentTime - 10); persistPosition(true); bumpHud(); });
    $("#skipFwdBtn") && $("#skipFwdBtn").addEventListener("click", function (e) { e.stopPropagation(); video.currentTime = Math.min(video.duration || 0, video.currentTime + 10); persistPosition(true); bumpHud(); });
    $("#speedBtn") && $("#speedBtn").addEventListener("click", function (e) {
      e.stopPropagation();
      var i = speeds.indexOf(video.playbackRate);
      video.playbackRate = speeds[(i + 1) % speeds.length];
      $("#speedBtn").textContent = video.playbackRate + "×";
      bumpHud();
    });
    $("#unmuteBtn") && $("#unmuteBtn").addEventListener("click", function (e) {
      e.stopPropagation();
      video.muted = false;
      $("#unmuteBtn").hidden = true;
      playFromGesture();
    });
    $("#pipBtn") && $("#pipBtn").addEventListener("click", function (e) {
      e.stopPropagation();
      if (document.pictureInPictureElement) document.exitPictureInPicture();
      else if (video.requestPictureInPicture) video.requestPictureInPicture().catch(function () {});
    });
    if (video.webkitShowPlaybackTargetPicker) {
      $("#pipBtn").title = "AirPlay";
    }
    $("#downloadBtn") && $("#downloadBtn").addEventListener("click", function (e) {
      e.stopPropagation();
      var v = currentVideo();
      if (v) downloadVideo(v);
    });
    $("#queueSearchBtn") && $("#queueSearchBtn").addEventListener("click", function () {
      var row = $("#searchRow");
      row.hidden = !row.hidden;
      if (!row.hidden) $("#searchInput").focus();
    });
    $("#searchClose") && $("#searchClose").addEventListener("click", function () { $("#searchRow").hidden = true; state.query = ""; renderQueue(); });
    $("#searchInput") && $("#searchInput").addEventListener("input", function () { state.query = $("#searchInput").value; renderQueue(); });
    $$("[data-duration]").forEach(function (b) {
      b.addEventListener("click", function () {
        state.duration = b.dataset.duration;
        $$("[data-duration]").forEach(function (x) { x.setAttribute("aria-selected", x === b ? "true" : "false"); });
        renderQueue();
      });
    });
  }
  bindPlayerExtras();

  function showWhy(v) {
    var panel = $("#whyPanel");
    if (!panel || !v) return;
    var quoted = v.quoted_post ? '<p class="quoted-kicker">Quoted post</p><p>' + esc(v.quoted_post.text || "") + "</p>" : "";
    var href = /^https?:\/\//i.test(v.source_url || "") ? v.source_url : "";
    panel.hidden = !state.hudVisible;
    panel.innerHTML = '<p class="quoted-kicker">Why this was saved</p><p>' + esc(v.text || v.title) + "</p>" + quoted +
      (href ? '<a class="btn btn-quiet" href="' + esc(href) + '" target="_blank" rel="noopener noreferrer">Open on X</a>' : "");
  }

  var origOpen = openVideo;
  openVideo = function (id, opts) {
    origOpen(id, opts);
    var v = byId(id);
    if (v) {
      api.get(id).then(function (full) { showWhy(full); }).catch(function () { showWhy(v); });
      updateMediaSession(v);
      restoreDownload(v);
    }
  };

  function updateMediaSession(v) {
    if (!navigator.mediaSession) return;
    navigator.mediaSession.metadata = new MediaMetadata({ title: v.title, artist: v.author_name, artwork: v.thumbnail_url ? [{ src: (api.mediaUrl && api.mediaUrl(v.thumbnail_url)) || v.thumbnail_url }] : [] });
    navigator.mediaSession.setActionHandler("play", function () { playFromGesture(); });
    navigator.mediaSession.setActionHandler("pause", function () { video.pause(); });
    navigator.mediaSession.setActionHandler("seekbackward", function () { video.currentTime = Math.max(0, video.currentTime - 10); });
    navigator.mediaSession.setActionHandler("seekforward", function () { video.currentTime = Math.min(video.duration || 0, video.currentTime + 10); });
  }

  function openDownloads() {
    return new Promise(function (resolve, reject) {
      var req = indexedDB.open("reel-downloads", 1);
      req.onupgradeneeded = function () { req.result.createObjectStore("videos"); };
      req.onsuccess = function () { resolve(req.result); };
      req.onerror = function () { reject(req.error); };
    });
  }
  function downloadVideo(v) {
    var url = v.video_url;
    if (v.variants && v.variants.length) {
      var mp4 = v.variants.filter(function (x) { return (x.content_type || "").indexOf("mp4") !== -1; });
      mp4.sort(function (a, b) { return (a.bit_rate || 0) - (b.bit_rate || 0); });
      var pick = mp4.filter(function (x) { return (x.bit_rate || 0) <= 1280000; }).pop() || mp4[0];
      if (pick && pick.url) url = pick.url;
    }
    toast("Downloading for offline…");
    fetch(url, { referrerPolicy: "no-referrer" }).then(function (r) { return r.blob(); }).then(function (blob) {
      return openDownloads().then(function (db) {
        return new Promise(function (resolve, reject) {
          var tx = db.transaction("videos", "readwrite");
          tx.objectStore("videos").put({ blob: blob, title: v.title, bytes: blob.size }, v.id);
          tx.oncomplete = resolve;
          tx.onerror = function () { reject(tx.error); };
        });
      });
    }).then(function () { toast("Saved for offline"); refreshStorage(); }).catch(function () { toast("Download failed"); });
  }
  function restoreDownload(v) {
    openDownloads().then(function (db) {
      var tx = db.transaction("videos", "readonly");
      var req = tx.objectStore("videos").get(v.id);
      req.onsuccess = function () {
        if (req.result && req.result.blob) {
          state.offlineSrc = URL.createObjectURL(req.result.blob);
          video.setAttribute("src", state.offlineSrc);
        }
      };
    }).catch(function () {});
  }
  function refreshStorage() {
    openDownloads().then(function (db) {
      var tx = db.transaction("videos", "readonly");
      var req = tx.objectStore("videos").getAll();
      req.onsuccess = function () {
        var items = req.result || [];
        var bytes = items.reduce(function (n, it) { return n + (it.bytes || 0); }, 0);
        var bar = $("#storageBar");
        if (!bar) return;
        bar.hidden = items.length === 0;
        bar.innerHTML = '<span>' + items.length + ' offline · ' + Math.round(bytes / 1048576) + ' MB</span><button type="button" class="chip-btn" id="clearDownloads">Remove downloads</button>';
        var btn = $("#clearDownloads");
        if (btn) btn.onclick = function () {
          openDownloads().then(function (db2) {
            db2.transaction("videos", "readwrite").objectStore("videos").clear();
            refreshStorage();
          });
        };
      };
    }).catch(function () {});
  }
  refreshStorage();

  if ("serviceWorker" in navigator && (location.protocol === "https:" || location.hostname === "localhost" || location.hostname === "127.0.0.1")) {
    window.addEventListener("load", function () { navigator.serviceWorker.register("sw.js").catch(function () {}); });
  }

  window.Reel = {
    get hudVisible() { return state.hudVisible; },
    get state() { return state; },
    get currentTime() { return video.currentTime; }
  };
})();
