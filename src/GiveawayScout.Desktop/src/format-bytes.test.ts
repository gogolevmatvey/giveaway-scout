import { describe, expect, it } from "vitest";
import { formatBytes } from "./format-bytes";

describe("formatBytes", () => {
  it.each([
    [0, "0 Б", "0 B"],
    [999, "999 Б", "999 B"],
    [1_000, "1 КБ", "1 KB"],
    [1_001, "1 КБ", "1 KB"],
    [1_024, "1 КБ", "1 KB"],
    [1_500, "1,5 КБ", "1.5 KB"],
    [8_192, "8,2 КБ", "8.2 KB"],
    [999_949, "999,9 КБ", "999.9 KB"],
    [999_950, "1\u00a0000 КБ", "1,000 KB"],
    [999_999, "1\u00a0000 КБ", "1,000 KB"],
    [1_000_000, "1 МБ", "1 MB"],
    [1_000_001, "1 МБ", "1 MB"],
    [1_500_000, "1,5 МБ", "1.5 MB"],
    [1_572_864, "1,6 МБ", "1.6 MB"],
    [999_999_999, "1\u00a0000 МБ", "1,000 MB"],
    [1_000_000_000, "1 ГБ", "1 GB"],
    [1_000_000_001, "1 ГБ", "1 GB"],
    [1_500_000_000, "1,5 ГБ", "1.5 GB"],
    [1_000_000_000_000, "1\u00a0000 ГБ", "1,000 GB"],
  ] as const)("chooses the decimal unit for %i bytes before rounding", (bytes, ru, en) => {
    expect(formatBytes(bytes, "ru")).toBe(ru);
    expect(formatBytes(bytes, "en")).toBe(en);
  });

  it("uses localized separators for regional language codes", () => {
    expect(formatBytes(9_900_000, "ru-RU")).toBe("9,9 МБ");
    expect(formatBytes(9_900_000, "en-US")).toBe("9.9 MB");
  });
});
