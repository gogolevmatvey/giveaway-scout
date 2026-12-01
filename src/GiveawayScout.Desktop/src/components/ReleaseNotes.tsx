import { memo } from "react";
import Markdown from "react-markdown";

const allowedElements = [
  "h1", "h2", "h3", "h4", "h5", "h6", "p", "ul", "ol", "li",
  "strong", "em", "code", "pre", "blockquote", "hr", "br",
];

export default memo(function ReleaseNotes({ notes, labelId }: { notes: string; labelId: string }) {
  return (
    <div className="update-notes app-scrollbar" role="region" aria-labelledby={labelId} tabIndex={0}>
      <Markdown allowedElements={allowedElements} skipHtml unwrapDisallowed>
        {notes}
      </Markdown>
    </div>
  );
});
