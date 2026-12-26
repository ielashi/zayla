import { expect, test } from "bun:test";
import { lacks, partToRead } from "./reading.ts";
import type { ApiDocument } from "./shared.ts";

const doc = (
  status: ApiDocument["status"],
  transcription: ApiDocument["transcription"],
) => ({ status, transcription });
const READ = { readBy: "gemma" };

test("a Document lacks whichever halves of a reading it doesn't have", () => {
  expect(lacks(doc("enriched", READ))).toBe("nothing");
  expect(lacks(doc("enriched", null))).toBe("text");
  expect(lacks(doc("imported", READ))).toBe("details");
  expect(lacks(doc("imported", null))).toBe("everything");
  expect(lacks(doc("needs_ocr", null))).toBe("everything");
});

test("a Transcription whose model was never recorded is still there", () => {
  expect(lacks(doc("enriched", { readBy: null }))).toBe("nothing");
});

test("only the half that is missing is read, when it is only a half", () => {
  expect(partToRead(doc("enriched", null))).toBe("text");
  expect(partToRead(doc("imported", READ))).toBe("details");
  expect(partToRead(doc("imported", null))).toBeUndefined();
  expect(partToRead(doc("enriched", READ))).toBeUndefined();
});
