import { afterEach, beforeEach, expect, spyOn, test } from "bun:test";
import { generateKeyPairSync, sign } from "node:crypto";
import { rm } from "node:fs/promises";
import {
  clearAllAuth,
  createSession,
  createUser,
  insertCredential,
  SESSION_COOKIE,
  setPassword,
} from "./core/auth.ts";
import { authConfig } from "./core/auth-config.ts";
import { closeLibrary, type Library, openLibrary } from "./core/db.ts";
import { startServer } from "./serve.ts";
import type { ApiDocument, ApiProvider, ApiSearchHit } from "./shared.ts";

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
const pngBlob = () =>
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
const asItems = (v: unknown) => v as ApiItem[];

test("a passkey is added by someone signed in, never by a stranger", async () => {
  const server = startServer(0, library);
  try {
    const url = base(server);
    const options = (cookie?: string) =>
      fetch(`${url}/api/auth/register/options`, {
        method: "POST",
        headers: cookie ? { cookie } : {},
      });
    // Not even while the Library has nobody: its first user comes from Setup.
    expect((await options()).status).toBe(401);
    const cookie = authCookie("owner");
    expect((await options()).status).toBe(401);
    expect(
      (
        await fetch(`${url}/api/auth/register/verify`, {
          method: "POST",
          body: "{}",
        })
      ).status,
    ).toBe(401);
    expect((await options(cookie)).status).toBe(200);
  } finally {
    server.stop(true);
  }
});

test("without ZAYLA_URL, passkeys are not offered and their ceremonies refuse", async () => {
  delete process.env.ZAYLA_URL;
  const cookie = authCookie("owner");
  const server = startServer(0, library);
  try {
    const url = base(server);
    expect(await me(server, cookie)).toMatchObject({
      authenticated: true,
      passkeysOffered: false,
    });
    for (const path of ["register/options", "login/options"]) {
      const res = await fetch(`${url}/api/auth/${path}`, {
        method: "POST",
        headers: { cookie },
      });
      expect(res.status).toBe(409);
      expect(((await res.json()) as { error: string }).error).toMatch(
        /ZAYLA_URL/,
      );
    }
  } finally {
    server.stop(true);
  }
});

test("with ZAYLA_URL, passkeys are offered", async () => {
  const cookie = authCookie("owner");
  const server = startServer(0, library);
  try {
    expect(await me(server, cookie)).toMatchObject({ passkeysOffered: true });
  } finally {
    server.stop(true);
  }
});

// ---- password sign-in ----

/** Give the Library its one user, signing in with `password` (and no passkey). */
async function ownerWithPassword(password: string): Promise<void> {
  await setPassword(
    library,
    createUser(library, "owner", "owner").id,
    password,
  );
}

const signIn = (
  server: ReturnType<typeof startServer>,
  password: unknown,
  headers: Record<string, string> = {},
) =>
  fetch(`${base(server)}/api/auth/password/login`, {
    method: "POST",
    headers: { "Content-Type": "application/json", ...headers },
    body: JSON.stringify({ password }),
  });

/** The session cookie a response set, with its attributes, or "". */
const setSessionCookie = (res: Response): string =>
  res.headers.getSetCookie().find((c) => c.startsWith(`${SESSION_COOKIE}=`)) ??
  "";

/** The session cookie a response set, as `name=value`, ready to send back. */
const sessionFrom = (res: Response): string =>
  setSessionCookie(res).split(";")[0] ?? "";

test("the right password signs the owner in, with no username asked", async () => {
  await ownerWithPassword("correct horse battery");
  const server = startServer(0, library);
  try {
    const res = await signIn(server, "correct horse battery");
    expect(res.status).toBe(200);
    const cookie = sessionFrom(res);
    expect(cookie).not.toBe("");

    const docs = await fetch(`${base(server)}/api/documents`, {
      headers: { cookie },
    });
    expect(docs.status).toBe(200);
  } finally {
    server.stop(true);
  }
});

test("a wrong password is refused, saying no more than when there is no account", async () => {
  const server = startServer(0, library);
  try {
    // Nobody has a password yet…
    const noAccount = await signIn(server, "correct horse battery");
    await ownerWithPassword("correct horse battery");
    // …and now the owner does, but this isn't it.
    const wrong = await signIn(server, "correct horse batteries");

    for (const res of [noAccount, wrong]) {
      expect(res.status).toBe(401);
      expect(sessionFrom(res)).toBe("");
    }
    expect(await wrong.json()).toEqual(await noAccount.json());
    expect((await signIn(server, 12345678)).status).toBe(401);
  } finally {
    server.stop(true);
  }
});

test("the session cookie is Secure only when the browser came over HTTPS", async () => {
  await ownerWithPassword("correct horse battery");
  const server = startServer(0, library);
  try {
    const setCookie = async (headers: Record<string, string>) =>
      setSessionCookie(await signIn(server, "correct horse battery", headers));

    // A LAN address over plain HTTP: a Secure cookie would never come back.
    const plain = await setCookie({ origin: "http://192.168.1.20:3000" });
    expect(plain).toContain("HttpOnly");
    expect(plain).toContain("Max-Age=2592000"); // the usual 30 days
    expect(plain).not.toContain("Secure");

    // Behind a TLS-terminating proxy, the browser's own scheme is what counts.
    expect(await setCookie({ origin: "https://zayla.example.com" })).toContain(
      "Secure",
    );
    expect(await setCookie({ "x-forwarded-proto": "https" })).toContain(
      "Secure",
    );
  } finally {
    server.stop(true);
  }
});

