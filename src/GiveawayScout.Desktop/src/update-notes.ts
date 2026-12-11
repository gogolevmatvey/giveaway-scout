import type { UpdateCandidate } from "./api";

export function releaseNotesForLanguage(candidate: UpdateCandidate, language: string): string {
  const code = language.trim().toLowerCase().split(/[-_]/, 1)[0];
  if (code === "ru" || code === "en") {
    const translated = candidate.notesByLanguage?.[code];
    if (typeof translated === "string" && translated.trim()) return translated;
  }
  return candidate.notes;
}
