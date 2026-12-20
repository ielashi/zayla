import { afterEach, beforeEach, expect, spyOn, test } from "bun:test";
import { rm } from "node:fs/promises";
import {
  clearAllAuth,
  createSession,
  createUser,
  SESSION_COOKIE,
} from "./core/auth.ts";
import { closeLibrary, type Library, openLibrary } from "./core/db.ts";
import { startServer } from "./serve.ts";

const TMP = `/tmp/dm-serve-test-${process.pid}`; // the library under test

// The Library the server under test serves, open for the whole test.
let library: Library;

beforeEach(() => {
  process.env.LIBRARY_DIR = TMP;
  // Passkeys are configured unless a test says otherwise.
  process.env.ZAYLA_URL = "http://localhost:3000";
  library = openLibrary(TMP);
});
afterEach(async () => {
  delete process.env.ZAYLA_URL;
  closeLibrary(library);
  await rm(TMP, { recursive: true, force: true });
});

/**
 * Create a user + session in the test library and return the Cookie header
 * value. Named, so a test can have two users of one Library and keep them
 * apart.
 */
function authCookie(username = "tester"): string {
  const user = createUser(library, username, username);
  return `${SESSION_COOKIE}=${createSession(library, user.id)}`;
}

/** A minimal PNG (valid magic bytes) so content-based mime sniffing detects image/png. */
const _pngBlob = () =>
  new File(
    [new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])],
    "shot.png",
    {
      type: "image/png",
    },
  );

const base = (server: ReturnType<typeof startServer>) =>
  server.url.toString().replace(/\/$/, "");

type ApiItem = {
  hash: string;
  filename: string;
  mime: string;
  status: string;
  deduped: boolean;
  readBy: string | null;
};
const _asItems = (v: unknown) => v as ApiItem[];

test("every destination is a real path serving the same application shell", async () => {
  const server = startServer(0, library);
  try {
    const url = base(server);
    const shell = await (await fetch(`${url}/`)).text();
    expect(shell).toContain("Zayla");

    for (const path of ["/organizations", "/people"]) {
      const res = await fetch(`${url}${path}`);
      expect(res.status).toBe(200);
      expect(res.headers.get("content-type")).toContain("text/html");
      expect(await res.text()).toBe(shell);
    }
  } finally {
    server.stop(true);
  }
});

test("an unrecognized path answers as not found rather than the shell", async () => {
  const server = startServer(0, library);
  try {
    const url = base(server);
    const shell = await (await fetch(`${url}/`)).text();

    // A trailing slash is a different address, and only the addresses the
    // sidebar links are served.
    for (const path of [
      "/nope",
      "/documents",
      "/organizations/acme",
      "/organizations/",
    ]) {
      const res = await fetch(`${url}${path}`);
      expect(res.status).toBe(404);
      const body = await res.text();
      expect(body).not.toBe(shell);
      expect(body).toContain("nothing at this address");
      // No palette of its own, so the browser's follows the system's scheme.
      expect(body).toContain('<meta name="color-scheme" content="light dark">');
    }
  } finally {
    server.stop(true);
  }
});

test("a mistyped data path answers as not found", async () => {
  const server = startServer(0, library);
  try {
    const res = await fetch(`${base(server)}/api/documnets`, {
      headers: { cookie: authCookie() },
    });
    expect(res.status).toBe(404);
    expect(await res.text()).toBe("not found");
  } finally {
    server.stop(true);
  }
});

// ---- installing to a home screen ------------------------------------------

/**
 * Where the application shell says to find a `<link rel>`: the href a browser
 * follows, whatever the bundler named the file.
 */
async function linked(url: string, rel: string): Promise<string> {
  const shell = await (await fetch(`${url}/`)).text();
  const tag = shell.match(new RegExp(`<link rel="${rel}"[^>]*>`))?.[0];
  const href = tag?.match(/href="([^"]+)"/)?.[1];
  if (!href) throw new Error(`the shell links no ${rel}`);
  return new URL(href, `${url}/`).href;
}

