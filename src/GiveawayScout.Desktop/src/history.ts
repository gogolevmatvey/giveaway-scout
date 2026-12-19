import type { GiveawaySource, NotificationRecord } from "./api";
import { sourceName } from "./source-errors";

export const sourceCatalog = [
  { source: "freeSteamKeys", name: "FreeSteamKeys", descriptionKey: "freeSteamKeysDescription", settingKey: "freeSteamKeysEnabled" },
  { source: "giveeClub", name: "Givee Club", descriptionKey: "giveeClubDescription", settingKey: "giveeClubEnabled" },
  { source: "gamesForFarm", name: "Games for Farm", descriptionKey: "gamesForFarmDescription", settingKey: "gamesForFarmEnabled" },
  { source: "zeros", name: "Zeros", descriptionKey: "zerosDescription", settingKey: "zerosEnabled" },
  { source: "gamerPower", name: "GamerPower", descriptionKey: "gamerPowerDescription", settingKey: "gamerPowerEnabled" },
  { source: "epicGamesStore", name: "Epic Games Store", descriptionKey: "epicGamesStoreDescription", settingKey: "epicGamesStoreEnabled" },
  { source: "steamDb", name: "SteamDB", descriptionKey: "steamDbDescription", settingKey: "steamDbEnabled" },
  { source: "fanatical", name: "Fanatical", descriptionKey: "fanaticalDescription", settingKey: "fanaticalEnabled" },
] as const;

export function normalizeSource(source: string): GiveawaySource | null {
  const name = source.replace(/\s+/g, "").toLowerCase();
  return sourceCatalog.find(item => item.source.toLowerCase() === name || item.name.replace(/\s+/g, "").toLowerCase() === name)?.source ?? null;
}

export function detectedSources(notification: NotificationRecord): GiveawaySource[] {
  const detectors = notification.detectedSources?.map(normalizeSource).filter(source => source !== null) ?? [];
  if (detectors.length) return detectors;
  const legacySource = normalizeSource(notification.source);
  return legacySource ? [legacySource] : [];
}

export function notificationOriginName(notification: NotificationRecord): string | null {
  const source = normalizeSource(notification.originSource ?? notification.source);
  return notification.originName || (source ? sourceName(source) : null);
}

const storeNames: Partial<Record<NotificationRecord["store"], string>> = {
  steam: "Steam",
  epicGames: "Epic Games",
  gog: "GOG",
};

const mobileNames = {
  none: null,
  android: "Android",
  ios: "iOS",
  both: "Android, iOS",
};

export function notificationStoreAndOrigin(
  notification: NotificationRecord,
  unknownPlatform: string,
  unknownSource: string,
  mobilePlatform: string,
): string {
  const devices = notification.mobilePlatforms === "mobile"
    ? mobilePlatform
    : mobileNames[notification.mobilePlatforms ?? "none"];
  const source = normalizeSource(notification.originSource ?? notification.source);
  if (source === "epicGamesStore") return [sourceName(source), devices].filter(Boolean).join(" · ");

  const platform = storeNames[notification.store] ?? (devices ? null : unknownPlatform);
  const origin = notificationOriginName(notification) ?? unknownSource;
  return [platform, devices, origin].filter(Boolean).join(" · ");
}

export function notificationDetectorNames(notification: NotificationRecord): string | null {
  const origin = notification.originSource ?? normalizeSource(notificationOriginName(notification) ?? "");
  if (origin && origin !== "fanatical") return null;
  return detectedSources(notification).filter(source => source !== origin).map(sourceName).join(", ") || null;
}
