import type { ImportSummary, InspectReport } from "../types";

/** Counts-only preview of a .vpdoc (no titles or content). */
export function InspectTable({ report }: { report: InspectReport }) {
  const rows: [string, string | number][] = [
    ["Pages", report.pages],
    ...Object.entries(report.pages_by_uti).map(([k, v]) => [`  ${utiLabel(k)}`, v] as [string, number]),
    ["Attachments", report.attachments],
    ["Pages with aliases", report.pages_with_aliases],
    ["Pages with categories", report.pages_with_categories],
    ["Encrypted pages (can't be converted)", report.encrypted_pages],
    ["Possible secrets detected", `${report.secret_candidates} on ${report.pages_with_secret_candidates} pages`],
    ["Default page found", report.has_default_page ? "yes" : "no"],
  ];
  return (
    <table className="counts">
      <tbody>
        {rows.map(([k, v]) => (
          <tr key={k}>
            <td>{k}</td>
            <td>{v}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

export function ImportSummaryText({ s }: { s: ImportSummary }) {
  return (
    <span>
      Imported {s.pages} pages and {s.attachments} attachments.
      {s.secret_candidates > 0 &&
        ` ${s.secret_candidates} possible secrets were found on ${s.pages_with_secret_candidates} pages — open those pages and use “Move to Secrets”.`}
      {s.encrypted_pages > 0 && ` ${s.encrypted_pages} VoodooPad-encrypted pages were kept as placeholders.`}
    </span>
  );
}

function utiLabel(uti: string): string {
  switch (uti) {
    case "com.apple.rtfd":
    case "com.apple.rtf":
    case "public.rtf":
      return "Rich text";
    case "public.utf8-plain-text":
    case "public.plain-text":
      return "Plain text";
    case "net.daringfireball.markdown":
      return "Markdown";
    case "com.adobe.pdf":
      return "PDF";
    case "com.fm.file-alias":
      return "File alias";
    default:
      return uti;
  }
}
