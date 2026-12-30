/**
 * Size limits for files added to wiki pages, so vaults don't grow huge.
 *
 * * Pictures are shrunk when they are added: at most {@link IMAGE_MAX_EDGE} px on
 *   the long edge, re-encoded (JPEG, or PNG / WebP when that is smaller or the
 *   picture has transparency), aiming for under {@link IMAGE_TARGET_BYTES}.
 * * Videos over {@link VIDEO_MAX_BYTES} are not stored in the vault; they are
 *   added as a link instead.
 *
 * The decision logic here is pure (no DOM), so it can be tested with node.
 * The canvas work lives in `shrinkImage.ts`.
 */

/** Longest edge kept for a picture (px). */
export const IMAGE_MAX_EDGE = 2560;
/** Pictures should end up under this size (bytes). */
export const IMAGE_TARGET_BYTES = 2 * 1024 * 1024;
/** Largest video stored in the vault (bytes). Larger videos are linked instead. */
export const VIDEO_MAX_BYTES = 20 * 1024 * 1024;
/** Largest source file read in to be shrunk (bytes); bigger pictures are refused. */
export const MAX_IMAGE_SOURCE_BYTES = 200 * 1024 * 1024;

const IMAGE_EXT = /\.(png|jpe?g|gif|webp|bmp|heic|heif|tiff?|avif)$/i;
const VIDEO_EXT = /\.(mp4|m4v|mov|webm|avi|mkv|3gp|3g2|mts|m2ts|wmv|flv|ogv|mpg|mpeg)$/i;
/** Formats kept as they are: animated or vector pictures would lose something if re-encoded. */
const KEEP_AS_IS_EXT = /\.(gif|svg)$/i;

export type FileKind = "image" | "video" | "other";

export function fileKind(name: string, mime = ""): FileKind {
  const m = mime.toLowerCase();
  if (m.startsWith("video/") || (!m && VIDEO_EXT.test(name)) || (m === "application/octet-stream" && VIDEO_EXT.test(name))) return "video";
  if (m.startsWith("image/") || (!m && IMAGE_EXT.test(name)) || (m === "application/octet-stream" && IMAGE_EXT.test(name))) return "image";
  if (!m && /\.svg$/i.test(name)) return "image";
  return "other";
}

/** Animated GIFs and SVGs are stored unchanged (when within the vault's own limit). */
export function keepImageAsIs(name: string, mime = ""): boolean {
  const m = mime.toLowerCase();
  return KEEP_AS_IS_EXT.test(name) || m === "image/gif" || m === "image/svg+xml";
}

/** True when a video is too big to store in the vault. */
export function videoTooLarge(size: number): boolean {
  return size > VIDEO_MAX_BYTES;
}

/** Size scaled down so the long edge is at most `maxEdge`; never scaled up. */
export function fitWithin(width: number, height: number, maxEdge = IMAGE_MAX_EDGE): { width: number; height: number } {
  const long = Math.max(width, height);
  if (!(long > maxEdge)) return { width, height };
  const s = maxEdge / long;
  return { width: Math.max(1, Math.round(width * s)), height: Math.max(1, Math.round(height * s)) };
}

export interface EncodeAttempt {
  /** Long edge to scale to for this attempt. */
  edge: number;
  quality: number;
}

/**
 * Encoding attempts, in order: full size at good quality first, then lower
 * quality, then smaller sizes. Stops early once a result is under the target.
 */
export const ENCODE_ATTEMPTS: readonly EncodeAttempt[] = [
  { edge: 2560, quality: 0.85 },
  { edge: 2560, quality: 0.75 },
  { edge: 2560, quality: 0.65 },
  { edge: 2048, quality: 0.75 },
  { edge: 2048, quality: 0.65 },
  { edge: 1600, quality: 0.7 },
  { edge: 1280, quality: 0.65 },
  { edge: 1024, quality: 0.6 },
  { edge: 800, quality: 0.55 },
];

export interface Candidate {
  mime: string;
  size: number;
}

/**
 * Picks the stored version of a picture.
 *
 * `original` is the file as added; `encoded` are re-encoded versions in attempt
 * order. Returns `null` to keep the original.
 *
 * * An original already within the edge limit and the target size is kept when
 *   no re-encoded version is smaller (typical for small PNG screenshots).
 * * Otherwise the first re-encoded version under the target wins, preferring
 *   the smallest of the versions made in that same attempt.
 * * If none is under the target, the smallest re-encoded version wins.
 */
export function choosePicture<T extends Candidate>(
  original: Candidate & { width: number; height: number },
  attempts: readonly (readonly T[])[],
): T | null {
  const withinEdge = Math.max(original.width, original.height) <= IMAGE_MAX_EDGE;
  const all = attempts.flat();
  if (all.length === 0) return null;
  for (const group of attempts) {
    const under = group.filter((c) => c.size <= IMAGE_TARGET_BYTES);
    if (under.length === 0) continue;
    const best = under.reduce((a, b) => (b.size < a.size ? b : a));
    if (withinEdge && original.size <= IMAGE_TARGET_BYTES && original.size <= best.size) return null;
    return best;
  }
  const smallest = all.reduce((a, b) => (b.size < a.size ? b : a));
  if (withinEdge && original.size < smallest.size) return null;
  return smallest;
}

/** Replaces (or adds) the file extension to match the stored format. */
export function withExtensionFor(name: string, mime: string): string {
  const ext = mime === "image/jpeg" ? "jpg" : mime === "image/webp" ? "webp" : mime === "image/png" ? "png" : null;
  if (!ext) return name;
  const base = name.replace(/\.[A-Za-z0-9]{1,5}$/, "") || "picture";
  return `${base}.${ext}`;
}

/** Human size, matching the attachments list (e.g. "6.4 MB"). */
export function formatSize(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / 1024 / 1024).toFixed(1)} MB`;
}

/** A web link that can be opened from a page, normalised; null if it isn't one. */
export function normalizeLink(input: string): string | null {
  let s = input.trim();
  if (!s) return null;
  if (/^www\./i.test(s)) s = `https://${s}`;
  if (!/^https?:\/\/[^\s/]+/i.test(s)) return null;
  if (/[\s()<>]/.test(s)) s = s.replace(/\s/g, "%20").replace(/\(/g, "%28").replace(/\)/g, "%29").replace(/</g, "%3C").replace(/>/g, "%3E");
  return s;
}

/** Markdown for a video kept outside the vault as a link. */
export function videoLinkMarkdown(name: string, url: string): string {
  const label = (name || "Video").replace(/[\[\]\\]/g, "").trim() || "Video";
  return `[▶ ${label}](${url})`;
}
