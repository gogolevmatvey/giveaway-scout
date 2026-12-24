import type { i18n as I18n } from "i18next";
import { afterAll, beforeAll, expect, it, vi } from "vitest";
import type { SourceFailure } from "./api";
import { sourceFailureText, sourceName } from "./source-errors";

let instance: I18n;

beforeAll(async () => {
  vi.stubGlobal("navigator", { language: "ru-RU" });
  vi.stubGlobal("document", { documentElement: { lang: "" } });
  instance = (await import("./i18n")).default;
  await new Promise<void>((resolve) => {
    if (instance.isInitialized) resolve();
    else instance.once("initialized", () => resolve());
  });
});

afterAll(() => vi.unstubAllGlobals());

it.each([
  ["ru", "Страны магазинов", "Страна магазина Steam", "Получить на странице The Holiday Express"],
  ["en", "Store countries", "Steam store country", "Claim on the page for The Holiday Express"],
] as const)("names store countries and the claim page separately from the game title in %s", (lng, heading, steam, claim) => {
  const t = instance.getFixedT(lng);
  expect(t("storeCountries")).toBe(heading);
  expect(t("steamCountry")).toBe(steam);
  expect(t("epicGamesCountry")).toContain("Epic Games");
  expect(t("claimOnPage", { title: "The Holiday Express" })).toBe(claim);
});

it.each([
  ["ru", "Мобильные игры", "Мобильные устройства", "Дата и время", "Формат даты", "Формат времени", "Пример"],
  ["en", "Mobile games", "Mobile", "Date and time", "Date format", "Time format", "Example"],
] as const)("labels mobile notifications and date and time options in %s", (lng, games, mobile, title, date, time, example) => {
  const t = instance.getFixedT(lng);
  expect(t("mobileGamesNotifications")).toBe(games);
  expect(t("mobilePlatform")).toBe(mobile);
  expect(t("mobileGamesNotificationsHint")).toMatch(/Android.*iOS/);
  expect(t("dateTime")).toBe(title);
  expect(t("dateFormat")).toBe(date);
  expect(t("timeFormat")).toBe(time);
  expect(t("dateTimeExample")).toBe(example);
});

it.each([
  ["ru", "Дополнения (DLC)", "игровую библиотеку", "Фильтры магазинов действуют."],
  ["en", "Downloadable content (DLC)", "game library", "Store filters still apply."],
] as const)("uses matching mobile and DLC notification labels and store hints in %s", (lng, dlc, library, hint) => {
  const t = instance.getFixedT(lng);
  expect(t("dlcNotifications")).toBe(dlc);
  expect(t("dlcNotificationsHint")).toContain(library);
  for (const key of ["dlcNotificationsHint", "mobileGamesNotificationsHint"]) {
    expect(t(key)).toContain(hint);
  }
});

it.each([
  ["epicGamesStore", "epicCatalogUnavailable", "каталоге Epic Games Store", "Epic Games Store catalog"],
  ["epicGamesStore", "epicCatalogRegionUnverified", "выбранной стране", "selected country"],
  ["gamerPower", "dlcFeedUnavailable", "раздачи дополнений", "DLC giveaways"],
  ["freeSteamKeys", "dlcFeedUnavailable", "раздачи дополнений", "DLC giveaways"],
] as const)("identifies the affected %s feed for %s", (source, code, ru, en) => {
  const failure: SourceFailure = { source, reason: { code }, message: "RAW_DIAGNOSTIC" };
  expect(sourceFailureText(failure, instance.getFixedT("ru"))).toContain(ru);
  expect(sourceFailureText(failure, instance.getFixedT("en"))).toContain(en);
});

it.each([
  ["ru", "Уровни журналирования", ["Ошибки", "Предупреждения", "События приложения", "Данные для отладки"], /после сохранения/i],
  ["en", "Log levels", ["Errors", "Warnings", "App events", "Debug details"], /you save/i],
] as const)("labels all log levels and explains when changes take effect in %s", (lng, title, labels, save) => {
  const t = instance.getFixedT(lng);
  expect(t("logLevels")).toBe(title);
  expect(["error", "warn", "info", "debug"].map(level => t(`logLevelLabels.${level}`))).toEqual(labels);
  expect(t("logLevelsHint")).toMatch(save);
  expect(t("logLevelsOffHint")).toMatch(save);
});

