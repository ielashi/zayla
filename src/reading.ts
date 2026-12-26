/**
 * What a Document has of a reading: its details (its Enrichment) and its text
 * (its Transcription) are read in two steps, and either can be there without
 * the other.
 */

import type { ApiDocument } from "./shared.ts";

/** One half of a reading, as `/enrich?only=` names it. */
export type ReadingPart = "details" | "text";

type Read = Pick<ApiDocument, "status" | "transcription">;

/** Which of a reading a Document is still without. */
export function lacks(d: Read): "nothing" | ReadingPart | "everything" {
  if (d.status === "enriched") return d.transcription ? "nothing" : "text";
  return d.transcription ? "details" : "everything";
}

/** The one half still to be read, or undefined when it isn't only a half. */
export function partToRead(d: Read): ReadingPart | undefined {
  const missing = lacks(d);
  return missing === "details" || missing === "text" ? missing : undefined;
}