const choosePassword = (
  server: ReturnType<typeof startServer>,
  cookie: string,
  body: { password?: unknown; currentPassword?: unknown },
) =>
  fetch(`${base(server)}/api/auth/password`, {
    method: "PUT",
    headers: { cookie, "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });

const me = async (server: ReturnType<typeof startServer>, cookie: string) =>
  (await (
    await fetch(`${base(server)}/api/auth/me`, { headers: { cookie } })
  ).json()) as { authenticated: boolean; user: { hasPassword: boolean } };

test("a passkey-only user can add a password, and then sign in with it", async () => {
  const server = startServer(0, library);
  try {
    const cookie = authCookie("owner");
    expect((await me(server, cookie)).user.hasPassword).toBe(false);

    const res = await choosePassword(server, cookie, {
      password: "correct horse battery",
    });
    expect(res.status).toBe(200);
    expect((await me(server, cookie)).user.hasPassword).toBe(true);

    const signedIn = await signIn(server, "correct horse battery");
    expect(signedIn.status).toBe(200);
  } finally {
    server.stop(true);
  }
});

test("changing a password takes the current one, and only then replaces it", async () => {
  await ownerWithPassword("correct horse battery");
  const server = startServer(0, library);
  try {
    const cookie = sessionFrom(await signIn(server, "correct horse battery"));
    const next = "tr0ub4dor & three";

    for (const currentPassword of [undefined, "not the password"]) {
      const refused = await choosePassword(server, cookie, {
        password: next,
        currentPassword,
      });
      expect(refused.status).toBe(403);
    }
    expect((await signIn(server, next)).status).toBe(401);

    const changed = await choosePassword(server, cookie, {
      password: next,
      currentPassword: "correct horse battery",
    });
    expect(changed.status).toBe(200);
    expect((await signIn(server, next)).status).toBe(200);
    expect((await signIn(server, "correct horse battery")).status).toBe(401);
    // The session it was changed from carries on.
    expect((await me(server, cookie)).authenticated).toBe(true);
  } finally {
    server.stop(true);
  }
});

test("a password under 8 characters is refused, saying why, and nothing else is", async () => {
  const server = startServer(0, library);
  try {
    const cookie = authCookie("owner");
    for (const password of ["seven77", "", undefined]) {
      const res = await choosePassword(server, cookie, { password });
      expect(res.status).toBe(400);
      expect(((await res.json()) as { error: string }).error).toContain("8");
    }
    expect((await me(server, cookie)).user.hasPassword).toBe(false);

    // No rules beyond the length: eight of anything will do.
    const eight = await choosePassword(server, cookie, {
      password: "aaaaaaaa",
    });
    expect(eight.status).toBe(200);
  } finally {
    server.stop(true);
  }
});

/**
 * A software authenticator holding one P-256 passkey for a new user `owner`
 * (and no password), able to answer a sign-in challenge the way a browser
 * would.
 */
function ownerWithPasskey() {
  const { privateKey, publicKey } = generateKeyPairSync("ec", {
    namedCurve: "P-256",
  });
  const jwk = publicKey.export({ format: "jwk" });
  const coord = (v?: string) => Buffer.from(v ?? "", "base64url");
  // COSE_Key {1: 2 (EC2), 3: -7 (ES256), -1: 1 (P-256), -2: x, -3: y}
  const cose = Buffer.concat([
    Buffer.from([0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20]),
    coord(jwk.x),
    Buffer.from([0x22, 0x58, 0x20]),
    coord(jwk.y),
  ]);
  const credentialId = Buffer.from("test-passkey").toString("base64url");
  insertCredential(library, {
    id: credentialId,
    userId: createUser(library, "owner", "owner").id,
    publicKey: new Uint8Array(cose),
    counter: 0,
    transports: undefined,
    deviceType: "singleDevice",
    backedUp: false,
  });

  return (challenge: string) => {
    const config = authConfig();
    if (!config) throw new Error("these tests set ZAYLA_URL");
    const { rpID, rpOrigin } = config;
    const clientDataJSON = Buffer.from(
      JSON.stringify({ type: "webauthn.get", challenge, origin: rpOrigin }),
    );
    const authenticatorData = Buffer.concat([
      new Bun.CryptoHasher("sha256").update(rpID).digest(),
      Buffer.from([0x05]), // user present + user verified
      Buffer.from([0, 0, 0, 1]), // signature counter
    ]);
    const signature = sign(
      "sha256",
      Buffer.concat([
        authenticatorData,
        new Bun.CryptoHasher("sha256").update(clientDataJSON).digest(),
      ]),
      privateKey,
    );
    return {
      id: credentialId,
      rawId: credentialId,
      type: "public-key",
      clientExtensionResults: {},
      response: {
        clientDataJSON: clientDataJSON.toString("base64url"),
        authenticatorData: authenticatorData.toString("base64url"),
        signature: signature.toString("base64url"),
      },
    };
  };
}

test("a passkey-only user still signs in with their passkey, and no password is asked", async () => {
  const answer = ownerWithPasskey();
  const server = startServer(0, library);
  try {
    const url = base(server);
    const options = await fetch(`${url}/api/auth/login/options`, {
      method: "POST",
    });
    const { challenge } = (await options.json()) as { challenge: string };
    const challengeCookie =
      options.headers.getSetCookie()[0]?.split(";")[0] ?? "";

    const verified = await fetch(`${url}/api/auth/login/verify`, {
      method: "POST",
      headers: { cookie: challengeCookie, "Content-Type": "application/json" },
      body: JSON.stringify(answer(challenge)),
    });
    expect(verified.status).toBe(200);
    const cookie = sessionFrom(verified);
    expect(await me(server, cookie)).toMatchObject({
      authenticated: true,
      user: { hasPassword: false },
    });
    // With no password set, none signs anyone in.
    expect((await signIn(server, "correct horse battery")).status).toBe(401);
  } finally {
    server.stop(true);
  }
});

test("choosing a password requires a session", async () => {
  await ownerWithPassword("correct horse battery");
  const server = startServer(0, library);
  try {
    const res = await choosePassword(server, "", { password: "mine now!" });
    expect(res.status).toBe(401);
    expect((await signIn(server, "mine now!")).status).toBe(401);
  } finally {
    server.stop(true);
  }
});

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

// ---- the Provider -----------------------------------------------------------

/** Ask the Library for its Provider, as Settings does. */
async function providerOf(
  server: ReturnType<typeof startServer>,
  cookie: string,
): Promise<ApiProvider | null> {
  const res = await fetch(`${base(server)}/api/provider`, {
    headers: { cookie },
  });
  return ((await res.json()) as { provider: ApiProvider | null }).provider;
}

/** Choose the Library's Provider, as Settings does. */
const chooseProvider = (
  server: ReturnType<typeof startServer>,
  cookie: string,
  body: unknown,
) =>
  fetch(`${base(server)}/api/provider`, {
    method: "PUT",
    headers: { cookie, "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });

/**
 * A stand-in OpenAI-compatible server: it lists these models, reads every
 * Document as an invoice, and records the requests it was sent.
 */
function fakeModelServer(
  models: string[] = [],
  whileReading: () => Promise<void> = async () => {},
) {
  const seen: { path: string; authorization: string | null }[] = [];
  const server = Bun.serve({
    port: 0,
    async fetch(req) {
      const path = new URL(req.url).pathname;
      seen.push({ path, authorization: req.headers.get("authorization") });
      if (path === "/v1/models")
        return Response.json({ data: models.map((id) => ({ id })) });
      await whileReading();
      return Response.json({
        choices: [
          {
            message: { content: '{"title":"Invoice"}' },
            finish_reason: "stop",
          },
        ],
      });
    },
  });
  return { baseUrl: `http://127.0.0.1:${server.port}/v1`, seen, server };
}

/** Import one small image, returning its hash. */
async function importDocument(
  server: ReturnType<typeof startServer>,
  cookie: string,
): Promise<string> {
  const form = new FormData();
  form.append("files", pngBlob());
  const res = await fetch(`${base(server)}/api/documents`, {
    method: "POST",
    headers: { cookie },
    body: form,
  });
  return asItems(await res.json())[0]?.hash ?? "";
}

test("the Provider requires authentication, to read it as much as to choose it", async () => {
  const server = startServer(0, library);
  try {
    const url = base(server);
    const cookie = authCookie();
    await chooseProvider(server, cookie, {
      baseUrl: "http://127.0.0.1:8001/v1",
      model: "gemma",
    });

    expect((await fetch(`${url}/api/provider`)).status).toBe(401);
    expect(
      (
        await fetch(`${url}/api/provider`, {
          method: "PUT",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ baseUrl: "http://evil.test/v1", model: "x" }),
        })
      ).status,
    ).toBe(401);
    expect(
      (await fetch(`${url}/api/provider`, { method: "DELETE" })).status,
    ).toBe(401);
    expect(
      (await fetch(`${url}/api/provider/models`, { method: "POST" })).status,
    ).toBe(401);
    expect(await providerOf(server, cookie)).toMatchObject({
      baseUrl: "http://127.0.0.1:8001/v1",
    });
  } finally {
    server.stop(true);
  }
});

test("a Library starts with no Provider, and one chosen is read back without its key", async () => {
  const server = startServer(0, library);
  try {
    const cookie = authCookie();
    expect(await providerOf(server, cookie)).toBe(null);

    const res = await chooseProvider(server, cookie, {
      baseUrl: "https://example.test/api/v1",
      model: "qwen/x",
      apiKey: "sk-secret",
    });
    expect(res.status).toBe(200);
    expect(await res.text()).not.toContain("sk-secret");

    const got = await fetch(`${base(server)}/api/provider`, {
      headers: { cookie },
    });
    const text = await got.text();
    expect(text).not.toContain("sk-secret");
    expect(JSON.parse(text).provider).toMatchObject({
      baseUrl: "https://example.test/api/v1",
      model: "qwen/x",
      hasKey: true,
    });
  } finally {
    server.stop(true);
  }
});

test("choosing again keeps the key for the same address, and drops it for another", async () => {
  const server = startServer(0, library);
  try {
    const cookie = authCookie();
    await chooseProvider(server, cookie, {
      baseUrl: "https://example.test/api/v1",
      model: "qwen/x",
      apiKey: "sk-secret",
    });

    await chooseProvider(server, cookie, {
      baseUrl: "https://example.test/api/v1",
      model: "qwen/y",
    });
    expect(await providerOf(server, cookie)).toMatchObject({
      model: "qwen/y",
      hasKey: true,
    });

    await chooseProvider(server, cookie, {
      baseUrl: "http://127.0.0.1:8001/v1",
      model: "gemma",
    });
    expect(await providerOf(server, cookie)).toMatchObject({
      baseUrl: "http://127.0.0.1:8001/v1",
      hasKey: false,
    });
  } finally {
    server.stop(true);
  }
});

test("a key can be removed without choosing a different Provider", async () => {
  const server = startServer(0, library);
  try {
    const cookie = authCookie();
    const chosen = {
      baseUrl: "https://example.test/api/v1",
      model: "qwen/x",
    };
    await chooseProvider(server, cookie, { ...chosen, apiKey: "sk-secret" });

    await chooseProvider(server, cookie, { ...chosen, apiKey: null });

    expect(await providerOf(server, cookie)).toMatchObject({ hasKey: false });
  } finally {
    server.stop(true);
  }
});

test("a Provider needs an address and a model", async () => {
  const server = startServer(0, library);
  try {
    const cookie = authCookie();
    for (const body of [
      { model: "gemma" },
      { baseUrl: "http://127.0.0.1:8001/v1" },
      { baseUrl: "  ", model: "gemma" },
      { baseUrl: "not a url", model: "gemma" },
    ]) {
      const res = await chooseProvider(server, cookie, body);
      expect(res.status).toBe(400);
    }
    expect(await providerOf(server, cookie)).toBe(null);
  } finally {
    server.stop(true);
  }
});

test("OpenRouter is chosen by name, at its own address, with Zero retention unless turned off", async () => {
  const server = startServer(0, library);
  try {
    const cookie = authCookie();

    const res = await chooseProvider(server, cookie, {
      kind: "openrouter",
      model: "qwen/x",
      apiKey: "sk-or",
    });
    expect(res.status).toBe(200);
    expect(await providerOf(server, cookie)).toMatchObject({
      kind: "openrouter",
      baseUrl: "https://openrouter.ai/api/v1",
      model: "qwen/x",
      hasKey: true,
      zeroRetention: true,
    });

    await chooseProvider(server, cookie, {
      kind: "openrouter",
      model: "qwen/x",
      zeroRetention: false,
    });
    expect(await providerOf(server, cookie)).toMatchObject({
      kind: "openrouter",
      hasKey: true,
      zeroRetention: false,
    });
  } finally {
    server.stop(true);
  }
});

test("a Custom Provider has no Zero retention, and can't be pointed at OpenRouter", async () => {
  const server = startServer(0, library);
  try {
    const cookie = authCookie();

    await chooseProvider(server, cookie, {
      kind: "custom",
      baseUrl: "http://127.0.0.1:8001/v1",
      model: "gemma",
    });
    expect(await providerOf(server, cookie)).toMatchObject({
      kind: "custom",
      zeroRetention: false,
    });

    for (const baseUrl of [
      "https://openrouter.ai/api/v1",
      "https://OpenRouter.ai/api/v1/",
    ]) {
      const res = await chooseProvider(server, cookie, {
        kind: "custom",
        baseUrl,
        model: "qwen/x",
      });
      expect(res.status).toBe(400);
      expect(((await res.json()) as { error: string }).error).toContain(
        "OpenRouter",
      );
    }
    expect(await providerOf(server, cookie)).toMatchObject({
      baseUrl: "http://127.0.0.1:8001/v1",
    });
  } finally {
    server.stop(true);
  }
});

test("switching between OpenRouter and Custom never carries a key across", async () => {
  const server = startServer(0, library);
  try {
    const cookie = authCookie();
    await chooseProvider(server, cookie, {
      kind: "custom",
      baseUrl: "https://example.test/api/v1",
      model: "qwen/x",
      apiKey: "sk-custom",
    });

    await chooseProvider(server, cookie, {
      kind: "openrouter",
      model: "qwen/x",
    });

    expect(await providerOf(server, cookie)).toMatchObject({
      kind: "openrouter",
      hasKey: false,
    });
  } finally {
    server.stop(true);
  }
});

test("clearing the Provider leaves the Library with none", async () => {
  const server = startServer(0, library);
  try {
    const cookie = authCookie();
    await chooseProvider(server, cookie, {
      baseUrl: "https://example.test/api/v1",
      model: "qwen/x",
      apiKey: "sk-secret",
    });

    const res = await fetch(`${base(server)}/api/provider`, {
      method: "DELETE",
      headers: { cookie },
    });

    expect(res.status).toBe(200);
    expect(await providerOf(server, cookie)).toBe(null);
  } finally {
    server.stop(true);
  }
});

test("the models an address offers are listed for choosing, in order", async () => {
  const models = fakeModelServer(["qwen/y", "gemma", "qwen/x"]);
  const server = startServer(0, library);
  try {
    const cookie = authCookie();

    const res = await fetch(`${base(server)}/api/provider/models`, {
      method: "POST",
      headers: { cookie, "Content-Type": "application/json" },
      body: JSON.stringify({ baseUrl: models.baseUrl, apiKey: "sk-secret" }),
    });

    expect(res.status).toBe(200);
    expect(await res.json()).toEqual({ models: ["gemma", "qwen/x", "qwen/y"] });
    expect(models.seen[0]).toEqual({
      path: "/v1/models",
      authorization: "Bearer sk-secret",
    });
  } finally {
    server.stop(true);
    models.server.stop(true);
  }
});

test("listing models at the Provider's own address uses the key it already holds", async () => {
  const models = fakeModelServer(["gemma"]);
  const server = startServer(0, library);
  try {
    const cookie = authCookie();
    await chooseProvider(server, cookie, {
      baseUrl: models.baseUrl,
      model: "gemma",
      apiKey: "sk-secret",
    });

    await fetch(`${base(server)}/api/provider/models`, {
      method: "POST",
      headers: { cookie, "Content-Type": "application/json" },
      body: JSON.stringify({ baseUrl: models.baseUrl }),
    });

    expect(models.seen[0]?.authorization).toBe("Bearer sk-secret");
  } finally {
    server.stop(true);
    models.server.stop(true);
  }
});

/**
 * A stand-in for OpenRouter: it offers these models, of which only some have
 * an endpoint that keeps nothing, listed once per host as OpenRouter lists them.
 * A model reads images and PDFs and answers in text unless `architectures` says
 * otherwise.
 */
function fakeOpenRouter(
  models: string[],
  zeroRetention: string[],
  architectures: Record<string, unknown> = {},
) {
  const readsDocuments = {
    input_modalities: ["text", "image", "file"],
    output_modalities: ["text"],
  };
  const server = Bun.serve({
    port: 0,
    fetch(req) {
      const path = new URL(req.url).pathname;
      if (path === "/api/v1/models")
        return Response.json({
          data: models.map((id) => ({
            id,
            architecture: architectures[id] ?? readsDocuments,
          })),
        });
      if (path === "/api/v1/endpoints/zdr")
        return Response.json({
          data: zeroRetention.flatMap((id) => [
            { model_id: id, provider_name: "HostA" },
            { model_id: id, provider_name: "HostB" },
          ]),
        });
      return new Response("not found", { status: 404 });
    },
  });
  const before = process.env.OPENROUTER_BASE_URL;
  process.env.OPENROUTER_BASE_URL = `http://127.0.0.1:${server.port}/api/v1`;
  return {
    stop() {
      if (before === undefined) delete process.env.OPENROUTER_BASE_URL;
      else process.env.OPENROUTER_BASE_URL = before;
      server.stop(true);
    },
  };
}

test("OpenRouter's models are those with a Zero retention host, unless it is turned off", async () => {
  const openRouter = fakeOpenRouter(
    ["qwen/x", "gemma", "kept/logs"],
    ["qwen/x", "gemma"],
  );
  const server = startServer(0, library);
  try {
    const cookie = authCookie();
    const list = async (body: unknown) =>
      (
        await fetch(`${base(server)}/api/provider/models`, {
          method: "POST",
          headers: { cookie, "Content-Type": "application/json" },
          body: JSON.stringify(body),
        })
      ).json();

    expect(await list({ kind: "openrouter" })).toEqual({
      models: ["gemma", "qwen/x"],
    });
    expect(await list({ kind: "openrouter", zeroRetention: false })).toEqual({
      models: ["gemma", "kept/logs", "qwen/x"],
    });
  } finally {
    server.stop(true);
    openRouter.stop();
  }
});

test("OpenRouter's models are only those that read images and PDFs themselves and answer in text", async () => {
  const offered = [
    "reads/all",
    "reads/all:batch",
    "needs/ocr",
    "text/only",
    "no/images",
    "draws/too",
    "says/nothing",
  ];
  const openRouter = fakeOpenRouter(offered, offered, {
    "needs/ocr": {
      input_modalities: ["text", "image"],
      output_modalities: ["text"],
    },
    "text/only": { input_modalities: ["text"], output_modalities: ["text"] },
    "no/images": {
      input_modalities: ["text", "file"],
      output_modalities: ["text"],
    },
    "draws/too": {
      input_modalities: ["text", "image", "file"],
      output_modalities: ["text", "image"],
    },
    "says/nothing": {},
  });
  const server = startServer(0, library);
  try {
    const cookie = authCookie();
    const list = async (body: unknown) =>
      (
        await fetch(`${base(server)}/api/provider/models`, {
          method: "POST",
          headers: { cookie, "Content-Type": "application/json" },
          body: JSON.stringify(body),
        })
      ).json();

    expect(await list({ kind: "openrouter" })).toEqual({
      models: ["reads/all"],
    });
    expect(await list({ kind: "openrouter", zeroRetention: false })).toEqual({
      models: ["reads/all"],
    });
  } finally {
    server.stop(true);
    openRouter.stop();
  }
});

test("a model OpenRouter hosts with Zero retention but does not otherwise list is not offered", async () => {
  const openRouter = fakeOpenRouter(
    ["reads/all"],
    ["reads/all", "embeds/only"],
  );
  const server = startServer(0, library);
  try {
    const res = await fetch(`${base(server)}/api/provider/models`, {
      method: "POST",
      headers: { cookie: authCookie(), "Content-Type": "application/json" },
      body: JSON.stringify({ kind: "openrouter" }),
    });

    expect(await res.json()).toEqual({ models: ["reads/all"] });
  } finally {
    server.stop(true);
    openRouter.stop();
  }
});

test("models aren't listed for a Custom Provider at OpenRouter's address", async () => {
  const server = startServer(0, library);
  try {
    const cookie = authCookie();

    const res = await fetch(`${base(server)}/api/provider/models`, {
      method: "POST",
      headers: { cookie, "Content-Type": "application/json" },
      body: JSON.stringify({
        kind: "custom",
        baseUrl: "https://openrouter.ai/api/v1",
      }),
    });

    expect(res.status).toBe(400);
    expect(((await res.json()) as { error: string }).error).toContain(
      "choose OpenRouter instead",
    );
  } finally {
    server.stop(true);
  }
});

test("OpenRouter's models aren't listed at all when its Zero retention list can't be read", async () => {
  const models = Bun.serve({
    port: 0,
    fetch(req) {
      return new URL(req.url).pathname === "/api/v1/models"
        ? Response.json({ data: [] })
        : new Response("down", { status: 503 });
    },
  });
  const before = process.env.OPENROUTER_BASE_URL;
  process.env.OPENROUTER_BASE_URL = `http://127.0.0.1:${models.port}/api/v1`;
  const server = startServer(0, library);
  try {
    const res = await fetch(`${base(server)}/api/provider/models`, {
      method: "POST",
      headers: { cookie: authCookie(), "Content-Type": "application/json" },
      body: JSON.stringify({ kind: "openrouter" }),
    });

    expect(res.status).toBe(502);
  } finally {
    if (before === undefined) delete process.env.OPENROUTER_BASE_URL;
    else process.env.OPENROUTER_BASE_URL = before;
    server.stop(true);
    models.stop(true);
  }
});

test("an address that cannot list its models says so, rather than offering none", async () => {
  const server = startServer(0, library);
  try {
    const cookie = authCookie();

    const res = await fetch(`${base(server)}/api/provider/models`, {
      method: "POST",
      headers: { cookie, "Content-Type": "application/json" },
      body: JSON.stringify({ baseUrl: "http://127.0.0.1:1/v1" }),
    });

    expect(res.status).toBe(502);
    expect(((await res.json()) as { error: string }).error).toBeTruthy();
  } finally {
    server.stop(true);
  }
});

test("a Document filed with no Provider waits to be read, rather than failing", async () => {
  const server = startServer(0, library);
  try {
    const cookie = authCookie();
    const hash = await importDocument(server, cookie);

    const res = await fetch(`${base(server)}/api/documents/${hash}/enrich`, {
      method: "POST",
      headers: { cookie },
    });

    expect(res.status).toBe(409);
    expect(await res.json()).toMatchObject({ noProvider: true });
    const list = asItems(
      await (
        await fetch(`${base(server)}/api/documents`, { headers: { cookie } })
      ).json(),
    );
    expect(list[0]?.status).toBe("imported");
  } finally {
    server.stop(true);
  }
});

test("a Document is read by the Provider the Library chose", async () => {
  const models = fakeModelServer();
  const server = startServer(0, library);
  try {
    const cookie = authCookie();
    await chooseProvider(server, cookie, {
      baseUrl: models.baseUrl,
      model: "gemma",
      apiKey: "sk-secret",
    });
    const hash = await importDocument(server, cookie);

    const res = await fetch(`${base(server)}/api/documents/${hash}/enrich`, {
      method: "POST",
      headers: { cookie },
    });

    expect(res.status).toBe(200);
    expect(await res.json()).toMatchObject({
      status: "enriched",
      title: "Invoice",
    });
    expect(models.seen[0]).toEqual({
      path: "/v1/chat/completions",
      authorization: "Bearer sk-secret",
    });
  } finally {
    server.stop(true);
    models.server.stop(true);
  }
});

test("a Document says which model made the reading it has, and a new reading replaces it", async () => {
  const models = fakeModelServer();
  const server = startServer(0, library);
  try {
    const cookie = authCookie();
    const hash = await importDocument(server, cookie);
    const read = async (model: string) => {
      await chooseProvider(server, cookie, { baseUrl: models.baseUrl, model });
      const res = await fetch(`${base(server)}/api/documents/${hash}/enrich`, {
        method: "POST",
        headers: { cookie },
      });
      return (await res.json()) as ApiDocument;
    };

    const listed = asItems(
      await (
        await fetch(`${base(server)}/api/documents`, { headers: { cookie } })
      ).json(),
    );
    expect(listed[0]?.readBy).toBeNull();
    expect((await read("gemma")).readBy).toBe("gemma");
    expect((await read("qwen")).readBy).toBe("qwen");
  } finally {
    server.stop(true);
    models.server.stop(true);
  }
});

test("each user chooses their own Provider, and never sees another's", async () => {
  const server = startServer(0, library);
  try {
    const ada = authCookie("ada");
    const ben = authCookie("ben");
    await chooseProvider(server, ada, {
      baseUrl: "https://example.test/api/v1",
      model: "qwen/x",
      apiKey: "sk-ada",
    });

    expect(await providerOf(server, ben)).toBe(null);

    await chooseProvider(server, ben, {
      baseUrl: "http://127.0.0.1:8001/v1",
      model: "gemma",
    });
    await fetch(`${base(server)}/api/provider`, {
      method: "DELETE",
      headers: { cookie: ben },
    });

    expect(await providerOf(server, ada)).toMatchObject({
      baseUrl: "https://example.test/api/v1",
      model: "qwen/x",
      hasKey: true,
    });
    expect(await providerOf(server, ben)).toBe(null);
  } finally {
    server.stop(true);
  }
});

test("listing models never uses another user's key, even at the same address", async () => {
  const models = fakeModelServer(["gemma"]);
  const server = startServer(0, library);
  try {
    const ada = authCookie("ada");
    const ben = authCookie("ben");
    await chooseProvider(server, ada, {
      baseUrl: models.baseUrl,
      model: "gemma",
      apiKey: "sk-ada",
    });

    await fetch(`${base(server)}/api/provider/models`, {
      method: "POST",
      headers: { cookie: ben, "Content-Type": "application/json" },
      body: JSON.stringify({ baseUrl: models.baseUrl }),
    });

    expect(models.seen[0]?.authorization).toBeNull();
  } finally {
    server.stop(true);
    models.server.stop(true);
  }
});

test("a Document is read by the Provider of the user who asked, with that user's key", async () => {
  const adaModels = fakeModelServer();
  const benModels = fakeModelServer();
  const server = startServer(0, library);
  try {
    const ada = authCookie("ada");
    const ben = authCookie("ben");
    const carol = authCookie("carol");
    await chooseProvider(server, ada, {
      baseUrl: adaModels.baseUrl,
      model: "gemma",
      apiKey: "sk-ada",
    });
    await chooseProvider(server, ben, {
      baseUrl: benModels.baseUrl,
      model: "qwen/x",
      apiKey: "sk-ben",
    });
    const hash = await importDocument(server, ada);
    const enrichAs = (cookie: string) =>
      fetch(`${base(server)}/api/documents/${hash}/enrich`, {
        method: "POST",
        headers: { cookie },
      });

    const res = await enrichAs(ben);

    expect(res.status).toBe(200);
    expect(adaModels.seen).toEqual([]);
    expect(benModels.seen[0]).toEqual({
      path: "/v1/chat/completions",
      authorization: "Bearer sk-ben",
    });
    // A user with no Provider is not lent anyone else's.
    const waiting = await enrichAs(carol);
    expect(waiting.status).toBe(409);
    expect(await waiting.json()).toMatchObject({ noProvider: true });
  } finally {
    server.stop(true);
    adaModels.server.stop(true);
    benModels.server.stop(true);
  }
});

test("a Document Deleted while it was being read answers not found, and stays Deleted", async () => {
  const server = startServer(0, library);
  const url = base(server);
  const cookie = authCookie();
  let hash = "";
  const models = fakeModelServer([], async () => {
    await fetch(`${url}/api/documents/${hash}`, {
      method: "DELETE",
      headers: { cookie },
    });
  });
  try {
    await chooseProvider(server, cookie, {
      baseUrl: models.baseUrl,
      model: "gemma",
    });
    hash = await importDocument(server, cookie);

    const res = await fetch(`${url}/api/documents/${hash}/enrich`, {
      method: "POST",
      headers: { cookie },
    });

    expect(res.status).toBe(404);
    const list = asItems(
      await (
        await fetch(`${url}/api/documents`, { headers: { cookie } })
      ).json(),
    );
    expect(list).toEqual([]);
  } finally {
    server.stop(true);
    models.server.stop(true);
  }
});

// ---- searching --------------------------------------------------------------

/** What a stand-in model reads one Document as: its metadata, and its Transcription if any. */
type Reading = { meta: Record<string, unknown>; transcription?: string };

/** A small image of its own, so each Document in one Library is a different one. */
const distinctPng = (n: number, name: string) =>
  new File(
    [new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, n])],
    name,
    { type: "image/png" },
  );

/**
 * A Library holding one Document per reading, each read by a stand-in model as
 * given, in order. A null reading leaves its Document filed but unread, under the
 * filename `unread-<n>.png`.
 */
async function libraryOf(readings: (Reading | null)[]) {
  const server = startServer(0, library);
  const cookie = authCookie();
  const queue: Reading[] = [];
  const models = Bun.serve({
    port: 0,
    fetch() {
      const r = queue.shift() ?? { meta: {} };
      const content =
        JSON.stringify(r.meta) +
        (r.transcription ? `\n---TRANSCRIPTION---\n${r.transcription}` : "");
      return Response.json({
        choices: [{ message: { content }, finish_reason: "stop" }],
      });
    },
  });
  await chooseProvider(server, cookie, {
    baseUrl: `http://127.0.0.1:${models.port}/v1`,
    model: "gemma",
  });

  /** Have the stand-in model read one Document (again), as this. */
  const read = async (hash: string, reading: Reading) => {
    queue.push(reading);
    const res = await fetch(`${base(server)}/api/documents/${hash}/enrich`, {
      method: "POST",
      headers: { cookie },
    });
    expect(res.status).toBe(200);
  };

  const hashes: string[] = [];
  for (const [n, reading] of readings.entries()) {
    const form = new FormData();
    form.append(
      "files",
      distinctPng(n, reading ? "shot.png" : `unread-${n}.png`),
    );
    const res = await fetch(`${base(server)}/api/documents`, {
      method: "POST",
      headers: { cookie },
      body: form,
    });
    const hash = asItems(await res.json())[0]?.hash ?? "";
    hashes.push(hash);
    if (reading) await read(hash, reading);
  }
  return {
    server,
    cookie,
    hashes,
    read,
    stop() {
      server.stop(true);
      models.stop(true);
    },
  };
}

type SearchLibrary = Awaited<ReturnType<typeof libraryOf>>;

/** Search the Library as the search box does, returning the hits in order. */
async function search(
  lib: SearchLibrary,
  query: string,
): Promise<ApiSearchHit[]> {
  const res = await fetch(
    `${base(lib.server)}/api/search?q=${encodeURIComponent(query)}`,
    { headers: { cookie: lib.cookie } },
  );
  expect(res.status).toBe(200);
  return (await res.json()) as ApiSearchHit[];
}

// Typed to take `lib.hashes[n]` on the expected side as it comes.
const found = async (
  lib: SearchLibrary,
  query: string,
): Promise<(string | undefined)[]> =>
  (await search(lib, query)).map((h) => h.hash);

test("reading a Document again replaces what it can be found by", async () => {
  const lib = await libraryOf([
    { meta: { title: "Invoice" }, transcription: "Nordhaus AG" },
  ]);
  const [d = ""] = lib.hashes;
  try {
    await lib.read(d, {
      meta: { title: "Invoice" },
      transcription: "Lindenhof AG",
    });
    expect(await found(lib, "lindenhof")).toEqual([d]);
    expect(await found(lib, "nordhaus")).toEqual([]);
  } finally {
    lib.stop();
  }
});

// ---- Reading languages ----------------------------------------------------

/** Ask for the session user's Reading languages, as Settings does. */
async function languagesOf(
  server: ReturnType<typeof startServer>,
  cookie: string,
): Promise<string[]> {
  const res = await fetch(`${base(server)}/api/reading-languages`, {
    headers: { cookie },
  });
  expect(res.status).toBe(200);
  return ((await res.json()) as { languages: string[] }).languages;
}

/** Replace the session user's Reading languages, as Settings does. */
const chooseLanguages = (
  server: ReturnType<typeof startServer>,
  cookie: string,
  languages: unknown,
) =>
  fetch(`${base(server)}/api/reading-languages`, {
    method: "PUT",
    headers: { cookie, "Content-Type": "application/json" },
    body: JSON.stringify({ languages }),
  });

/** The Documents as this user is served them. */
async function documentsAs(
  server: ReturnType<typeof startServer>,
  cookie: string,
): Promise<ApiDocument[]> {
  const res = await fetch(`${base(server)}/api/documents`, {
    headers: { cookie },
  });
  return (await res.json()) as ApiDocument[];
}

/** The title and summary this user is shown for the Library's only Document. */
const shownTo = async (lib: SearchLibrary, cookie: string = lib.cookie) => {
  const [d] = await documentsAs(lib.server, cookie);
  return { title: d?.title, summary: d?.summary };
};

test("Reading languages require authentication, to read them as much as to choose them", async () => {
  const server = startServer(0, library);
  try {
    const get = await fetch(`${base(server)}/api/reading-languages`);
    const put = await fetch(`${base(server)}/api/reading-languages`, {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ languages: ["DE"] }),
    });

    expect(get.status).toBe(401);
    expect(put.status).toBe(401);
  } finally {
    server.stop(true);
  }
});

