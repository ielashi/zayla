/**
 * The OAuth authorization server in the detail an agent's OAuth library
 * relies on: the metadata documents whole, the refusals at each step and how
 * they are sent, the pages a person sees, and how a Connection is kept on
 * disk. The flow itself, end to end, is in connect-agent.test.ts.
 */

import { expect, test } from "bun:test";
import { join } from "node:path";
import { parse } from "yaml";
import { type RunningZayla, reader, signIn, writer } from "./backend.ts";
import { putAwayAfterEach } from "./cleanup.ts";
import { newLibrary, writeUser } from "./library.ts";

/** The address the server is told it is opened at, which is not where the tests reach it. */
const ZAYLA_URL = "https://zayla.example.com";
const REDIRECT_URI = "https://agent.example.org/oauth/callback";
const PASSWORD = "correct horse battery";

let zayla: RunningZayla | null = null;
let library = "";

putAwayAfterEach(() => [zayla, library]);

/** A server over a Library whose one user signs in with PASSWORD. */
async function start(backend = reader) {
  library = await newLibrary();
  const { id } = await writeUser(library, {
    username: "owner",
    password: PASSWORD,
  });
  zayla = await backend.start(library, { zaylaUrl: ZAYLA_URL });
  return { zayla, userId: id };
}

function register(
  zayla: RunningZayla,
  client: Record<string, unknown> = {
    client_name: "Example Agent",
    redirect_uris: [REDIRECT_URI],
  },
) {
  return fetch(`${zayla.url}/oauth/register`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(client),
  });
}

async function clientId(
  zayla: RunningZayla,
  redirectUris = [REDIRECT_URI],
): Promise<string> {
  const res = await register(zayla, {
    client_name: "Example Agent",
    redirect_uris: redirectUris,
  });
  return ((await res.json()) as { client_id: string }).client_id;
}

function pkce() {
  const verifier = Buffer.from(
    crypto.getRandomValues(new Uint8Array(32)),
  ).toString("base64url");
  const challenge = new Bun.CryptoHasher("sha256")
    .update(verifier)
    .digest("base64url");
  return { verifier, challenge };
}

/** Open the approval page as `session`, with these parameters over sensible ones. */
function authorize(
  zayla: RunningZayla,
  session: string,
  params: Record<string, string | null>,
) {
  const query = new URLSearchParams();
  for (const [key, value] of Object.entries({
    response_type: "code",
    redirect_uri: REDIRECT_URI,
    code_challenge: pkce().challenge,
    code_challenge_method: "S256",
    state: "xyz",
    ...params,
  }))
    if (value !== null) query.set(key, value);
  return fetch(`${zayla.url}/oauth/authorize?${query}`, {
    headers: { Cookie: session },
    redirect: "manual",
  });
}

/** The approval request id a page carries. */
const requestOn = (page: string) =>
  page.match(/name="request" value="([^"]+)"/)?.[1] ?? "";

function answer(
  zayla: RunningZayla,
  session: string,
  request: string,
  decision = "allow",
) {
  return fetch(`${zayla.url}/oauth/authorize`, {
    method: "POST",
    headers: { Cookie: session },
    body: new URLSearchParams({ request, decision }),
    redirect: "manual",
  });
}

/** Approve `client` as `session`, returning the code and the verifier that goes with it. */
async function approve(
  zayla: RunningZayla,
  session: string,
  client: string,
  redirectUri = REDIRECT_URI,
) {
  const { verifier, challenge } = pkce();
  const page = await authorize(zayla, session, {
    client_id: client,
    redirect_uri: redirectUri,
    code_challenge: challenge,
  });
  const allowed = await answer(zayla, session, requestOn(await page.text()));
  const code =
    new URL(allowed.headers.get("Location") ?? "").searchParams.get("code") ??
    "";
  return { code, verifier };
}

function token(zayla: RunningZayla, form: Record<string, string>) {
  return fetch(`${zayla.url}/oauth/token`, {
    method: "POST",
    body: new URLSearchParams(form),
  });
}

/** Where a refusal sent the agent back to, with what it said. */
function sentBack(res: Response) {
  expect(res.status).toBe(302);
  expect(res.headers.get("Cache-Control")).toBe("no-store");
  const back = new URL(res.headers.get("Location") ?? "");
  expect(`${back.origin}${back.pathname}`).toBe(REDIRECT_URI);
  return Object.fromEntries(back.searchParams);
}

