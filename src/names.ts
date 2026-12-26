/**
 * Finding the names in what a Document says of a party. A field ordinarily is
 * one name, but a model may crowd several into it, so what the owner reads is
 * the field as written, with each name in it that has a page set apart.
 */

import type { EntityKind, NameInDocument } from "./shared.ts";

/** A stretch of a field: a name with a page to open, or the text around one. */
export type FieldPart = { text: string; id: number | null };

const escaped = (text: string) => text.replace(/[\\^$.*+?()[\]{}|]/g, "\\$&");

/** `field` cut into its names of `kind` and whatever stands between them. */
export function splitField(
  field: string,
  kind: EntityKind,
  names: NameInDocument[],
): FieldPart[] {
  const known = names
    .filter((n) => n.kind === kind && n.name)
    // The longest first, so "Ann Berg" isn't taken for "Ann".
    .sort((a, b) => b.name.length - a.name.length);
  if (!known.length) return field ? [{ text: field, id: null }] : [];
  // The server tidies a name's whitespace; the field has it as written.
  const forms = known.map(
    (n) => `(${n.name.split(/\s+/).map(escaped).join("\\s+")})`,
  );
  // Whole names only: never the start of a longer word.
  const pattern = new RegExp(
    `(?<![\\p{L}\\p{N}])(?:${forms.join("|")})(?![\\p{L}\\p{N}])`,
    "gu",
  );
  const parts: FieldPart[] = [];
  let end = 0;
  for (const match of field.matchAll(pattern)) {
    if (match.index > end)
      parts.push({ text: field.slice(end, match.index), id: null });
    const which = match.slice(1).findIndex((form) => form !== undefined);
    parts.push({ text: match[0], id: known[which]?.id ?? null });
    end = match.index + match[0].length;
  }
  if (end < field.length) parts.push({ text: field.slice(end), id: null });
  return parts;
}