it.each([
  ["ru", { code: "zerosConnectionLimit" }, "Zeros отклонил подключение"],
  ["en", { code: "zerosConnectionLimit" }, "Zeros rejected the connection"],
  ["ru", { code: "timeout" }, "не ответил вовремя"],
  ["en", { code: "timeout" }, "did not respond in time"],
  ["ru", { code: "connection" }, "Ошибка соединения с источником"],
  ["en", { code: "connection" }, "Connection to the source failed"],
  ["ru", { code: "invalidFeed" }, "Не удалось распознать список раздач."],
  ["en", { code: "invalidFeed" }, "The giveaway list could not be recognized."],
  ["ru", { code: "http", status: 503 }, "ошибку HTTP 503"],
  ["en", { code: "http", status: 503 }, "returned HTTP 503"],
  ["ru", { code: "http", status: 429 }, "ограничил число запросов"],
  ["en", { code: "http", status: 429 }, "limited the number of requests"],
] as const)("source errors in %s use structured reason %o", (lng, reason, expected) => {
  const failure: SourceFailure = { source: "zeros", message: "RAW_DIAGNOSTIC <script>server text</script>", reason };
  const text = sourceFailureText(failure, instance.getFixedT(lng));
  expect(text).not.toContain("Zeros:");
  expect(text).toContain(expected);
  expect(text).not.toContain(failure.message);
});

it.each(["ru", "en"] as const)("unknown and incomplete failure summaries in %s do not interpret diagnostic text", lng => {
  for (const reason of [undefined, null, {code:"futureError"}, {code:"unknown"},
    ...[undefined, NaN, 99, 600, 429.5, "503"].map(status => ({code:"http",status}))]) {
    const failure = { source:"gamesForFarm", message:"RAW_DIAGNOSTIC",reason } as SourceFailure;
    expect(sourceFailureText(failure,instance.getFixedT(lng)))
      .toBe(instance.t("sourceErrorUnknown",{lng}));
  }
});

it.each([
  ["freeSteamKeys", "FreeSteamKeys"], ["FreeSteamKeys", "FreeSteamKeys"],
  ["gamerPower", "GamerPower"], ["GamerPower", "GamerPower"],
  ["epicGamesStore", "Epic Games Store"], ["EpicGamesStore", "Epic Games Store"],
  ["steamDb", "SteamDB"], ["SteamDB", "SteamDB"],
  ["fanatical", "Fanatical"], ["Fanatical", "Fanatical"],
])("displays the source name for %s records", (source, expected) => {
  expect(sourceName(source)).toBe(expected);
});

it.each(["ru", "en"] as const)("FreeSteamKeys failures in %s use the localized structured reason", lng => {
  const failure: SourceFailure = {
    source: "freeSteamKeys", message: "RAW_DIAGNOSTIC", reason: {code: "http", status: 429},
  };
  expect(sourceFailureText(failure, instance.getFixedT(lng)))
    .toBe(instance.t("sourceErrorRateLimit", {lng, status: 429}));
});

it.each(["ru", "en"] as const)("source summaries in %s do not replace errors with connection or retry advice", lng => {
  for (const reason of [{ code: "connection" }, { code: "timeout" }, { code: "invalidFeed" }, { code: "http", status: 503 }, { code: "http", status: 429 }] as const) {
    const failure: SourceFailure = { source: "gamesForFarm", message: "actual cause", reason };
    expect(sourceFailureText(failure, instance.getFixedT(lng)))
      .not.toMatch(/Проверьте соединение|Повторите|Возможно|Check your connection|Try again|may have/i);
  }
});

it.each(["ru", "en"] as const)("localized errors in %s leave the original diagnostic unchanged", lng => {
  const message = "https://freeanywhere.net/: error sending request: connection reset by peer (os error 10054)\r\n<script>server text</script>\u001b[31m\u0000";
  const failure: SourceFailure = Object.freeze({ source: "gamesForFarm", message, reason: Object.freeze({ code: "connection" }) });
  expect(sourceFailureText(failure, instance.getFixedT(lng))).toBe(instance.t("sourceErrorConnection", {lng}));
  expect(failure.message).toBe(message);
});

it.each([
  ["ru", 0, "Создано уведомлений: 0"],
  ["ru", 3, "Создано уведомлений: 3"],
  ["en", 0, "Notifications created: 0"],
  ["en", 3, "Notifications created: 3"],
] as const)("initial synchronization status in %s reports %i notifications", (lng, count, expected) => {
  expect(instance.t("checkBaselineReady", { lng, count })).toContain(expected);
});
