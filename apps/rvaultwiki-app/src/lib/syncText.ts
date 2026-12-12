/** Shown whenever a sync pulled records it could not decrypt or verify. */
export function syncIncompleteText(rejected: number): string {
  return `Sync incomplete: ${rejected} record${rejected === 1 ? "" : "s"} could not be decrypted or verified. They will be retried on the next sync — make sure every device runs the latest version of the app.`;
}

/** Shown while a vault has records that could not be loaded. */
export function unreadableText(damaged: number, newer: number): string {
  const parts: string[] = [];
  if (damaged > 0) parts.push(`${damaged} damaged record${damaged === 1 ? "" : "s"} could not be read`);
  if (newer > 0) parts.push(`${newer} record${newer === 1 ? " was" : "s were"} made by a newer version of the app`);
  return `${parts.join(" and ")} — skipped; everything else opened normally. A sync may restore damaged records; updating the app shows newer ones.`;
}
