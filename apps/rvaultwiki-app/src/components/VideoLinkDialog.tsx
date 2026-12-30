import { useState } from "react";
import { Modal } from "./Modal";
import { formatSize, normalizeLink } from "../lib/attachmentLimits";

/**
 * Shown when a video is too big to store in the vault (over 20 MB). Offers to
 * add it to the page as a link instead. Uses the shared Modal, which carries
 * the phone safe-area handling.
 */
export function VideoLinkDialog(props: {
  filename: string;
  size: number;
  onAddLink: (url: string) => void;
  onClose: () => void;
}) {
  const [url, setUrl] = useState("");
  const [bad, setBad] = useState(false);
  const submit = () => {
    const link = normalizeLink(url);
    if (!link) {
      setBad(true);
      return;
    }
    props.onAddLink(link);
  };
  return (
    <Modal title="Video too large for the vault" onClose={props.onClose} className="prompt-dialog video-link-dialog">
      <form
        className="prompt-dialog-form"
        onSubmit={(e) => {
          e.preventDefault();
          submit();
        }}
      >
        <p className="prompt-dialog-message">
          “{props.filename}” is {formatSize(props.size)}. Videos over 20 MB aren’t stored in the vault. Add it as a link instead.
        </p>
        <label className="video-link-label">
          Link to the video
          <input
            type="url"
            inputMode="url"
            autoFocus
            autoComplete="off"
            autoCapitalize="off"
            spellCheck={false}
            placeholder="https://"
            value={url}
            aria-invalid={bad}
            onChange={(e) => {
              setUrl(e.target.value);
              setBad(false);
            }}
          />
        </label>
        {bad && <p className="video-link-error">Enter a web link starting with https:// or http://.</p>}
        <div className="row end">
          <button type="button" data-dialog-cancel onClick={props.onClose}>
            Don’t add
          </button>
          <button type="submit" className="primary">
            Add as link
          </button>
        </div>
      </form>
    </Modal>
  );
}
