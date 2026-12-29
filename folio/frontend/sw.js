/* To-read PWA service worker — app-shell cache, network-first for API. */
const VERSION = "folio-v6-focus";
const SHELL = [
  "./",
  "./index.html",
  "./app.css?v=v6",
  "./api.js?v=v6",
  "./app.js?v=v6",
  "./manifest.webmanifest",
  "./assets/icon.svg",
  "./assets/icon-192.png",
  "./assets/icon-512.png",
  "./assets/apple-touch-icon.png",
];

self.addEventListener("install", (event) => {
  event.waitUntil(caches.open(VERSION).then((c) => c.addAll(SHELL)).then(() => self.skipWaiting()));
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches.keys()
      .then((keys) => Promise.all(keys.filter((k) => k !== VERSION && k !== VERSION + "-fonts").map((k) => caches.delete(k))))
      .then(() => self.clients.claim())
  );
});

self.addEventListener("fetch", (event) => {
  const req = event.request;
  if (req.method !== "GET") return;
  const url = new URL(req.url);

  // API calls: always go to the network; never serve stale bookmark state.
  if (url.pathname.includes("/api/")) return;

  // Fonts: cache-first so the reader keeps its typography offline.
  if (url.hostname === "fonts.googleapis.com" || url.hostname === "fonts.gstatic.com") {
    event.respondWith(
      caches.open(VERSION + "-fonts").then(async (cache) => {
        const hit = await cache.match(req);
        if (hit) return hit;
        try {
          const res = await fetch(req);
          if (res.ok || res.type === "opaque") cache.put(req, res.clone());
          return res;
        } catch (e) {
          return hit || Response.error();
        }
      })
    );
    return;
  }

  if (url.origin !== self.location.origin) return;

  // Versioned shell assets: stale-while-revalidate. HTML stays network-first.
  const versioned = url.searchParams.get("v");
  event.respondWith(
    caches.open(VERSION).then(async (cache) => {
      const cached = await cache.match(req);
      const fetching = fetch(req)
        .then((res) => {
          if (res.ok) cache.put(req, res.clone());
          return res;
        })
        .catch(() => null);
      if (versioned && cached) {
        fetching.catch(() => {});
        return cached;
      }
      const fresh = await fetching;
      if (fresh) return fresh;
      if (cached) return cached;
      if (req.mode === "navigate") return caches.match("./index.html");
      return Response.error();
    })
  );
});