test("a user reads in English until they choose, and their choice is read back in order", async () => {
  const server = startServer(0, library);
  try {
    const cookie = authCookie();
    expect(await languagesOf(server, cookie)).toEqual(["EN"]);

    const res = await chooseLanguages(server, cookie, ["de", "AR", "fr"]);

    expect(res.status).toBe(200);
    expect(await res.json()).toEqual({ languages: ["DE", "AR", "FR"] });
    expect(await languagesOf(server, cookie)).toEqual(["DE", "AR", "FR"]);
  } finally {
    server.stop(true);
  }
});

test("Reading languages are 1 to 4 ISO 639-1 codes, none twice, and anything else is refused", async () => {
  const server = startServer(0, library);
  try {
    const cookie = authCookie();
    await chooseLanguages(server, cookie, ["DE"]);

    for (const refused of [
      [],
      ["EN", "DE", "FR", "AR", "IT"],
      ["XX"],
      ["English"],
      ["DE", "de"],
      [7],
      "DE",
      null,
    ]) {
      const res = await chooseLanguages(server, cookie, refused);
      expect(res.status).toBe(400);
      expect(await res.json()).toMatchObject({ error: expect.any(String) });
    }
    // Nothing refused replaced the list.
    expect(await languagesOf(server, cookie)).toEqual(["DE"]);
  } finally {
    server.stop(true);
  }
});

