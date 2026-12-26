import { expect, test } from "bun:test";

/**
 * The width at which the layout becomes a phone's is written in the styles and
 * again in the script, which moves the sort control and the search to match.
 */
test("the styles and the script switch to the phone layout at one width", async () => {
  const root = `${import.meta.dir}/..`;
  const widths = await Promise.all(
    ["styles/phone.css", "styles/touch.css", "frontend.ts"].map(async (path) =>
      [
        ...(await Bun.file(`${root}/${path}`).text()).matchAll(
          /\(max-width: (\d+px)\)/g,
        ),
      ].map((m) => m[1]),
    ),
  );
  for (const found of widths) expect(found).not.toBeEmpty();
  expect([...new Set(widths.flat())]).toHaveLength(1);
});
