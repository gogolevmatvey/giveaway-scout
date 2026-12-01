import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import ReleaseNotes from "./ReleaseNotes";

function render(notes: string) {
  return renderToStaticMarkup(<ReleaseNotes notes={notes} labelId="candidate-version" />);
}

describe("release notes", () => {
  it("renders Markdown headings, lists and inline code in a keyboard-scrollable region", () => {
    const html = render("# Giveaway Scout 1.2.0\n\n## Новые возможности\n\n- Проверка `check`\n- **Новые** настройки");

    expect(html).toContain('class="update-notes app-scrollbar" role="region" aria-labelledby="candidate-version" tabindex="0"');
    expect(html).toContain("<h1>Giveaway Scout 1.2.0</h1>");
    expect(html).toContain("<h2>Новые возможности</h2>");
    expect(html).toMatch(/<ul>\s*<li>Проверка <code>check<\/code><\/li>\s*<li><strong>Новые<\/strong> настройки<\/li>\s*<\/ul>/);
    expect(render("Fixture update")).toContain("<p>Fixture update</p>");
  });

  it("keeps link labels as text and discards HTML and images", () => {
    const html = render([
      "# Update",
      "<img src=x onerror=\"alert(1)\">",
      "<script>alert(1)</script>",
      "[Read **the details**](https://example.invalid) or [run it](javascript:alert(1)).",
      "![Remote image](https://example.invalid/image.png)",
    ].join("\n\n"));

    expect(html).toContain("<p>Read <strong>the details</strong> or run it.</p>");
    expect(html).not.toMatch(/<(?:a\b|img\b|script\b)|\b(?:href|src|onerror)=|alert\(1\)|example\.invalid/i);
  });
});
