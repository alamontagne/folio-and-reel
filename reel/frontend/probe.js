(function () {
  var base = window.X_TO_WATCH_API_BASE;
  if (base === undefined) {
    var meta = document.querySelector('meta[name="reel-api-base"]');
    if (meta && meta.content) base = meta.content;
  }
  if (base === null || base === false) { window.__reelProbe = Promise.resolve(null); return; }
  if (typeof base !== "string" || !base) base = "/api";
  base = base.replace(/\/+$/, "");
  function once() {
    var ctrl = typeof AbortController !== "undefined" ? new AbortController() : null;
    var timer = setTimeout(function () { if (ctrl) ctrl.abort(); }, 2500);
    return fetch(base + "/health", { signal: ctrl ? ctrl.signal : undefined, headers: { Accept: "application/json" }, credentials: "include" })
      .then(function (r) {
        clearTimeout(timer);
        if (!r.ok) return null;
        return r.text().then(function (t) {
          try { var j = JSON.parse(t); return j && j.status === "ok" ? { base: base, health: j } : null; } catch (e) { return null; }
        });
      })
      .catch(function () { clearTimeout(timer); return null; });
  }
  window.__reelProbe = once().then(function (res) {
    if (res) return res;
    return new Promise(function (r) { setTimeout(r, 400); }).then(once);
  });
})();
