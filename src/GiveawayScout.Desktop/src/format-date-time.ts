export function formatDateTime(value: string, language: string): string {
  return new Date(value).toLocaleString(language.startsWith("ru") ? "ru-RU" : "en-US", {
    dateStyle: "short",
    timeStyle: "short",
  });
}
