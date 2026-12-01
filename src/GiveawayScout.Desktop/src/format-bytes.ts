export function formatBytes(bytes: number, language: string): string {
  const locale = language.startsWith("ru") ? "ru-RU" : "en-US";
  if (bytes < 1_024) return `${bytes} ${language.startsWith("ru") ? "Б" : "B"}`;
  const units = language.startsWith("ru")
    ? ["КБ", "МБ", "ГБ"]
    : ["KB", "MB", "GB"];
  let value = bytes / 1_024;
  let unitIndex = 0;
  while (value >= 1_024 && unitIndex < units.length - 1) {
    value /= 1_024;
    unitIndex += 1;
  }
  return `${new Intl.NumberFormat(locale, { maximumFractionDigits: 1 }).format(value)} ${units[unitIndex]}`;
}
