import { afterEach, beforeEach, expect, test } from "bun:test";
import { passkeyRows } from "./passkeys.ts";

let zone: string | undefined;
beforeEach(() => {
  zone = process.env.TZ;
  process.env.TZ = "UTC";
});
afterEach(() => {
  process.env.TZ = zone;
});

const passkey = {
  id: "abc_-1",
  name: null,
  createdAt: "2026-03-04T09:05:00.000Z",
  lastUsedAt: null,
};

test("a passkey with no name is told apart by when it was added", () => {
  const { markup } = passkeyRows([passkey], "en-GB");
  expect(markup).toContain('data-id="abc_-1"');
  expect(markup).toContain('<span class="app-name">Passkey</span>');
  expect(markup).toContain("added 4 Mar 2026, 09:05 · never used");
  expect(markup).toContain(
    'aria-label="Remove passkey, added 4 Mar 2026, 09:05"',
  );
});

test("a passkey shows its name, escaped, and when it was last used", () => {
  const { markup } = passkeyRows(
    [{ ...passkey, name: "<b>Phone", lastUsedAt: "2026-05-06T00:00:00.000Z" }],
    "en-GB",
  );
  expect(markup).toContain('<span class="app-name">&lt;b&gt;Phone</span>');
  expect(markup).toContain("last used 6 May 2026");
});

test("no passkeys are no rows", () => {
  expect(passkeyRows([]).markup).toBe("");
});