/** Check a page a person sees is locked down as every such page is. */
function expectLockedDownPage(res: Response) {
  expect(res.headers.get("Content-Type")).toBe("text/html; charset=utf-8");
  expect(res.headers.get("Content-Security-Policy")).toBe(
    "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'",
  );
  expect(res.headers.get("X-Frame-Options")).toBe("DENY");
  expect(res.headers.get("Cache-Control")).toBe("no-store");
  expect(res.headers.get("Referrer-Policy")).toBe("no-referrer");
}

test("both metadata documents say all an agent needs, the protected resource at its path and bare", async () => {
  const { zayla } = await start();

  const server = await fetch(
    `${zayla.url}/.well-known/oauth-authorization-server`,
  );
  expect(await server.json()).toEqual({
    issuer: ZAYLA_URL,
    authorization_endpoint: `${ZAYLA_URL}/oauth/authorize`,
    token_endpoint: `${ZAYLA_URL}/oauth/token`,
    registration_endpoint: `${ZAYLA_URL}/oauth/register`,
    response_types_supported: ["code"],
    grant_types_supported: ["authorization_code", "refresh_token"],
    code_challenge_methods_supported: ["S256"],
    token_endpoint_auth_methods_supported: ["none"],
    authorization_response_iss_parameter_supported: true,
  });
  for (const path of [
    "/.well-known/oauth-protected-resource/mcp",
    "/.well-known/oauth-protected-resource",
  ]) {
    const resource = await fetch(`${zayla.url}${path}`);
    expect(await resource.json()).toEqual({
      resource: `${ZAYLA_URL}/mcp`,
      authorization_servers: [ZAYLA_URL],
      bearer_methods_supported: ["header"],
    });
  }
});

test("registering answers the whole client, uncached, as a public client", async () => {
  const { zayla } = await start();

  const res = await register(zayla);
  expect(res.status).toBe(201);
  expect(res.headers.get("Cache-Control")).toBe("no-store");
  expect(await res.json()).toEqual({
    client_id: expect.any(String),
    client_id_issued_at: expect.any(Number),
    client_name: "Example Agent",
    redirect_uris: [REDIRECT_URI],
    token_endpoint_auth_method: "none",
    grant_types: ["authorization_code", "refresh_token"],
    response_types: ["code"],
  });
});

test("a client's name is trimmed and cut to 100 characters, and one with none is an unnamed app", async () => {
  const { zayla } = await start();
  const named = async (client_name: unknown) =>
    (
      (await (
        await register(zayla, { client_name, redirect_uris: [REDIRECT_URI] })
      ).json()) as { client_name: string }
    ).client_name;

  expect(await named("  Spaced Agent  ")).toBe("Spaced Agent");
  expect(await named("x".repeat(150))).toBe("x".repeat(100));
  expect(await named(undefined)).toBe("An unnamed app");
  expect(await named("   ")).toBe("An unnamed app");
});

test("an app's own scheme and this machine's addresses may be sent back to; a fragment may not", async () => {
  const { zayla } = await start();

  for (const uri of [
    "myapp://callback",
    "http://127.0.0.1:8080/cb",
    "http://[::1]:8080/cb",
  ])
    expect((await register(zayla, { redirect_uris: [uri] })).status).toBe(201);
  for (const uri of [
    "https://agent.example.org/cb#frag",
    "data:text/html,hi",
    "file:///etc/passwd",
  ]) {
    const refused = await register(zayla, { redirect_uris: [uri] });
    expect(refused.status).toBe(400);
    expect(refused.headers.get("Cache-Control")).toBe("no-store");
    expect(await refused.json()).toEqual({
      error: "invalid_redirect_uri",
      error_description:
        "redirect_uris must be HTTPS addresses, HTTP ones on this machine, or an app's own scheme",
    });
  }
});

test("an unknown client, or an address it never registered, gets a page saying it can't connect", async () => {
  const { zayla } = await start();
  const session = await signIn(zayla, PASSWORD);
  const client = await clientId(zayla);

  for (const [params, why] of [
    [
      { client_id: "nobody" },
      "registered with Zayla. Try connecting from the app again.",
    ],
    [
      { client_id: client, redirect_uri: "https://elsewhere.example.org/cb" },
      "The address it asked to be sent back to",
    ],
  ] as const) {
    const page = await authorize(zayla, session, params);
    expect(page.status).toBe(400);
    expectLockedDownPage(page);
    const html = await page.text();
    expect(html).toContain("This app can't connect");
    expect(html).toContain(why);
    expect(page.headers.get("Location")).toBeNull();
  }
});

