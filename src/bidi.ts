/**
 * Text out of a Document beside the interface's own. The interface is English,
 * left to right; a name or a title may be Arabic. Set apart, each keeps its own
 * direction and neither moves the other's punctuation or counts.
 *
 * A block that holds nothing but such text takes `dir="auto"` instead, which
 * also aligns it by the direction it is read in.
 */

import { type Html, html } from "./html.ts";

/** Text set apart from the markup around it. */
export const bdi = (text: string): Html => html`<bdi>${text}</bdi>`;

/**
 * Text set apart where there can be no markup, as in a message or an option:
 * between Unicode's first strong isolate and its pop, neither of which shows.
 */
export const isolate = (text: string) => `\u2068${text}\u2069`;
