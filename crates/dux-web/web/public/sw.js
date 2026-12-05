// Offline fallback only: the app bundle is embedded in the Rust binary and
// cannot be cached without drifting from the live WebSocket protocol.

// Changing offline.html requires bumping this key so the browser re-runs install.
const CACHE = "dux-offline-v3";
const OFFLINE_URL = "/offline.html";

self.addEventListener("install", (event) => {
  event.waitUntil(
    // Bypass the HTTP cache so install does not store a stale offline page.
    caches
      .open(CACHE)
      .then((cache) => cache.add(new Request(OFFLINE_URL, { cache: "reload" }))),
  );
  self.skipWaiting();
});

self.addEventListener("activate", (event) => {
  event.waitUntil(
    caches
      .keys()
      .then((keys) =>
        Promise.all(keys.filter((k) => k !== CACHE).map((k) => caches.delete(k))),
      )
      .then(() => self.clients.claim()),
  );
});

self.addEventListener("fetch", (event) => {
  if (event.request.mode !== "navigate") {
    return;
  }
  event.respondWith(
    fetch(event.request).catch(() =>
      // A failed install leaves no cached page; fall back to a network error
      // rather than passing undefined to respondWith.
      caches.match(OFFLINE_URL).then((cached) => cached ?? Response.error()),
    ),
  );
});
