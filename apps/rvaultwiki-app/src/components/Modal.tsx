import type { ReactNode } from "react";

export function Modal(props: { title: string; onClose: () => void; children: ReactNode; wide?: boolean; className?: string }) {
  // Prompt/confirm dialogs float; their backdrop provides the safe-area inset.
  const floating = props.className === "prompt-dialog";
  return (
    <div className={`modal-backdrop${props.className ? ` ${props.className}-backdrop` : ""}${floating ? " safe-area safe-area-dialog" : ""}`} onMouseDown={(e) => e.target === e.currentTarget && props.onClose()}>
      <div className={`modal ${props.wide ? "wide" : ""}${floating ? "" : " safe-area"}${props.className ? ` ${props.className}` : ""}`} role="dialog" aria-modal="true" aria-label={props.title}>
        <div className="modal-head">
          <h2>{props.title}</h2>
          <button type="button" className="icon-btn" onClick={props.onClose} aria-label="Close" data-dialog-cancel>
            ✕
          </button>
        </div>
        <div className="modal-body">{props.children}</div>
      </div>
    </div>
  );
}
