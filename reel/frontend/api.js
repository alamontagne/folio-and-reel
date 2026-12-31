/* ==========================================================================
   Reel — API adapter
   Speaks the Reel REST contract (API_CONTRACT.md v1, base /api) when a
   backend answers GET /api/health with status ok; otherwise serves SAMPLE DATA
   from a local mock store. Watch state is always mirrored in localStorage so
   playback positions survive reloads and offline use.
   ========================================================================== */
(function () {
  "use strict";

  var STORE_KEY = "reel.x-to-watch.v1";

  /* ------------------------------------------------------------ Sample data */
  // All sample authors and posts are invented for the prototype.
  // Clips are generated ambient dark-cinema studies; durations are the real
  // playable lengths so seeking and timestamp resume behave exactly as on device.
  var SAMPLE = [
    { id: "sample-v01", syncBatch: 0, title: "Why projection rooms are painted black", author_name: "Ines Calder", author_handle: "inescalder", published_at: "2026-12-24T22:10:00Z", clip: "amber", poster: "poster-01", duration_sec: 32 },
    { id: "sample-v02", syncBatch: 0, title: "Night tide at Peggy’s Cove, shot on 16mm", author_name: "Tomas Reid", author_handle: "tomasreid_film", published_at: "2026-12-22T01:35:00Z", clip: "tide", poster: "poster-03", duration_sec: 36 },
    { id: "sample-v03", syncBatch: 0, title: "A slow tour of the last single-screen cinema in town", author_name: "Maren Okafor", author_handle: "marenokafor", published_at: "2026-12-19T18:05:00Z", clip: "cedar", poster: "poster-05", duration_sec: 40 },
    { id: "sample-v04", syncBatch: 0, title: "How colourists grade for a dark room", author_name: "Luca Ferreira", author_handle: "lucagrades", published_at: "2026-12-16T14:20:00Z", clip: "ridge", poster: "poster-07", duration_sec: 28 },
    { id: "sample-v05", syncBatch: 0, title: "Golden hour over the escarpment, one continuous take", author_name: "Hana Sato", author_handle: "hanasato", published_at: "2026-12-12T23:48:00Z", clip: "amber", poster: "poster-02", duration_sec: 32 },
    { id: "sample-v06", syncBatch: 0, title: "The physics of a projector beam in haze", author_name: "Owen Marsh", author_handle: "owenmarsh", published_at: "2026-12-09T16:12:00Z", clip: "cedar", poster: "poster-06", duration_sec: 40 },
    { id: "sample-v07", syncBatch: 0, title: "Ridgelines at dusk: a study in silhouette", author_name: "Priya Raman", author_handle: "priya_nets", published_at: "2026-12-05T20:30:00Z", clip: "ridge", poster: "poster-08", duration_sec: 28 },
    { id: "sample-v08", syncBatch: 0, title: "Moonlight on water and why it shimmers", author_name: "Jonas Feld", author_handle: "jonasfeld", published_at: "2026-11-30T03:15:00Z", clip: "tide", poster: "poster-04", duration_sec: 36 },
    { id: "sample-v09", syncBatch: 1, title: "Restoring a 1970s drive-in screen, week three", author_name: "Clara Nguyen", author_handle: "claranguyen", published_at: "2026-12-26T19:40:00Z", clip: "ridge", poster: "poster-07", duration_sec: 28 },
    { id: "sample-v10", syncBatch: 1, title: "Inside a Dolby Atmos mix stage", author_name: "Samira Holt", author_handle: "samira_systems", published_at: "2026-12-25T15:02:00Z", clip: "cedar", poster: "poster-05", duration_sec: 40 }
  ];

  /* ------------------------------------------------------------ Store */
  function loadStore() {
    try {
      var raw = localStorage.getItem(STORE_KEY);
      if (raw) return JSON.parse(raw);
    } catch (e) {}
    return null;
  }
  function saveStore(s) {
    try { localStorage.setItem(STORE_KEY, JSON.stringify(s)); } catch (e) {}
  }
  var PROGRESS_KEY = STORE_KEY + ".progress";
  function loadProgress() {
    try { return JSON.parse(localStorage.getItem(PROGRESS_KEY) || "null"); } catch (e) { return null; }
  }
  var progressTimer = 0;
  function saveProgressStore(immediate) {
    function write() {
      progressTimer = 0;
      try { localStorage.setItem(PROGRESS_KEY, JSON.stringify(store.progress)); } catch (e) {}
    }
    if (immediate) {
      if (progressTimer) { clearTimeout(progressTimer); progressTimer = 0; }
      write();
      return;
    }
    if (progressTimer) return;
    progressTimer = setTimeout(write, 1000);
  }
  var store = loadStore() || {};
  store.progress = store.progress || {};
  var savedProgress = loadProgress();
  if (savedProgress && typeof savedProgress === "object") {
    store.progress = Object.assign({}, store.progress, savedProgress);
  }
  store.syncedBatches = store.syncedBatches || [];
  store.lastSyncAt = store.lastSyncAt || null;
  store.liveCache = store.liveCache || {};
  store.session = store.session || null;

  // Sample watch history so History & Stats shows a lived-in picture.
  // Clearly part of SAMPLE DATA; never applied in live mode.
  var SAMPLE_HISTORY = {
    "sample-v08": { status: "watched", current_time_sec: 36, max_time_sec: 36, progress: 1, completed_reason: "finished", completed_at: "2026-12-03T02:10:00Z", plex_status: "saved", plex_saved_at: "2026-12-01T12:00:00Z" },
    "sample-v07": { status: "watched", current_time_sec: 21, max_time_sec: 21, progress: 0.75, completed_reason: "marked_watched", completed_at: "2026-12-11T01:40:00Z" },
    "sample-v06": { status: "watched", current_time_sec: 40, max_time_sec: 40, progress: 1, completed_reason: "finished", completed_at: "2026-12-18T03:05:00Z", plex_status: "saved", plex_saved_at: "2026-12-18T03:06:00Z" },
    "sample-v04": { status: "in_progress", current_time_sec: 11, max_time_sec: 11, progress: 0.3929, started_at: "2026-12-20T01:15:00Z" }
  };
  var mode = "mock";
  var base = null;
  var listeners = [];

  function seedSampleHistory() {
    if (store.sampleHistorySeeded) return;
    Object.keys(SAMPLE_HISTORY).forEach(function (id) {
      if (!store.progress[id]) store.progress[id] = SAMPLE_HISTORY[id];
    });
    store.sampleHistorySeeded = true;
    saveStore(store);
  }

  function normaliseSample(a) {
    return {
      id: a.id,
      title: a.title,
      text: a.title,
      author_name: a.author_name,
      author_handle: a.author_handle,
      published_at: a.published_at,
      duration_sec: a.duration_sec,
      thumbnail_url: "media/" + a.poster + ".jpg",
      video_url: "media/clip-" + a.clip + ".mp4",
      source_url: "https://x.com/" + a.author_handle,
      video_source: "post",
      in_folder: true,
      syncBatch: a.syncBatch
    };
  }

  function applyLocal(v) {
    var p = store.progress[v.id] || null;
    var out = Object.assign({}, v);
    function pick(key, dflt) {
      if (p && p[key] !== undefined) return p[key];
      if (v[key] !== undefined && v[key] !== null) return v[key];
      return dflt;
    }
    var serverTs = Date.parse(v.last_played_at || "") || 0;
    var localTs = p ? Date.parse(p.updated_at || "") || 0 : 0;
    var useLocal = p && localTs >= serverTs;
    function pickMerged(key, dflt) {
      if (useLocal && p && p[key] !== undefined) return p[key];
      if (v[key] !== undefined && v[key] !== null) return v[key];
      return dflt;
    }
    out.current_time_sec = Number(pickMerged("current_time_sec", 0)) || 0;
    out.max_time_sec = Math.max(Number(pickMerged("max_time_sec", 0)) || 0, out.current_time_sec);
    out.progress = Number(pickMerged("progress", 0)) || 0;
    out.status = pickMerged("status", "unread");
    out.completed_reason = pickMerged("completed_reason", null);
    out.completed_at = pickMerged("completed_at", null);
    out.plex_status = pick("plex_status", "none");
    out.plex_saved_at = pick("plex_saved_at", null);
    if (p && p.duration_sec) out.duration_sec = p.duration_sec;
    return out;
  }

  function recordLocal(id, patch) {
    var prev = store.progress[id] || {};
    store.progress[id] = Object.assign({}, prev, patch, { updated_at: new Date().toISOString() });
    saveProgressStore(!!(patch && (patch.status === "watched" || patch.completed_at || patch.plex_status)));
    return store.progress[id];
  }

  /* ------------------------------------------------------------ HTTP */
  function apiToken() { try { return localStorage.getItem("reel.api-token") || ""; } catch (e) { return ""; } }
  function request(path, opts) {
    opts = opts || {};
    var init = { method: opts.method || "GET", headers: { Accept: "application/json" }, credentials: "include" };
    if (apiToken()) init.headers.Authorization = "Bearer " + apiToken();
    if (opts.body) { init.headers["Content-Type"] = "application/json"; init.body = JSON.stringify(opts.body); }
    return fetch(base + path, init).then(function (r) {
      return r.json().catch(function () { return null; }).then(function (j) {
        if (r.status === 401) {
          try {
            var entered = window.prompt("Reel API token");
            if (entered) {
              var tok = entered.trim();
              try { localStorage.setItem("reel.api-token", tok); } catch (e) {}
              return fetch(base + "/session", { method: "POST", credentials: "include", headers: { Authorization: "Bearer " + tok, Accept: "application/json" } }).then(function () {
                try { localStorage.removeItem("reel.api-token"); } catch (e) {}
                return request(path, opts);
              });
            }
            var cancel = new Error("API token required");
            cancel.status = 401;
            cancel.cancelled = true;
            throw cancel;
          } catch (e) {}
        }
        if (!r.ok) { var err = new Error((j && j.error && j.error.message) || ("HTTP " + r.status)); err.status = r.status; throw err; }
        return j;
      });
    });
  }

  function emit() { listeners.forEach(function (fn) { try { fn(); } catch (e) {} }); }

  /* ------------------------------------------------------------ Public API */
  var api = {
    STORE_KEY: STORE_KEY,
    get mode() { return mode; },
    get isSample() { return mode === "mock"; },
    get lastSyncAt() { return store.lastSyncAt; },
    onChange: function (fn) { listeners.push(fn); },

    init: function () {
      var probe = window.__reelProbe || Promise.resolve(null);
      return probe.then(function (res) {
        if (res && res.base) { mode = "live"; base = res.base; }
        else if (store.liveCache && Object.keys(store.liveCache).length) { mode = "live"; base = "/api"; }
        else { mode = "mock"; seedSampleHistory(); }
        return mode;
      });
    },

    list: function () {
      if (mode === "live") {
        return request("/videos?status=all&sort=published_at&order=desc&limit=500").then(function (j) {
          var items = (j && j.items) || [];
          items.forEach(function (it) { store.liveCache[it.id] = Object.assign({}, store.liveCache[it.id] || {}, it); });
          saveStore(store);
          return items.map(applyLocal);
        }).catch(function (err) {
          if (err.status === 401) throw err; // a missing token is not "offline"
          return Object.keys(store.liveCache).map(function (k) { return applyLocal(store.liveCache[k]); });
        });
      }
      var items = SAMPLE.filter(function (a) { return a.syncBatch === 0 || store.syncedBatches.indexOf(a.syncBatch) !== -1; })
        .map(normaliseSample).map(applyLocal);
      return Promise.resolve(items);
    },

    get: function (id) {
      if (mode === "live") {
        return request("/videos/" + encodeURIComponent(id)).then(function (j) {
          store.liveCache[id] = Object.assign({}, store.liveCache[id] || {}, j);
          saveStore(store);
          return applyLocal(j);
        }).catch(function () {
          var c = store.liveCache[id];
          if (c) return applyLocal(c);
          throw new Error("Video unavailable offline");
        });
      }
      var found = SAMPLE.filter(function (a) { return a.id === id; })[0];
      if (!found) return Promise.reject(new Error("Not found"));
      return Promise.resolve(applyLocal(normaliseSample(found)));
    },

    /** Pull new bookmarks. Mock mode releases the next sample batch (2 fresh videos). */
    sync: function () {
      var started = new Date().toISOString();
      if (mode === "live") {
        return request("/sync", { method: "POST", body: { full: false } }).then(function (j) {
          if (j && j.mode === "webhook") {
            // The backend asked the sync routine to pull X; the result arrives later via seed push.
            return {
              mode: "webhook",
              triggered: !!j.triggered,
              cooldown: !!j.cooldown,
              retryAfterSec: j.retry_after_sec || 0,
              lastSyncedAt: j.last_synced_at || null,
              added: 0
            };
          }
          store.lastSyncAt = (j && j.finished_at) || new Date().toISOString();
          saveStore(store);
          return { added: (j && j.added) || 0, syncedAt: store.lastSyncAt };
        });
      }
      return new Promise(function (resolve) { setTimeout(resolve, 650); }).then(function () {
        var pending = SAMPLE.filter(function (a) { return a.syncBatch > 0 && store.syncedBatches.indexOf(a.syncBatch) === -1; });
        var batch = pending.length ? pending[0].syncBatch : null;
        var added = 0;
        if (batch != null) {
          store.syncedBatches.push(batch);
          added = pending.filter(function (a) { return a.syncBatch === batch; }).length;
        }
        store.lastSyncAt = started;
        saveStore(store);
        return { added: added, syncedAt: store.lastSyncAt };
      });
    },

    /** Server's last completed sync time (GET /api/health -> last_synced_at). Read-only; never triggers a sync. */
    syncStatus: function () {
      if (mode !== "live") return Promise.resolve({ lastSyncedAt: store.lastSyncAt, videos: null });
      return request("/health").then(function (j) {
        return { lastSyncedAt: (j && (j.last_synced_at || j.last_sync_at)) || null, videos: j && typeof j.videos === "number" ? j.videos : null };
      });
    },

    /** Persist playback position. Local first (synchronous), then PATCH /api/videos/{id}/progress. */
    saveProgress: function (id, p, opts) {
      var prev = store.progress[id] || {};
      var dur = p.duration_sec > 0 ? p.duration_sec : (prev.duration_sec || 0);
      var t = Math.max(0, Number(p.current_time_sec) || 0);
      if (dur > 0 && t > dur) t = dur;
      var patch = {
        current_time_sec: Math.round(t * 1000) / 1000,
        progress: dur > 0 ? Math.max(0, Math.min(1, t / dur)) : (p.progress || 0),
        max_time_sec: Math.max(prev.max_time_sec || 0, t)
      };
      if (dur > 0) patch.duration_sec = dur;
      if (prev.status !== "watched" && (t > 0 || prev.status === "in_progress")) {
        patch.status = "in_progress";
        if (!prev.started_at) patch.started_at = new Date().toISOString();
      }
      recordLocal(id, patch);
      if (mode === "live" && !(opts && opts.localOnly)) {
        return request("/videos/" + encodeURIComponent(id) + "/progress", {
          method: "PATCH",
          body: { current_time_sec: patch.current_time_sec, duration_sec: dur || undefined, progress: patch.progress, updated_at: store.progress[id].updated_at }
        }).then(function (j) {
          if (j && j.last_played_at) recordLocal(id, { updated_at: j.last_played_at });
          return j;
        }).catch(function () {
          store.pending = store.pending || [];
          store.pending.push({ id: id, body: { current_time_sec: patch.current_time_sec, duration_sec: dur || undefined, progress: patch.progress, updated_at: store.progress[id].updated_at } });
          saveStore(store);
          return null;
        });
      }
      return Promise.resolve(null);
    },

    markWatched: function (id, reason) {
      var prev = Object.assign({}, store.progress[id] || {});
      recordLocal(id, { status: "watched", completed_reason: reason || "marked_watched", completed_at: new Date().toISOString() });
      var remote = mode === "live"
        ? request("/videos/" + encodeURIComponent(id) + "/watched", { method: "POST", body: { reason: reason || "marked_watched" } }).catch(function () { return null; })
        : Promise.resolve(null);
      return remote.then(function () { return prev; });
    },

    /** Undo / return to queue. Restores the prior local state when a snapshot is given. */
    reopen: function (id, snapshot) {
      if (snapshot) {
        store.progress[id] = snapshot;
        saveStore(store);
        saveProgressStore(true);
      } else {
        var prev = store.progress[id] || {};
        recordLocal(id, { status: (prev.current_time_sec || 0) > 0 ? "in_progress" : "unread", completed_reason: null, completed_at: null });
      }
      if (mode === "live") {
        return request("/videos/" + encodeURIComponent(id) + "/reopen", { method: "POST" }).catch(function () { return null; });
      }
      return Promise.resolve(null);
    },

    setPlex: function (id, status) {
      var patch = { plex_status: status };
      if (status === "saved") patch.plex_saved_at = new Date().toISOString();
      recordLocal(id, patch);
    },

    /** Queue a max-quality archive into the Plex “X Videos” library. */
    archivePlex: function (id) {
      if (mode === "live") {
        return request("/videos/" + encodeURIComponent(id) + "/archive-plex", { method: "POST" }).then(function (j) {
          var st = (j && j.plex_status) || "queued";
          api.setPlex(id, st);
          return st;
        });
      }
      api.setPlex(id, "queued");
      return Promise.resolve("queued");
    },

    plexState: function (id) {
      if (mode === "live") {
        return request("/videos/" + encodeURIComponent(id) + "/plex").then(function (j) {
          var st = (j && j.plex_status) || "queued";
          api.setPlex(id, st);
          return st;
        }).catch(function () {
          return request("/videos/" + encodeURIComponent(id)).then(function (j) {
            var st = (j && j.plex_status) || "queued";
            api.setPlex(id, st);
            return st;
          });
        });
      }
      return Promise.resolve((store.progress[id] && store.progress[id].plex_status) || "none");
    },

    getSession: function () { return store.session; },
    setSession: function (s) { store.session = s; saveStore(store); },

    flushPending: function () {
      if (mode !== "live" || !store.pending || !store.pending.length) return Promise.resolve();
      var jobs = store.pending.splice(0, store.pending.length);
      saveStore(store);
      return jobs.reduce(function (p, job) {
        return p.then(function () {
          return request("/videos/" + encodeURIComponent(job.id) + "/progress", { method: "PATCH", body: job.body }).catch(function () { store.pending.push(job); });
        });
      }, Promise.resolve()).then(function () { saveStore(store); });
    },
    mediaUrl: function (url) {
      if (!url) return "";
      if (!/^https?:\/\//i.test(url) && url.indexOf("media/") !== 0) return "";
      if (mode !== "live" || url.indexOf("media/") === 0) return url;
      return base + "/media?url=" + encodeURIComponent(url);
    },
    setLastSyncAt: function (iso) { store.lastSyncAt = iso; saveStore(store); },
    _emit: emit
  };

  window.ReelAPI = api;
})();
