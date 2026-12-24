import { describe, expect, it } from "vitest";
import type { NotificationRecord } from "./api";
import { detectedSources, notificationDetectorNames, notificationOriginName, notificationStoreAndOrigin, sourceCatalog } from "./history";

const labels = ["Unknown platform", "Unknown source", "Mobile"] as const;

const merged: NotificationRecord = {
  id: "merged", trackingKey: "fsk:1", campaignId: "givee:123", source: "freeSteamKeys",
  originSource: "giveeClub", originName: "Givee Club", detectedSources: ["freeSteamKeys", "giveeClub"],
  store: "steam", title: "Приключение ONE", kind: "giveaway", isDlc: false, url: "https://givee.club/ru/event/123",
  receivedAtUtc: "2026-11-07T07:00:00Z", readAtUtc: null, deliveryState: "pending", deliveryAttempts: 0, lastDeliveryError: null,
};
const other: NotificationRecord = { ...merged, id: "other", title: "Different ONE", source: "gamesForFarm", originSource: "gamesForFarm", originName: "Games for Farm", detectedSources: ["gamesForFarm"], store: "unknown", readAtUtc: "2026-11-07T08:00:00Z" };

describe("campaign history", () => {
  it("lists sources in the product priority order", () => {
    expect(sourceCatalog.map(source => source.source)).toEqual(["freeSteamKeys", "giveeClub", "gamesForFarm", "zeros", "gamerPower", "epicGamesStore", "steamDb", "fanatical"]);
  });
  it("shows the known campaign origin and omits attribution to detectors", () => {
    expect(notificationOriginName(merged)).toBe("Givee Club");
    expect(notificationDetectorNames(merged)).toBeNull();
    expect(notificationDetectorNames({ ...merged, detectedSources: ["freeSteamKeys"] })).toBeNull();
    expect(notificationDetectorNames({ ...merged, originSource: null })).toBeNull();
    expect(detectedSources(merged)).toEqual(["freeSteamKeys", "giveeClub"]);
    expect(notificationDetectorNames(other)).toBeNull();
  });
  it("keeps attribution out of Fanatical captions while preserving the original feeds", () => {
    const direct = { ...merged, source: "fanatical", originSource: "fanatical", originName: "Fanatical",
      detectedSources: ["fanatical"] } satisfies NotificationRecord;
    expect(notificationStoreAndOrigin(direct, ...labels)).toBe("Steam · Fanatical");
    expect(notificationDetectorNames(direct)).toBeNull();
    expect(notificationDetectorNames({ ...direct, detectedSources: ["freeSteamKeys", "gamerPower", "fanatical"] })).toBeNull();
    const indirect = { ...direct, source: "gamerPower", originSource: null, detectedSources: ["freeSteamKeys", "gamerPower"] } satisfies NotificationRecord;
    expect(notificationStoreAndOrigin(indirect, ...labels)).toBe("Steam · Fanatical");
    expect(notificationDetectorNames(indirect)).toBeNull();
    expect(detectedSources(indirect)).toEqual(["freeSteamKeys", "gamerPower"]);
  });
  it.each(sourceCatalog)("recognizes $name even when only the origin name was saved", ({ name }) => {
    expect(notificationDetectorNames({ ...merged, originSource: null, originName: name })).toBeNull();
  });
  it("shows detector attribution for an external campaign origin", () => {
    const external = { ...merged, originSource: null, originName: "Gleam" };
    expect(notificationOriginName(external)).toBe("Gleam");
    expect(notificationDetectorNames(external)).toBe("FreeSteamKeys, Givee Club");
  });
  it("preserves an external origin and ignores unrecognized historical detectors", () => {
    const record = { ...merged, originSource: null, originName: "Gleam",
      detectedSources: ["retiredFeed", "gamerPower"] as NotificationRecord["detectedSources"] };
    expect(notificationOriginName(record)).toBe("Gleam");
    expect(detectedSources(record)).toEqual(["gamerPower"]);
    expect(notificationDetectorNames(record)).toBe("GamerPower");
  });
  it("leaves an unrecognized source-only historical row without an origin label", () => {
    const legacy = { ...merged, source: "retiredFeed", originSource: null, originName: null, detectedSources: undefined };
    expect(notificationOriginName(legacy)).toBeNull();
    expect(notificationDetectorNames(legacy)).toBeNull();
  });
  it("supports older PascalCase source-only notification records", () => {
    const legacy = { ...merged, source: "FreeSteamKeys", originName: undefined, originSource: undefined, detectedSources: undefined };
    expect(detectedSources(legacy)).toEqual(["freeSteamKeys"]);
    expect(notificationDetectorNames(legacy)).toBeNull();
    expect(notificationOriginName(legacy)).toBe("FreeSteamKeys");
  });
  it("shows GamerPower when a giveaway has no other identified origin", () => {
    const gamerPower = { ...merged, source: "gamerPower", originSource: null, originName: null, detectedSources: ["gamerPower"] } satisfies NotificationRecord;
    expect(notificationOriginName(gamerPower)).toBe("GamerPower");
    expect(notificationDetectorNames(gamerPower)).toBeNull();
    expect(notificationStoreAndOrigin({ ...gamerPower, isDlc: true }, ...labels)).toBe("Steam · DLC · GamerPower");
    expect(notificationStoreAndOrigin({ ...gamerPower, isDlc: true, mobilePlatforms: "android" }, ...labels))
      .toBe("Steam · Android · DLC · GamerPower");
  });
  it("uses one store label for an official Epic offer discovered by an aggregator", () => {
    const epic = { ...merged, source: "gamerPower", originSource: "epicGamesStore", originName: "Epic Games Store",
      detectedSources: ["gamerPower", "epicGamesStore"], store: "epicGames" } satisfies NotificationRecord;
    expect(notificationStoreAndOrigin(epic, ...labels)).toBe("Epic Games Store");
    expect(notificationStoreAndOrigin({ ...epic, mobilePlatforms: "both" }, ...labels)).toBe("Epic Games Store · Android, iOS");
    expect(notificationStoreAndOrigin({ ...epic, isDlc: true }, ...labels)).toBe("Epic Games Store · DLC");
    expect(notificationDetectorNames(epic)).toBeNull();
  });
  it("uses one store label for a legacy Epic source-only record", () => {
    const epic = { ...merged, source: "EpicGamesStore", originSource: null, originName: null,
      detectedSources: undefined, store: "epicGames" } satisfies NotificationRecord;
    expect(notificationStoreAndOrigin(epic, ...labels)).toBe("Epic Games Store");
    expect(notificationDetectorNames(epic)).toBeNull();
  });
  it("keeps the store and the origin on aggregator offers", () => {
    const gamerPower = { ...merged, source: "gamerPower", originSource: null, originName: null, store: "epicGames" } satisfies NotificationRecord;
    expect(notificationStoreAndOrigin(gamerPower, ...labels)).toBe("Epic Games · GamerPower");
    expect(notificationStoreAndOrigin(merged, ...labels)).toBe("Steam · Givee Club");
    expect(notificationStoreAndOrigin(other, ...labels)).toBe("Unknown platform · Games for Farm");
  });
  it.each([
    ["epicGames", "both", "Epic Games · Android, iOS · GamerPower"],
    ["epicGames", "none", "Epic Games · GamerPower"],
    ["unknown", "android", "Android · GamerPower"],
    ["unknown", "ios", "iOS · GamerPower"],
    ["unknown", "both", "Android, iOS · GamerPower"],
    ["unknown", "mobile", "Mobile · GamerPower"],
  ] as const)("shows confirmed devices with store %s and device scope %s", (store, mobilePlatforms, expected) => {
    const record = { ...merged, source: "gamerPower", originSource: null, originName: null, store, mobilePlatforms };
    expect(notificationStoreAndOrigin(record, ...labels)).toBe(expected);
  });
});