test("each user's Reading languages are their own", async () => {
  const server = startServer(0, library);
  try {
    const ada = authCookie("ada");
    const ben = authCookie("ben");

    await chooseLanguages(server, ada, ["AR"]);

    expect(await languagesOf(server, ada)).toEqual(["AR"]);
    expect(await languagesOf(server, ben)).toEqual(["EN"]);
  } finally {
    server.stop(true);
  }
});

test("a Document is read in the Reading languages of the user who asked, named in the prompt", async () => {
  const prompts: string[] = [];
  const models = Bun.serve({
    port: 0,
    async fetch(req) {
      const body = (await req.json()) as {
        messages: { content: unknown }[];
      };
      prompts.push(String(body.messages[0]?.content));
      return Response.json({
        choices: [
          {
            message: {
              content: JSON.stringify({
                title: { DE: "Rechnung", AR: "فاتورة" },
                summary: { DE: "Eine Rechnung.", AR: "فاتورة كهرباء." },
              }),
            },
            finish_reason: "stop",
          },
        ],
      });
    },
  });
  const server = startServer(0, library);
  try {
    const cookie = authCookie();
    await chooseProvider(server, cookie, {
      baseUrl: `http://127.0.0.1:${models.port}/v1`,
      model: "gemma",
    });
    await chooseLanguages(server, cookie, ["DE", "AR"]);
    const hash = await importDocument(server, cookie);

    const res = await fetch(`${base(server)}/api/documents/${hash}/enrich`, {
      method: "POST",
      headers: { cookie },
    });

    expect(res.status).toBe(200);
    expect(prompts[0]).toContain("German");
    expect(prompts[0]).toContain("Arabic");
    expect(await res.json()).toMatchObject({
      title: "Rechnung",
      summary: "Eine Rechnung.",
    });
  } finally {
    server.stop(true);
    models.stop(true);
  }
});

