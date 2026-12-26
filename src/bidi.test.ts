import { expect, test } from "bun:test";
import { bdi, isolate } from "./bidi.ts";
import { html } from "./html.ts";

test("text is set apart from the markup around it, and escaped", () => {
  expect(html`${bdi("ماما")} (${bdi("<b>")})`.markup).toBe(
    "<bdi>ماما</bdi> (<bdi>&lt;b&gt;</bdi>)",
  );
});

test("text without markup is set apart by characters that don't show", () => {
  expect(`${isolate("ماما")} — 2 documents`).toBe(
    "\u2068ماما\u2069 — 2 documents",
  );
});
