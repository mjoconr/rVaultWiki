/** Checks for picture shrinking choices and the video size cap. Run: node --test tests/attachmentLimits.test.ts */
import test from "node:test";
import assert from "node:assert/strict";
import {
  ENCODE_ATTEMPTS,
  IMAGE_TARGET_BYTES,
  VIDEO_MAX_BYTES,
  choosePicture,
  fileKind,
  fitWithin,
  keepImageAsIs,
  normalizeLink,
  videoLinkMarkdown,
  videoTooLarge,
  withExtensionFor,
} from "../src/lib/attachmentLimits.ts";

const MB = 1024 * 1024;

test("files are sorted into pictures, videos and others", () => {
  assert.equal(fileKind("photo.jpg", "image/jpeg"), "image");
  assert.equal(fileKind("IMG_0001.HEIC", ""), "image");
  assert.equal(fileKind("clip.mov", "video/quicktime"), "video");
  assert.equal(fileKind("clip.MP4", ""), "video");
  assert.equal(fileKind("clip.mp4", "application/octet-stream"), "video");
  assert.equal(fileKind("notes.pdf", "application/pdf"), "other");
});

test("animated GIFs and SVGs are kept as they are", () => {
  assert.equal(keepImageAsIs("anim.gif", "image/gif"), true);
  assert.equal(keepImageAsIs("logo.svg", "image/svg+xml"), true);
  assert.equal(keepImageAsIs("shot.png", "image/png"), false);
});

test("video cap is 20 MB", () => {
  assert.equal(VIDEO_MAX_BYTES, 20 * MB);
  assert.equal(videoTooLarge(20 * MB), false);
  assert.equal(videoTooLarge(20 * MB + 1), true);
  assert.equal(videoTooLarge(3 * MB), false);
});

test("pictures are scaled down to a 2560 px long edge, never up", () => {
  assert.deepEqual(fitWithin(4032, 3024), { width: 2560, height: 1920 });
  assert.deepEqual(fitWithin(3024, 4032), { width: 1920, height: 2560 });
  assert.deepEqual(fitWithin(1200, 800), { width: 1200, height: 800 });
});

test("encoding attempts start at full size and good quality, then reduce", () => {
  assert.deepEqual(ENCODE_ATTEMPTS[0], { edge: 2560, quality: 0.85 });
  for (let i = 1; i < ENCODE_ATTEMPTS.length; i++) {
    assert.ok(ENCODE_ATTEMPTS[i].edge <= ENCODE_ATTEMPTS[i - 1].edge);
  }
  assert.ok(ENCODE_ATTEMPTS[ENCODE_ATTEMPTS.length - 1].edge < 2560);
});

test("a small screenshot stays as it is when re-encoding would not make it smaller", () => {
  const png = { mime: "image/png", size: 180_000 };
  const pick = choosePicture({ ...png, width: 1440, height: 900 }, [
    [
      { mime: "image/jpeg", size: 260_000 },
      { mime: "image/png", size: 190_000 },
    ],
  ]);
  assert.equal(pick, null);
});

test("a small screenshot is replaced when a re-encoded version is smaller", () => {
  const pick = choosePicture({ mime: "image/png", size: 900_000, width: 1440, height: 900 }, [
    [
      { mime: "image/jpeg", size: 300_000 },
      { mime: "image/png", size: 850_000 },
    ],
  ]);
  assert.equal(pick?.mime, "image/jpeg");
});

test("a big photo uses the first attempt that gets under 2 MB, smallest of that attempt", () => {
  const pick = choosePicture({ mime: "image/jpeg", size: 9 * MB, width: 6000, height: 4000 }, [
    [
      { mime: "image/jpeg", size: 2.4 * MB },
      { mime: "image/webp", size: 2.1 * MB },
    ],
    [
      { mime: "image/jpeg", size: 1.9 * MB },
      { mime: "image/webp", size: 1.6 * MB },
    ],
    [{ mime: "image/jpeg", size: 1.2 * MB }],
  ]);
  assert.equal(pick?.mime, "image/webp");
  assert.equal(pick?.size, 1.6 * MB);
});

test("a large-dimension picture under 2 MB is still resized", () => {
  const pick = choosePicture({ mime: "image/jpeg", size: 1.5 * MB, width: 8000, height: 3000 }, [
    [{ mime: "image/jpeg", size: 1.7 * MB }],
  ]);
  assert.equal(pick?.size, 1.7 * MB);
});

test("if nothing gets under 2 MB, the smallest version is kept", () => {
  const pick = choosePicture({ mime: "image/png", size: 30 * MB, width: 5000, height: 5000 }, [
    [{ mime: "image/png", size: 6 * MB }],
    [{ mime: "image/png", size: 4 * MB }],
    [{ mime: "image/webp", size: 2.5 * MB }],
  ]);
  assert.equal(pick?.size, 2.5 * MB);
  assert.ok(IMAGE_TARGET_BYTES === 2 * MB);
});

test("the stored file name matches the stored format", () => {
  assert.equal(withExtensionFor("IMG_0042.HEIC", "image/jpeg"), "IMG_0042.jpg");
  assert.equal(withExtensionFor("shot.png", "image/webp"), "shot.webp");
  assert.equal(withExtensionFor("photo", "image/jpeg"), "photo.jpg");
});

test("links are checked and turned into Markdown", () => {
  assert.equal(normalizeLink(" https://example.com/v/123 "), "https://example.com/v/123");
  assert.equal(normalizeLink("www.example.com/clip"), "https://www.example.com/clip");
  assert.equal(normalizeLink("javascript:alert(1)"), null);
  assert.equal(normalizeLink(""), null);
  assert.equal(normalizeLink("https://example.com/a b"), "https://example.com/a%20b");
  assert.equal(videoLinkMarkdown("holiday [1].mov", "https://example.com/h"), "[▶ holiday 1.mov](https://example.com/h)");
});
