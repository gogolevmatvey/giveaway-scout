import { describe, expect, it } from "vitest";
import { formatDateTime } from "./format-date-time";

describe("local date and time", () => {
  const example = new Date(2026, 0, 9, 18, 5);

  it.each([
    ["dmy", "h24", "09.01.2026, 18:05"],
    ["dmy", "h12", "09.01.2026, 6:05 PM"],
    ["mdy", "h24", "1/9/2026, 18:05"],
    ["mdy", "h12", "1/9/2026, 6:05 PM"],
    ["ymd", "h24", "2026-01-09, 18:05"],
    ["ymd", "h12", "2026-01-09, 6:05 PM"],
  ] as const)("uses %s and %s for the preview and stored UTC timestamps", (dateFormat, timeFormat, expected) => {
    const formats = { dateFormat, timeFormat };
    expect(formatDateTime(example, formats)).toBe(expected);
    expect(formatDateTime(example.toISOString(), formats)).toBe(expected);
  });

  it.each([
    [0, "00:05", "12:05 AM"],
    [1, "01:05", "1:05 AM"],
    [12, "12:05", "12:05 PM"],
    [23, "23:05", "11:05 PM"],
  ] as const)("formats local hour %i with the correct day and period", (hour, clock24, clock12) => {
    const utc = new Date(2026, 11, 31, hour, 5, 59).toISOString();
    expect(formatDateTime(utc, { dateFormat: "dmy", timeFormat: "h24" })).toBe(`31.12.2026, ${clock24}`);
    expect(formatDateTime(utc, { dateFormat: "mdy", timeFormat: "h12" })).toBe(`12/31/2026, ${clock12}`);
  });

  it("uses the zone offset on each event date, including summer and winter", () => {
    for (const month of [0, 6]) {
      const utc = new Date(2026, month, 9, 0, 15).toISOString();
      expect(formatDateTime(utc, { dateFormat: "mdy", timeFormat: "h24" })).toBe(`${month + 1}/9/2026, 00:15`);
    }
  });

  it("does not display guessed dates when settings are loading or the date is invalid", () => {
    expect(formatDateTime(example, undefined)).toBe("—");
    expect(formatDateTime("invalid", { dateFormat: "ymd", timeFormat: "h24" })).toBe("—");
  });
});