/** A reading in German, with its title and summary written in these languages. */
const writtenIn = (
  languages: string[],
  texts: Record<string, string>,
): Reading => ({
  meta: {
    languages,
    title: texts,
    summary: Object.fromEntries(
      Object.entries(texts).map(([code, title]) => [code, `${title}.`]),
    ),
  },
});

test("removing a Reading language discards nothing: search still finds what was written in it", async () => {
  const lib = await libraryOf([
    writtenIn(["DE"], { EN: "Lease", FR: "Bail de location" }),
  ]);
  try {
    await chooseLanguages(lib.server, lib.cookie, ["EN"]);

    expect(await found(lib, "bail")).toEqual([lib.hashes[0]]);
    expect(await found(lib, "location")).toEqual([lib.hashes[0]]);
    // And taking the language back shows it again, with nothing read anew.
    await chooseLanguages(lib.server, lib.cookie, ["FR"]);
    expect((await shownTo(lib)).title).toBe("Bail de location");
  } finally {
    lib.stop();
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

test("Setup refuses a missing or wrong code before anything else", async () => {
  const { server, code } = boot();
  try {
    expect(code).not.toBeNull();
    const finish = { password: "correct horse battery", languages: ["EN"] };
    for (const wrong of [undefined, "", "AAAA-AAAA-AAAA"]) {
      for (const path of ["/api/setup/code", "/api/setup"]) {
        const res = await setUp(server, { ...finish, code: wrong }, path);
        expect(res.status).toBe(403);
        expect(sessionFrom(res)).toBe("");
      }
    }
    // Nothing was created: the Library still needs Setup.
    const probe = (await (
      await fetch(`${base(server)}/api/auth/me`)
    ).json()) as { needsSetup: boolean };
    expect(probe.needsSetup).toBe(true);
    expect((await setUp(server, { code }, "/api/setup/code")).status).toBe(200);
  } finally {
    server.stop(true);
  }
});

const CHOICES = { password: "correct horse battery", languages: ["DE", "EN"] };

test("Setup requires an acceptable password, and creates nobody without one", async () => {
  const { server, code } = boot();
  try {
    for (const password of [undefined, "", "seven77"]) {
      const res = await setUp(server, { ...CHOICES, code, password });
      expect(res.status).toBe(400);
      expect(((await res.json()) as { error: string }).error).toContain("8");
    }
    const probe = (await (
      await fetch(`${base(server)}/api/auth/me`)
    ).json()) as { needsSetup: boolean };
    expect(probe.needsSetup).toBe(true);
  } finally {
    server.stop(true);
  }
});

test("finishing Setup signs the owner in, with their password and Reading languages", async () => {
  const { server, code } = boot();
  try {
    const res = await setUp(server, { ...CHOICES, code });
    expect(res.status).toBe(200);
    const cookie = sessionFrom(res);
    expect((await me(server, cookie)).authenticated).toBe(true);
    expect((await me(server, cookie)).user.hasPassword).toBe(true);
    const langs = await fetch(`${base(server)}/api/reading-languages`, {
      headers: { cookie },
    });
    expect(await langs.json()).toEqual({ languages: ["DE", "EN"] });
    // The password chosen is the one that signs in from now on.
    expect((await signIn(server, "correct horse battery")).status).toBe(200);
  } finally {
    server.stop(true);
  }
});

test("the Provider can be skipped, and then Documents are filed and wait to be read", async () => {
  const { server, code } = boot();
  try {
    const cookie = sessionFrom(await setUp(server, { ...CHOICES, code }));
    expect(await providerOf(server, cookie)).toBeNull();
    const hash = await importDocument(server, cookie);
    const res = await fetch(`${base(server)}/api/documents/${hash}/enrich`, {
      method: "POST",
      headers: { cookie },
    });
    expect(res.status).toBe(409);
    expect(await res.json()).toMatchObject({ noProvider: true });
  } finally {
    server.stop(true);
  }
});

test("a Provider chosen in Setup reads the owner's Documents, its models listed first", async () => {
  const models = fakeModelServer(["gemma", "qwen"]);
  const { server, code } = boot();
  try {
    const listed = await setUp(
      server,
      { code, baseUrl: models.baseUrl, apiKey: "sk-secret" },
      "/api/setup/models",
    );
    expect(await listed.json()).toEqual({ models: ["gemma", "qwen"] });
    expect(models.seen[0]?.authorization).toBe("Bearer sk-secret");

    const cookie = sessionFrom(
      await setUp(server, {
        ...CHOICES,
        code,
        provider: {
          baseUrl: models.baseUrl,
          model: "gemma",
          apiKey: "sk-secret",
        },
      }),
    );
    expect(await providerOf(server, cookie)).toMatchObject({
      baseUrl: models.baseUrl,
      model: "gemma",
      hasKey: true,
    });
    const hash = await importDocument(server, cookie);
    const res = await fetch(`${base(server)}/api/documents/${hash}/enrich`, {
      method: "POST",
      headers: { cookie },
    });
    expect(res.status).toBe(200);
  } finally {
    server.stop(true);
    models.server.stop(true);
  }
});

test("OpenRouter chosen in Setup has Zero retention, and its models are listed with it", async () => {
  const openRouter = fakeOpenRouter(["qwen/x", "kept/logs"], ["qwen/x"]);
  const { server, code } = boot();
  try {
    const listed = await setUp(
      server,
      { code, kind: "openrouter" },
      "/api/setup/models",
    );
    expect(await listed.json()).toEqual({ models: ["qwen/x"] });

    const cookie = sessionFrom(
      await setUp(server, {
        ...CHOICES,
        code,
        provider: { kind: "openrouter", model: "qwen/x", apiKey: "sk-or" },
      }),
    );
    expect(await providerOf(server, cookie)).toMatchObject({
      kind: "openrouter",
      model: "qwen/x",
      hasKey: true,
      zeroRetention: true,
    });
  } finally {
    server.stop(true);
    openRouter.stop();
  }
});

test("Setup closes once a user exists, and a Library booted with one prints no code", async () => {
  const first = boot();
  try {
    expect(
      (await setUp(first.server, { ...CHOICES, code: first.code })).status,
    ).toBe(200);
    // Not a second time, with the very same code.
    for (const path of ["/api/setup/code", "/api/setup/models", "/api/setup"]) {
      const res = await setUp(
        first.server,
        { ...CHOICES, code: first.code, password: "another password" },
        path,
      );
      expect(res.status).toBe(403);
    }
    expect((await signIn(first.server, "another password")).status).toBe(401);
    const probe = (await (
      await fetch(`${base(first.server)}/api/auth/me`)
    ).json()) as { needsSetup: boolean };
    expect(probe.needsSetup).toBe(false);
  } finally {
    first.server.stop(true);
  }

  const again = boot();
  try {
    expect(again.code).toBeNull();
  } finally {
    again.server.stop(true);
  }
});

test("a passkey-only owner never sees Setup", async () => {
  ownerWithPasskey();
  const { server, code } = boot();
  try {
    expect(code).toBeNull();
    const probe = (await (
      await fetch(`${base(server)}/api/auth/me`)
    ).json()) as { needsSetup: boolean };
    expect(probe.needsSetup).toBe(false);
  } finally {
    server.stop(true);
  }
});

test("each boot with no user prints a fresh Setup code, and only the current one works", async () => {
  const before = boot();
  before.server.stop(true);
  const { server, code } = boot();
  try {
    expect(code).not.toBe(before.code);
    expect(
      (await setUp(server, { code: before.code }, "/api/setup/code")).status,
    ).toBe(403);
    // Typed loosely, the current one is still recognised.
    const loose = code?.toLowerCase().replaceAll("-", " ");
    expect(
      (await setUp(server, { code: loose }, "/api/setup/code")).status,
    ).toBe(200);
  } finally {
    server.stop(true);
  }
});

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
