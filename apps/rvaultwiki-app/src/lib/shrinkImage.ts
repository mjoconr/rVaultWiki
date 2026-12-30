/**
 * Shrinks pictures in the web view (desktop and iPhone / iPad) before they are
 * stored as attachments. Uses the platform's own image decoding, so HEIC photos
 * from an iPhone work too where the system can show them.
 */
import {
  ENCODE_ATTEMPTS,
  IMAGE_MAX_EDGE,
  IMAGE_TARGET_BYTES,
  choosePicture,
  fitWithin,
  keepImageAsIs,
  withExtensionFor,
} from "./attachmentLimits";

export interface PreparedPicture {
  blob: Blob;
  filename: string;
  /** Size of the file as added. */
  originalSize: number;
  /** True when a smaller, re-encoded version is stored instead of the original. */
  shrunk: boolean;
}

interface Decoded {
  source: CanvasImageSource;
  width: number;
  height: number;
  close: () => void;
}

async function decode(blob: Blob): Promise<Decoded> {
  if (typeof createImageBitmap === "function") {
    try {
      // "from-image" applies the EXIF orientation, so phone photos stay upright.
      const bmp = await createImageBitmap(blob, { imageOrientation: "from-image" });
      return { source: bmp, width: bmp.width, height: bmp.height, close: () => bmp.close() };
    } catch {
      // Fall back to an <img> element.
    }
  }
  const url = URL.createObjectURL(blob);
  try {
    const img = new Image();
    img.decoding = "async";
    await new Promise<void>((resolve, reject) => {
      img.onload = () => resolve();
      img.onerror = () => reject(new Error("decode failed"));
      img.src = url;
    });
    return { source: img, width: img.naturalWidth, height: img.naturalHeight, close: () => URL.revokeObjectURL(url) };
  } catch (e) {
    URL.revokeObjectURL(url);
    throw e;
  }
}

function canvasOf(width: number, height: number): HTMLCanvasElement {
  const c = document.createElement("canvas");
  c.width = width;
  c.height = height;
  return c;
}

function draw(img: Decoded, width: number, height: number, white: boolean): HTMLCanvasElement {
  const c = canvasOf(width, height);
  const ctx = c.getContext("2d");
  if (!ctx) throw new Error("no canvas");
  if (white) {
    ctx.fillStyle = "#fff";
    ctx.fillRect(0, 0, width, height);
  }
  ctx.imageSmoothingEnabled = true;
  ctx.imageSmoothingQuality = "high";
  ctx.drawImage(img.source, 0, 0, width, height);
  return c;
}

function hasTransparency(c: HTMLCanvasElement): boolean {
  const ctx = c.getContext("2d");
  if (!ctx) return false;
  const data = ctx.getImageData(0, 0, c.width, c.height).data;
  for (let i = 3; i < data.length; i += 4) if (data[i] < 255) return true;
  return false;
}

function toBlob(c: HTMLCanvasElement, mime: string, quality?: number): Promise<Blob | null> {
  return new Promise((resolve) => c.toBlob((b) => resolve(b && b.type === mime ? b : null), mime, quality));
}

interface Encoded {
  blob: Blob;
  mime: string;
  size: number;
}

/**
 * Returns the picture to store. If the picture can't be decoded, the original
 * is returned unchanged (the vault's own 20 MB limit still applies).
 */
export async function preparePicture(file: Blob, filename: string): Promise<PreparedPicture> {
  const original: PreparedPicture = { blob: file, filename, originalSize: file.size, shrunk: false };
  if (keepImageAsIs(filename, file.type)) return original;
  let img: Decoded;
  try {
    img = await decode(file);
  } catch {
    return original;
  }
  try {
    if (!img.width || !img.height) return original;
    const first = fitWithin(img.width, img.height, IMAGE_MAX_EDGE);
    const probe = draw(img, first.width, first.height, false);
    const alpha = hasTransparency(probe);
    const attempts: Encoded[][] = [];
    for (const attempt of ENCODE_ATTEMPTS) {
      const size = fitWithin(img.width, img.height, attempt.edge);
      const plain = draw(img, size.width, size.height, false);
      const group: Encoded[] = [];
      const add = (b: Blob | null, mime: string) => {
        if (b) group.push({ blob: b, mime, size: b.size });
      };
      if (alpha) {
        // Keep transparency: PNG, or WebP when the web view can write it.
        add(await toBlob(plain, "image/png"), "image/png");
        add(await toBlob(plain, "image/webp", attempt.quality), "image/webp");
      } else {
        const flat = draw(img, size.width, size.height, true);
        add(await toBlob(flat, "image/jpeg", attempt.quality), "image/jpeg");
        add(await toBlob(flat, "image/webp", attempt.quality), "image/webp");
        // Flat pictures such as screenshots are often smaller as PNG.
        if (attempt.edge === IMAGE_MAX_EDGE && attempt.quality >= 0.85) add(await toBlob(flat, "image/png"), "image/png");
      }
      attempts.push(group);
      // Stop at the first attempt that gets under the target; otherwise keep reducing.
      if (group.some((g) => g.size <= IMAGE_TARGET_BYTES)) break;
    }
    const pick = choosePicture({ mime: file.type, size: file.size, width: img.width, height: img.height }, attempts);
    if (!pick) return original;
    return {
      blob: pick.blob,
      filename: withExtensionFor(filename, pick.mime),
      originalSize: file.size,
      shrunk: pick.size < file.size || Math.max(img.width, img.height) > IMAGE_MAX_EDGE,
    };
  } catch {
    return original;
  } finally {
    img.close();
  }
}