test("a request the server can't grant sends the agent back saying why, with its state and the issuer", async () => {
  const { zayla } = await start();
  const session = await signIn(zayla, PASSWORD);
  const client = await clientId(zayla);

  const cases = [
    [
      { response_type: "token" },
      "unsupported_response_type",
      "only code is supported",
    ],
    [{ code_challenge: null }, "invalid_request", "PKCE with S256 is required"],
    [
      { code_challenge_method: "plain" },
      "invalid_request",
      "PKCE with S256 is required",
    ],
    [
      { resource: "https://elsewhere.example.org/mcp" },
      "invalid_target",
      `the only resource is ${ZAYLA_URL}/mcp`,
    ],
  ] as const;
  for (const [params, error, description] of cases)
    expect(
      sentBack(
        await authorize(zayla, session, { client_id: client, ...params }),
      ),
    ).toEqual({
      error,
      error_description: description,
      state: "xyz",
      iss: ZAYLA_URL,
    });
});

test("the approval page is locked down, and names the app only as text", async () => {
  const { zayla } = await start();
  const session = await signIn(zayla, PASSWORD);
  const registered = await register(zayla, {
    client_name: `<img src=x onerror="alert('hi')">`,
    redirect_uris: [REDIRECT_URI],
  });
  const { client_id } = (await registered.json()) as { client_id: string };

  const page = await authorize(zayla, session, { client_id });
  expect(page.status).toBe(200);
  expectLockedDownPage(page);
  const html = await page.text();
  expect(html).not.toContain("<img");
  expect(html).toContain("&lt;img src=x onerror=&quot;alert(");
  expect(html).toContain('<form method="post" action="/oauth/authorize">');
});

test("an approval answers once, only for the user it asked, and never after", async () => {
  const { zayla } = await start();
  const session = await signIn(zayla, PASSWORD);
  const client = await clientId(zayla);
  const request = requestOn(
    await (await authorize(zayla, session, { client_id: client })).text(),
  );

  const stranger = await answer(zayla, "", request);
  expect(stranger.status).toBe(400);
  expectLockedDownPage(stranger);
  expect(await stranger.text()).toContain("This approval has expired.");

  // The stranger's answer used it up, as any answer does.
  const late = await answer(zayla, session, request);
  expect(late.status).toBe(400);
  expect(await late.text()).toContain("This approval has expired.");
  expect((await answer(zayla, session, "made-up")).status).toBe(400);
});

test("a Connection for an app's own scheme is recorded as sent back to that scheme and host", async () => {
  const { zayla, userId } = await start(writer);
  const session = await signIn(zayla, PASSWORD);
  const client = await clientId(zayla, ["myapp://callback/done"]);

  await approve(zayla, session, client, "myapp://callback/done");

  const file = parse(
    await Bun.file(join(library, "users", `${userId}.yaml`)).text(),
  ) as { connections: { redirect_domain: string }[] };
  expect(file.connections.map((c) => c.redirect_domain)).toEqual([
    "myapp://callback",
  ]);
});

test("a refresh token is kept only as its SHA-256, in hex, beside the Connection", async () => {
  const { zayla: before, userId } = await start(writer);
  const session = await signIn(before, PASSWORD);
  const client = await clientId(before);
  const { code, verifier } = await approve(before, session, client);
  const issued = (await (
    await token(before, {
      grant_type: "authorization_code",
      code,
      redirect_uri: REDIRECT_URI,
      client_id: client,
      code_verifier: verifier,
    })
  ).json()) as { refresh_token: string };
  await before.stop();

  const file = parse(
    await Bun.file(join(library, "users", `${userId}.yaml`)).text(),
  ) as { connections: Record<string, unknown>[] };
  expect(file.connections).toEqual([
    {
      id: expect.any(String),
      name: "Example Agent",
      redirect_domain: "agent.example.org",
      client_id: client,
      granted_at: expect.any(String),
      refresh_token_sha256: new Bun.CryptoHasher("sha256")
        .update(issued.refresh_token)
        .digest("hex"),
      last_used_at: expect.any(String),
    },
  ]);
});

