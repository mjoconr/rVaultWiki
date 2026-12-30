import { useEffect, useMemo, useRef } from "react";
import { backend } from "../api";
import type { LinkSpan } from "../types";
import { renderMarkdown } from "../lib/markdown";
import { hasMod } from "../hooks";

interface Props {
  body: string;
  links: LinkSpan[];
  /** Current secret labels by id, so 🔒 pills follow a renamed secret. */
  secretLabels?: Record<string, string>;
  onWiki: (id: string, newTab: boolean) => void;
  onNewPage: (name: string, newTab: boolean) => void;
  onResolvedLink?: (link: LinkSpan, newTab: boolean) => void;
  onSecret: (id: string) => void;
  onAttachment: (id: string) => void;
  onError: (msg: string) => void;
  /** Outline ids changed by someone else since last opened: their links get a small dot. */
  changedOutlineIds?: Set<string>;
}

/** Rendered (read-only) page with clickable wiki links. */
export function PageView(props: Props) {
  const html = useMemo(() => {
    const rendered = renderMarkdown(props.body, props.links, props.secretLabels);
    const changed = props.changedOutlineIds;
    if (!changed || changed.size === 0 || typeof DOMParser === "undefined") return rendered;
    const doc = new DOMParser().parseFromString(rendered, "text/html");
    for (const a of Array.from(doc.querySelectorAll("a[href]"))) {
      const href = a.getAttribute("href") ?? "";
      let id: string | undefined;
      if (href.startsWith("wikishared:")) {
        const l = props.links[Number(href.slice("wikishared:".length))];
        if (l?.resolved?.kind === "outline") id = l.resolved.id;
      } else if (href.startsWith("wiki:")) {
        id = href.slice("wiki:".length);
      }
      if (id && changed.has(id)) {
        const dot = doc.createElement("span");
        dot.className = "outline-changed-dot";
        dot.title = "This outline changed since you last looked";
        a.appendChild(dot);
      }
    }
    return doc.body.innerHTML;
  }, [props.body, props.links, props.secretLabels, props.changedOutlineIds]);
  const root = useRef<HTMLDivElement>(null);

  // Load encrypted attachment images on demand.
  useEffect(() => {
    let alive = true;
    root.current?.querySelectorAll<HTMLImageElement>('img[src^="attachment:"]').forEach((img) => {
      const id = img.getAttribute("src")!.slice("attachment:".length);
      img.removeAttribute("src");
      img.dataset.attachment = id;
      backend
        .attachmentDataUrl(id)
        .then((url) => {
          if (alive && url.startsWith("data:image/")) img.src = url;
        })
        .catch(() => {
          img.alt = `${img.alt} (missing attachment)`;
        });
    });
    return () => {
      alive = false;
    };
  }, [html]);

  const onClick = (e: React.MouseEvent<HTMLDivElement>) => {
    const a = (e.target as HTMLElement).closest("a");
    if (!a) return;
    const href = a.getAttribute("href") ?? "";
    e.preventDefault();
    // Plain click → new tab (VoodooPad "Tabs" preference); ⌘/Ctrl-click → this tab.
    const newTab = !hasMod(e);
    const [scheme, ...rest] = href.split(":");
    const value = rest.join(":");
    switch (scheme.toLowerCase()) {
      case "wiki":
        return props.onWiki(value, newTab);
      case "wikishared": {
        const l = props.links[Number(value)];
        if (l) props.onResolvedLink?.(l, newTab);
        return;
      }
      case "wikinew":
        return props.onNewPage(decodeURIComponent(value), newTab);
      case "secret":
        return props.onSecret(value);
      case "attachment":
        return props.onAttachment(value);
      case "http":
      case "https":
      case "mailto":
        backend.openUrl(href).catch((err) => props.onError(String(err)));
        return;
      default:
        return;
    }
  };

  // Start no text selection when pressing a link; clicking it navigates.
  const onMouseDown = (e: React.MouseEvent<HTMLDivElement>) => {
    if (e.button !== 0 || !(e.target instanceof Element) || !e.target.closest("a")) return;
    e.preventDefault();
    const selection = window.getSelection();
    if (selection && root.current?.contains(selection.anchorNode)) selection.removeAllRanges();
  };

  return <div className="page-view markdown" ref={root} onMouseDown={onMouseDown} onClick={onClick} dangerouslySetInnerHTML={{ __html: html }} />;
}
