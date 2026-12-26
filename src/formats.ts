/** What a file's type is called, for someone who has never met a MIME type. */

const NAMES: Record<string, string> = {
  "application/pdf": "PDF",
  "image/jpeg": "JPEG image",
  "image/png": "PNG image",
  "image/gif": "GIF image",
  "image/webp": "WebP image",
  "image/heic": "HEIC image",
  "image/heif": "HEIF image",
  "image/tiff": "TIFF image",
  "image/bmp": "BMP image",
  "text/plain": "Text",
  "text/markdown": "Markdown",
  "text/csv": "CSV",
  "application/rtf": "RTF",
  "application/msword": "Word document",
  "application/vnd.openxmlformats-officedocument.wordprocessingml.document":
    "Word document",
  "application/vnd.ms-excel": "Excel spreadsheet",
  "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet":
    "Excel spreadsheet",
};

/** The format's name; one with no name here goes by its extension. */
export function formatName(mime: string, ext: string): string {
  const essence = (mime.split(";")[0] ?? "").trim().toLowerCase();
  return NAMES[essence] ?? (ext ? `${ext.toUpperCase()} file` : "Unknown");
}