test("the token endpoint refuses what it can't honour, uncached", async () => {
  const { zayla } = await start();
  const session = await signIn(zayla, PASSWORD);
  const client = await clientId(zayla);
  const other = await clientId(zayla);

  const unsupported = await token(zayla, { grant_type: "password" });
  expect(unsupported.status).toBe(400);
  expect(unsupported.headers.get("Cache-Control")).toBe("no-store");
  expect(await unsupported.json()).toEqual({
    error: "unsupported_grant_type",
    error_description:
      "only authorization_code and refresh_token are supported",
  });

  const misuses: [
    string,
    (code: string, verifier: string) => Record<string, string>,
  ][] = [
    [
      "another client",
      (code, verifier) => ({ code, code_verifier: verifier, client_id: other }),
    ],
    [
      "another address",
      (code, verifier) => ({
        code,
        code_verifier: verifier,
        redirect_uri: "https://agent.example.org/other",
      }),
    ],
    ["a short verifier", (code) => ({ code, code_verifier: "too-short" })],
  ];
  for (const [, misuse] of misuses) {
    const { code, verifier } = await approve(zayla, session, client);
    const refused = await token(zayla, {
      grant_type: "authorization_code",
      redirect_uri: REDIRECT_URI,
      client_id: client,
      ...misuse(code, verifier),
    });
    expect(refused.status).toBe(400);
    expect(refused.headers.get("Cache-Control")).toBe("no-store");
    expect(await refused.json()).toEqual({
      error: "invalid_grant",
      error_description:
        "the code is unknown, used, expired, or not this client's",
    });
  }

  const unknownRefresh = await token(zayla, {
    grant_type: "refresh_token",
    refresh_token: "never-issued",
    client_id: client,
  });
  expect(unknownRefresh.status).toBe(400);
  expect(await unknownRefresh.json()).toEqual({
    error: "invalid_grant",
    error_description:
      "the refresh token is unknown, used, not this client's, or its Connection removed",
  });
});

test("/mcp takes only POST from a connected agent", async () => {
  const { zayla } = await start();
  const session = await signIn(zayla, PASSWORD);
  const client = await clientId(zayla);
  const { code, verifier } = await approve(zayla, session, client);
  const { access_token } = (await (
    await token(zayla, {
      grant_type: "authorization_code",
      code,
      redirect_uri: REDIRECT_URI,
      client_id: client,
      code_verifier: verifier,
    })
  ).json()) as { access_token: string };

  const got = await fetch(`${zayla.url}/mcp`, {
    headers: { Authorization: `Bearer ${access_token}` },
  });
  expect(got.status).toBe(405);
  expect(got.headers.get("Allow")).toBe("POST");
});

/** How many registered clients the server holds. */
const MAX_CLIENTS = 500;

/** Register enough other clients to push out every one that may be let go of. */
async function registerCrowd(zayla: RunningZayla) {
  for (let sent = 0; sent < MAX_CLIENTS; sent += 50) {
    const statuses = await Promise.all(
      Array.from({ length: 50 }, async () => {
        const res = await register(zayla);
        await res.arrayBuffer();
        return res.status;
      }),
    );
    // A crowd keeps nobody from registering, itself included.
    expect(new Set(statuses)).toEqual(new Set([201]));
  }
}

/** Whether `client` can still open an approval page, which this opens, so it counts as a use. */
async function isRegistered(
  zayla: RunningZayla,
  session: string,
  client: string,
) {
  const page = await authorize(zayla, session, { client_id: client });
  if (page.status !== 200)
    expect(await page.text()).toContain(
      "registered with Zayla. Try connecting",
    );
  return page.status === 200;
}

test("a registration may carry metadata Zayla doesn't use, and several addresses", async () => {
  const { zayla } = await start();
  const redirect_uris = Array.from(
    { length: 10 },
    (_, i) => `http://127.0.0.1:${33418 + i}/callback`,
  );

  const res = await register(zayla, {
    client_name: "Example Agent",
    client_uri: "https://agent.example.org",
    logo_uri: "https://agent.example.org/logo.png",
    contacts: ["support@agent.example.org"],
    grant_types: ["authorization_code", "refresh_token"],
    response_types: ["code"],
    token_endpoint_auth_method: "none",
    scope: "openid profile",
    software_id: crypto.randomUUID(),
    software_version: "1.2.3",
    software_statement: "x".repeat(8000),
    redirect_uris,
  });
  expect(res.status).toBe(201);
  expect(await res.json()).toMatchObject({ redirect_uris });
});

