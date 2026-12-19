import type { AppSettings } from "./api";

type DateTimeFormats = Pick<AppSettings, "dateFormat" | "timeFormat">;

function twoDigits(value: number): string {
  return String(value).padStart(2, "0");
}

function formatDate(local: Date, format: DateTimeFormats["dateFormat"]): string {
  const day = local.getDate();
  const month = local.getMonth() + 1;
  const year = String(local.getFullYear()).padStart(4, "0");
  switch (format) {
    case "dmy": return `${twoDigits(day)}.${twoDigits(month)}.${year}`;
    case "mdy": return `${month}/${day}/${year}`;
    case "ymd": return `${year}-${twoDigits(month)}-${twoDigits(day)}`;
  }
}

function formatTime(local: Date, format: DateTimeFormats["timeFormat"]): string {
  const hour = local.getHours();
  const minutes = twoDigits(local.getMinutes());
  return format === "h12"
    ? `${hour % 12 || 12}:${minutes} ${hour < 12 ? "AM" : "PM"}`
    : `${twoDigits(hour)}:${minutes}`;
}

export function formatDateTime(value: string | Date, formats: DateTimeFormats | undefined): string {
  // History may arrive before the first settings snapshot.
  if (!formats) return "—";
  const local = typeof value === "string" ? new Date(value) : value;
  if (Number.isNaN(local.getTime())) return "—";
  return `${formatDate(local, formats.dateFormat)}, ${formatTime(local, formats.timeFormat)}`;
}
