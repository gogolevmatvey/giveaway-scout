const decimalBase = 1_000;

export function formatBytes(bytes: number, language: string): string {
  const russian = language.startsWith("ru");
  const locale = russian ? "ru-RU" : "en-US";
  if (bytes < decimalBase) return `${bytes} ${russian ? "Б" : "B"}`;
  const units = russian ? ["КБ", "МБ", "ГБ"] : ["KB", "MB", "GB"];
  let divisor = decimalBase;
  let unitIndex = 0;
  while (bytes >= divisor * decimalBase && unitIndex < units.length - 1) {
    divisor *= decimalBase;
    unitIndex += 1;
  }
  return `${new Intl.NumberFormat(locale, { maximumFractionDigits: 1 }).format(bytes / divisor)} ${units[unitIndex]}`;
}
