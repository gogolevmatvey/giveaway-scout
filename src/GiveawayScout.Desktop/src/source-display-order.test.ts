import { describe, expect, it } from "vitest";
import type { GiveawaySource } from "./api";
import { moveSource, orderedSources, saveSourceOrder, sourceOrderHasChanges } from "./source-display-order";

const defaults: GiveawaySource[] = [
  "steamDb", "freeSteamKeys", "gamerPower", "giveeClub", "gamesForFarm", "zeros", "fanatical", "epicGamesStore",
];

describe("source display order", () => {
  it("uses the same priorities for missing and reset values", () => {
    expect(orderedSources().map(item => item.source)).toEqual(defaults);
    expect(orderedSources([]).map(item => item.source)).toEqual(defaults);
  });

  it("skips unknown and repeated IDs and appends remaining sources in default order", () => {
    const preferred = ["zeros", "legacy" as GiveawaySource, "zeros", "giveeClub"] as const;
    expect(orderedSources(preferred).map(item => item.source))
      .toEqual(["zeros", "giveeClub", "steamDb", "freeSteamKeys", "gamerPower", "gamesForFarm", "fanatical", "epicGamesStore"]);
  });

  it("appends Fanatical without rewriting an older profile's order", () => {
    const saved = defaults.filter(source => source !== "fanatical").reverse();
    const displayed = orderedSources(saved).map(item => item.source);
    expect(displayed).toEqual([...saved, "fanatical"]);
    expect(sourceOrderHasChanges(saved, displayed)).toBe(false);
    expect(saveSourceOrder(displayed, saved)).toEqual(saved);
  });

  it("preserves a partial override when the displayed order returns to its baseline", () => {
    const saved: GiveawaySource[] = ["zeros"];
    const displayed = orderedSources(saved).map(({ source }) => source);
    expect(sourceOrderHasChanges(saved, displayed)).toBe(false);
    expect(saveSourceOrder(displayed, saved)).toEqual(saved);
  });

  it("distinguishes explicit reset from moving back to a default-equivalent override", () => {
    const saved: GiveawaySource[] = ["steamDb"];
    const displayed = orderedSources(saved).map(({ source }) => source);
    expect(sourceOrderHasChanges(saved, displayed)).toBe(false);
    expect(saveSourceOrder(displayed, saved)).toEqual(saved);
    expect(sourceOrderHasChanges(saved, [])).toBe(true);
    expect(saveSourceOrder([], saved)).toEqual([]);
  });

  it("moves a source without mutating the input and clears a new override at defaults", () => {
    const moved = moveSource(defaults, "steamDb", defaults.length - 1);
    expect(moved).toEqual([...defaults.slice(1), "steamDb"]);
    expect(defaults[0]).toBe("steamDb");
    if (!moved) throw new Error("Expected a reordered list");
    expect(saveSourceOrder(moved)).toEqual(moved);
    const reverted = moveSource(moved, "steamDb", 0);
    if (!reverted) throw new Error("Expected a reverted list");
    expect(saveSourceOrder(reverted)).toEqual([]);
    expect(moveSource(defaults, "steamDb", -1)).toBeNull();
    expect(moveSource(defaults, "steamDb", 0)).toBeNull();
  });
});
