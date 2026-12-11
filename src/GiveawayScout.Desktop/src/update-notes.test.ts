import { describe, expect, it } from "vitest";
import type { UpdateCandidate } from "./api";
import { releaseNotesForLanguage } from "./update-notes";

const candidate: UpdateCandidate = {
  token: "same-candidate",
  version: "2.0.0",
  notes: "# Legacy notes",
};

describe("update release notes language", () => {
  it("uses the current base language with the same update candidate", () => {
    const translated = { ...candidate, notesByLanguage: { ru: "# Обновление", en: "# Update" } };
    expect(releaseNotesForLanguage(translated, "ru-RU")).toBe("# Обновление");
    expect(releaseNotesForLanguage(translated, "en-US")).toBe("# Update");
    expect(releaseNotesForLanguage(translated, "de-DE")).toBe(candidate.notes);
  });

  it("uses the legacy notes when the requested translation is missing or blank", () => {
    expect(releaseNotesForLanguage(candidate, "ru")).toBe(candidate.notes);
    expect(releaseNotesForLanguage({ ...candidate, notesByLanguage: { en: "# Update" } }, "ru")).toBe(candidate.notes);
    expect(releaseNotesForLanguage({ ...candidate, notesByLanguage: { ru: " \n " } }, "ru")).toBe(candidate.notes);
  });
});
