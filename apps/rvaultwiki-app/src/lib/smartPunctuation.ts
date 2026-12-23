/**
 * Keep straight quotes and double hyphens in the editor.
 *
 * With spell checking on, macOS and iOS turn typed straight quotes into curly
 * ones (“ ” ‘ ’) and `--` into an em dash (—) ("smart quotes" / "smart
 * dashes"). WebKit ties those substitutions to spell checking, so they cannot
 * be switched off with an attribute without also losing spell check and the
 * iOS spelling suggestions. Instead this watches `beforeinput`, which fires
 * before the text changes and can be cancelled:
 *
 * - macOS WKWebView inserts the straight character, then replaces it with the
 *   curly one through a separate, cancellable `insertReplacementText` edit.
 *   Cancelling that edit leaves the straight character in place.
 * - iOS inserts the curly character directly (`insertText`). When the edit is
 *   only smart punctuation, it is cancelled and the straight characters are
 *   inserted instead with `execCommand("insertText")`, which keeps undo/redo.
 *
 * Only typing and OS replacements are touched. Pasted, dropped, dictated and
 * composed (IME) text is left as it is, and so are spelling corrections and
 * autocorrected words (replacements longer than the smart punctuation) and
 * programmatic inserts made by the editor itself (paste, Tab, toolbar).
 */

/** Smart punctuation (as inserted by the OS) → what the user actually typed. */
const STRAIGHT: Record<string, string> = {
  "\u201c": '"', // “
  "\u201d": '"', // ”
  "\u201e": '"', // „
  "\u2018": "'", // ‘
  "\u2019": "'", // ’
  "\u201a": "'", // ‚
  "\u2014": "--", // —  (smart dashes turns "--" into an em dash)
};

/** `text` with smart quotes/dashes replaced, or `null` if it has none. */
export function straightenSmartPunctuation(text: string): string | null {
  let changed = false;
  let out = "";
  for (const ch of text) {
    const s = STRAIGHT[ch];
    if (s !== undefined) changed = true;
    out += s ?? ch;
  }
  return changed ? out : null;
}

/** The text an input event carries (`data`, or its dataTransfer for replacements). */
function eventText(e: InputEvent): string | null {
  if (e.data !== null && e.data !== undefined) return e.data;
  const dt = e.dataTransfer;
  if (dt) return dt.getData("text/plain");
  return null;
}

export interface SmartPunctuationGuard {
  /** `beforeinput` listener to attach to the editor's text area. */
  onBeforeInput: (e: Event) => void;
  /** Run `fn` (an `execCommand("insertText")` made by the editor) without straightening its text. */
  withoutGuard: <T>(fn: () => T) => T;
}

export function createSmartPunctuationGuard(): SmartPunctuationGuard {
  let depth = 0;
  const onBeforeInput = (ev: Event) => {
    const e = ev as InputEvent;
    if (depth > 0 || e.isComposing || !e.cancelable) return;
    const el = e.target;
    if (!(el instanceof HTMLTextAreaElement)) return;
    const type = e.inputType;
    if (type !== "insertText" && type !== "insertReplacementText") return;
    const text = eventText(e);
    if (text === null || text.length === 0 || text.length > 2) return;
    // Only an edit made purely of smart punctuation is an OS substitution; a
    // corrected word that happens to contain an apostrophe is left alone.
    if ([...text].some((ch) => STRAIGHT[ch] === undefined)) return;
    const straight = straightenSmartPunctuation(text);
    if (straight === null) return;

    if (type === "insertReplacementText") {
      // The straight characters are normally already in the text and get
      // replaced (macOS inserts the straight quote / "--", then substitutes).
      // Cancelling then keeps them. Only if they are not there (the OS replaced
      // the typed character before it appeared) put the straight ones in.
      const ranges = typeof e.getTargetRanges === "function" ? e.getTargetRanges() : [];
      const selStart = el.selectionStart;
      const selEnd = el.selectionEnd;
      const selected = el.value.slice(selStart, selEnd);
      const before = selStart === selEnd ? el.value.slice(Math.max(0, selStart - straight.length), selStart) : "";
      const rangeText =
        ranges.length === 1 && ranges[0].startContainer === ranges[0].endContainer && ranges[0].startContainer.nodeType === Node.TEXT_NODE
          ? (ranges[0].startContainer.textContent ?? "").slice(ranges[0].startOffset, ranges[0].endOffset)
          : null;
      if (selected === straight || before === straight || rangeText === straight) {
        e.preventDefault();
        return;
      }
      if (selected !== "" || selStart !== selEnd || ranges.length !== 1) {
        // Something else is being replaced: leave the edit alone rather than guess.
        return;
      }
      // Otherwise fall through and insert the straight characters.
    }

    e.preventDefault();
    const start = el.selectionStart;
    const end = el.selectionEnd;
    depth += 1;
    try {
      if (!document.execCommand("insertText", false, straight)) {
        el.setRangeText(straight, start, end, "end");
        el.dispatchEvent(new Event("input", { bubbles: true }));
      }
    } finally {
      depth -= 1;
    }
  };
  return {
    onBeforeInput,
    withoutGuard: (fn) => {
      depth += 1;
      try {
        return fn();
      } finally {
        depth -= 1;
      }
    },
  };
}