test("a registration that is too large, or has too many or too long addresses, is refused", async () => {
  const { zayla } = await start();
  const addressOf = (length: number) => REDIRECT_URI.padEnd(length, "x");
  expect(
    (await register(zayla, { redirect_uris: [addressOf(512)] })).status,
  ).toBe(201);

  for (const [client, error, error_description] of [
    [
      { redirect_uris: [REDIRECT_URI], client_uri: "x".repeat(17_000) },
      "invalid_client_metadata",
      "a registration can be at most 16384 bytes",
    ],
    [
      { redirect_uris: Array(11).fill(REDIRECT_URI) },
      "invalid_redirect_uri",
      "a client can have at most 10 redirect_uris, each at most 512 bytes",
    ],
    [
      { redirect_uris: [REDIRECT_URI, addressOf(513)] },
      "invalid_redirect_uri",
      "a client can have at most 10 redirect_uris, each at most 512 bytes",
    ],
  ] as const) {
    const refused = await register(zayla, client);
    expect(refused.status).toBe(400);
    expect(refused.headers.get("Cache-Control")).toBe("no-store");
    expect(await refused.json()).toEqual({ error, error_description });
  }
});

test("a Connection keeps working once its client is no longer held", async () => {
  const { zayla } = await start(writer);
  const session = await signIn(zayla, PASSWORD);
  const client = await clientId(zayla);
  const { code, verifier } = await approve(zayla, session, client);
  await registerCrowd(zayla);
  expect(await isRegistered(zayla, session, client)).toBe(false);

  const readsWith = async (accessToken: string) =>
    (
      await fetch(`${zayla.url}/mcp`, {
        method: "POST",
        headers: {
          Authorization: `Bearer ${accessToken}`,
          "Content-Type": "application/json",
          Accept: "application/json, text/event-stream",
        },
        body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/list" }),
      })
    ).status;
  type Tokens = { access_token: string; refresh_token: string };
  const exchanged = await token(zayla, {
    grant_type: "authorization_code",
    code,
    redirect_uri: REDIRECT_URI,
    client_id: client,
    code_verifier: verifier,
  });
  expect(exchanged.status).toBe(200);
  const first = (await exchanged.json()) as Tokens;
  expect(await readsWith(first.access_token)).toBe(200);

  const refreshed = await token(zayla, {
    grant_type: "refresh_token",
    refresh_token: first.refresh_token,
    client_id: client,
  });
  expect(refreshed.status).toBe(200);
  const second = (await refreshed.json()) as Tokens;
  expect(await readsWith(second.access_token)).toBe(200);
  expect(await isRegistered(zayla, session, client)).toBe(false);
});

test("a crowd of registrations leaves a client with an approval page open alone", async () => {
  const { zayla } = await start(writer);
  const session = await signIn(zayla, PASSWORD);
  const idle = await clientId(zayla);
  const asking = await clientId(zayla);
  const page = await authorize(zayla, session, { client_id: asking });
  const request = requestOn(await page.text());

  await registerCrowd(zayla);

  expect(await isRegistered(zayla, session, idle)).toBe(false);
  expect(await isRegistered(zayla, session, asking)).toBe(true);
  const allowed = await answer(zayla, session, request);
  expect(allowed.status).toBe(303);
  expect(allowed.headers.get("Location")).toContain("code=");
});

test("a state too long to hold, or a challenge S256 can't have made, is sent back", async () => {
  const { zayla } = await start();
  const session = await signIn(zayla, PASSWORD);
  const client = await clientId(zayla);
  const longest = "s".repeat(4096);
  expect(
    (await authorize(zayla, session, { client_id: client, state: longest }))
      .status,
  ).toBe(200);

  for (const [params, error_description] of [
    [{ state: `${longest}s` }, "state can be at most 4096 bytes"],
    [{ code_challenge: "x".repeat(44) }, "PKCE with S256 is required"],
  ] as const)
    expect(
      sentBack(
        await authorize(zayla, session, { client_id: client, ...params }),
      ),
    ).toEqual({
      error: "invalid_request",
      error_description,
      state: "state" in params ? params.state : "xyz",
      iss: ZAYLA_URL,
    });
});