test("the application shell carries a theme colour for each scheme, and links a manifest and icons", async () => {
  const server = startServer(0, library);
  try {
    const url = base(server);
    const shell = await (await fetch(`${url}/`)).text();
    expect(shell).toContain('<meta name="color-scheme" content="light dark">');
    // Which colours they are is the palette's to check (src/palette.test.ts).
    for (const scheme of ["light", "dark"])
      expect(shell).toContain(
        `<meta name="theme-color" media="(prefers-color-scheme: ${scheme})"`,
      );
    for (const rel of ["manifest", "icon", "apple-touch-icon"])
      expect(await linked(url, rel)).toStartWith(url);
  } finally {
    server.stop(true);
  }
});

test("the manifest is served without a session, naming how Zayla opens", async () => {
  const server = startServer(0, library);
  try {
    const res = await fetch(await linked(base(server), "manifest"));
    expect(res.status).toBe(200);
    expect(res.headers.get("content-type")).toContain(
      "application/manifest+json",
    );
    expect(await res.json()).toMatchObject({
      name: "Zayla",
      short_name: "Zayla",
      start_url: "/",
      display: "standalone",
      theme_color: "#F4F6F9",
      background_color: "#F4F6F9",
      icons: [
        { src: "/icon-192.png", sizes: "192x192", type: "image/png" },
        { src: "/icon-512.png", sizes: "512x512", type: "image/png" },
        {
          src: "/icon-512.png",
          sizes: "512x512",
          type: "image/png",
          purpose: "maskable",
        },
        { src: "/icon.svg", sizes: "any", type: "image/svg+xml" },
      ],
    });
  } finally {
    server.stop(true);
  }
});

test("the icons are served without a session, each as its own type", async () => {
  const server = startServer(0, library);
  try {
    const url = base(server);
    const manifestUrl = await linked(url, "manifest");
    const manifest = (await (await fetch(manifestUrl)).json()) as {
      icons: { src: string; type: string }[];
    };
    const icons: [href: string, type: string][] = [
      ...manifest.icons.map((i): [string, string] => [
        new URL(i.src, manifestUrl).href,
        i.type,
      ]),
      [await linked(url, "icon"), "image/svg+xml"],
      [await linked(url, "apple-touch-icon"), "image/png"],
    ];
    for (const [href, type] of icons) {
      const res = await fetch(href);
      expect(res.status).toBe(200);
      expect(res.headers.get("content-type")).toContain(type);
      expect((await res.arrayBuffer()).byteLength).toBeGreaterThan(0);
    }
  } finally {
    server.stop(true);
  }
});

// ---- Setup ------------------------------------------------------------------

/**
 * Boot the server as a container would, returning the Setup code it printed
 * to its logs (null when it printed none).
 */
function boot(): {
  server: ReturnType<typeof startServer>;
  code: string | null;
} {
  const printed: string[] = [];
  const log = spyOn(console, "log").mockImplementation((...args) => {
    printed.push(args.join(" "));
  });
  try {
    const server = startServer(0, library);
    const line = printed.find((l) => /setup code/i.test(l));
    return {
      server,
      code: line?.match(/([A-Z0-9]{4}(?:-[A-Z0-9]{4})+)/)?.[1] ?? null,
    };
  } finally {
    log.mockRestore();
  }
}

const setUp = (
  server: ReturnType<typeof startServer>,
  body: unknown,
  path = "/api/setup",
) =>
  fetch(`${base(server)}${path}`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });

const CHOICES = { password: "correct horse battery", languages: ["DE", "EN"] };

test("with everyone removed after boot, Setup says a restart prints a code", async () => {
  authCookie("owner");
  const { server, code } = boot();
  try {
    expect(code).toBeNull();
    clearAllAuth(library);
    const res = await setUp(server, { ...CHOICES, code: "AAAA-AAAA-AAAA" });
    expect(res.status).toBe(403);
    expect(((await res.json()) as { error: string }).error).toContain(
      "restart",
    );
  } finally {
    server.stop(true);
  }
});
