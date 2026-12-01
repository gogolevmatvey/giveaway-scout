import { afterEach, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
afterEach(() => { vi.unstubAllGlobals(); vi.restoreAllMocks(); vi.resetModules(); });

it("does not call native diagnostics or install observers and timers without the isolated profile config", async () => {
  vi.stubGlobal("window", {});
  const observer = vi.fn();
  vi.stubGlobal("MutationObserver", observer);
  const timer = vi.spyOn(globalThis, "setTimeout");
  const { previewDiagnostic } = await import("./preview-diagnostics");
  previewDiagnostic("frontend-history-event");
  expect(invoke).not.toHaveBeenCalled();
  expect(observer).not.toHaveBeenCalled();
  expect(timer).not.toHaveBeenCalled();
});
