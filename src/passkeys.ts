/** The passkeys Settings lists, each with a button that removes it. */

import { formatDate, formatMoment } from "./dates.ts";
import { type Html, html } from "./html.ts";

/** A passkey as /api/auth/passkeys lists it. */
export type PasskeySummary = {
  id: string;
  name: string | null;
  createdAt: string;
  lastUsedAt: string | null;
};

/**
 * One row for each passkey. Most have no name, so when it was added is told to
 * the minute, which is what tells two of them apart.
 */
export function passkeyRows(passkeys: PasskeySummary[], locale?: string): Html {
  return html`${passkeys.map((p) => {
    const added = `added ${formatMoment(p.createdAt, locale)}`;
    const used = p.lastUsedAt
      ? `last used ${formatDate(p.lastUsedAt, locale)}`
      : "never used";
    return html`<li class="lang-row" data-id="${p.id}"><div class="app-about"><span class="app-name">${p.name || "Passkey"}</span><span class="app-meta">${added} · ${used}</span></div><button type="button" class="prov-aside app-remove" aria-label="Remove ${p.name || "passkey"}, ${added}">Remove</button></li>`;
  })}`;
}
