import { invoke } from "@tauri-apps/api/core";

interface PreviewDiagnosticConfig { token: string; ttlSeconds: number }
declare global {
  interface Window { __GIVEAWAY_SCOUT_PREVIEW_DIAGNOSTIC__?: PreviewDiagnosticConfig }
}

// Only an opted-in, validated ui-tests profile injects this value before page JS.
// Production builds have no diagnostic IPC calls, observers, or timers.
const config = typeof window === "undefined" ? undefined : window.__GIVEAWAY_SCOUT_PREVIEW_DIAGNOSTIC__;
const started = performance.now();
const deadline = started + (config?.ttlSeconds ?? 0) * 1_000;

export function previewDiagnosticsActive(): boolean {
  return config !== undefined && performance.now() < deadline;
}

export function previewDiagnostic(stage: string, details: Record<string, unknown> = {}) {
  if (!config || !previewDiagnosticsActive()) return;
  void invoke("record_preview_diagnostic", {
    token: config.token,
    stage,
    details: {
      ...details,
      clientUtc: new Date().toISOString(),
      clientElapsedMs: performance.now() - started,
      visibility: document.visibilityState,
      focused: document.hasFocus(),
    },
  }).catch(() => { /* Diagnostics cannot alter application behavior on failure. */ });
}

if (config) {
  const visibility = () => previewDiagnostic("frontend-visibility-changed");
  const focused = () => previewDiagnostic("frontend-focus-changed");
  document.addEventListener("visibilitychange", visibility);
  window.addEventListener("focus", focused);
  window.addEventListener("blur", focused);
  let previousDom = "";
  const observer = new MutationObserver(() => {
    const first = document.querySelector<HTMLElement>("[data-notification-id]");
    const snapshot = JSON.stringify([first?.dataset.notificationId ?? null, first?.textContent ?? null]);
    if (snapshot === previousDom) return;
    previousDom = snapshot;
    if (first) performance.mark("giveaway-scout-history-dom");
    previewDiagnostic("frontend-dom-committed", {
      domFirstId: first?.dataset.notificationId ?? null,
      domFirstText: first?.textContent?.slice(0, 300) ?? null,
    });
  });
  observer.observe(document.documentElement, { childList: true, subtree: true, characterData: true });
  previewDiagnostic("frontend-diagnostic-ready");
  // One cleanup deadline, never a heartbeat or a rendering/refresh loop.
  setTimeout(() => {
    observer.disconnect();
    document.removeEventListener("visibilitychange", visibility);
    window.removeEventListener("focus", focused);
    window.removeEventListener("blur", focused);
  }, config.ttlSeconds * 1_000);
}
