// Best-effort PWA offline support; plain-HTTP LAN origins reject registration
// even when the API is present.
export function registerServiceWorker(): void {
  if (!("serviceWorker" in navigator) || !window.isSecureContext) {
    return;
  }
  // Register after load so the SW install never competes with first paint.
  window.addEventListener("load", () => {
    navigator.serviceWorker.register("/sw.js").catch(() => {
      // Swallow: offline support is optional, nothing else depends on it.
    });
  });
}
