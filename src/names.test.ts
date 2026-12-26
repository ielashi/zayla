import { expect, test } from "bun:test";
import { splitField } from "./names.ts";
import type { NameInDocument } from "./shared.ts";

const person = (name: string, id: number): NameInDocument => ({
  name,
  kind: "person",
  id,
});

test("a field that is one name is that name, as the Document writes it", () => {
  expect(splitField("Ann  Berg", "person", [person("Ann Berg", 3)])).toEqual([
    { text: "Ann  Berg", id: 3 },
  ]);
});

test("each of several names has its own page, and the text between stays", () => {
  expect(
    splitField("Ann Berg and Ann", "person", [
      person("Ann", 1),
      person("Ann Berg", 2),
    ]),
  ).toEqual([
    { text: "Ann Berg", id: 2 },
    { text: " and ", id: null },
    { text: "Ann", id: 1 },
  ]);
});

test("a name is never found inside a longer word, in any script", () => {
  const names = [person("Ann", 1), person("كريم", 2)];
  expect(splitField("Annika", "person", names)).toEqual([
    { text: "Annika", id: null },
  ]);
  expect(splitField("كريمة", "person", names)).toEqual([
    { text: "كريمة", id: null },
  ]);
  expect(splitField("كريم", "person", names)).toEqual([
    { text: "كريم", id: 2 },
  ]);
});

test("a name with punctuation is read as written, not as a pattern", () => {
  const acme: NameInDocument = {
    name: "Acme (UK) Ltd.",
    kind: "organization",
    id: 7,
  };
  expect(splitField("Acme (UK) Ltd.", "organization", [acme])).toEqual([
    { text: "Acme (UK) Ltd.", id: 7 },
  ]);
});

test("a name of the other kind, or with no page, stays text", () => {
  expect(splitField("Ann", "organization", [person("Ann", 1)])).toEqual([
    { text: "Ann", id: null },
  ]);
  expect(splitField("unknown", "person", [])).toEqual([
    { text: "unknown", id: null },
  ]);
  expect(splitField("", "person", [])).toEqual([]);
});
