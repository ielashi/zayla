import { expect, test } from "bun:test";
import { formatName } from "./formats.ts";

test("a format is named, whatever follows its type", () => {
  expect(formatName("application/pdf", "pdf")).toBe("PDF");
  expect(formatName("image/jpeg", "jpg")).toBe("JPEG image");
  expect(formatName("text/plain;charset=utf-8", "txt")).toBe("Text");
});

test("a format with no name goes by its extension", () => {
  expect(formatName("application/epub+zip", "epub")).toBe("EPUB file");
  expect(formatName("application/octet-stream", "")).toBe("Unknown");
});
