(function () {
  var base = window.X_TO_READ_API_BASE;
  if (base === undefined) {
    var meta = document.querySelector('meta[name="folio-api-base"]');
    if (meta && meta.content) base = meta.content;
  }
  if (base === null || base === false) { window.__folioProbe = Promise.resolve(null); return; }
  if (typeof base !== "string" || !base) base = "/api";
  base = base.replace(/\/+$/, "");
  function once() {
    var ctrl = typeof AbortController !== "undefined" ? new AbortController() : null;
    var timer = setTimeout(function () { if (ctrl) ctrl.abort(); }, 2500);
    return fetch(base + "/health", { signal: ctrl ? ctrl.signal : undefined, headers: { Accept: "application/json" }, credentials: "include" })
      .then(function (r) {
        clearTimeout(timer);
        var ct = r.headers.get("content-type") || "";
        if (!r.ok || ct.indexOf("json") === -1) return null;
        return r.json().then(function (j) { return j && j.status === "ok" ? { base: base, health: j } : null; }).catch(function () { return null; });
      })
      .catch(function () { clearTimeout(timer); return null; });
  }
  window.__folioProbe = once().then(function (res) {
    if (res) return res;
    return new Promise(function (r) { setTimeout(r, 400); }).then(once);
  });
})();
