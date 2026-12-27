import { expect, test } from "bun:test";
import { type RunningZayla, reader, writer } from "./backend.ts";
import { putAwayAfterEach } from "./cleanup.ts";
import { newLibrary, writeUser } from "./library.ts";
import { PasskeyDevice, signInWithPasskey } from "./passkey.ts";

let zayla: RunningZayla | null = null;
let library = "";

putAwayAfterEach(() => [zayla, library]);

const ZAYLA_URL = "https://zayla.example.com";
const PASSWORD = "correct horse battery";

/** A test here waits out real delays, which add up on a slow machine. */
const TIMEOUT = 30_000;

/** Two more than the sign-ins let in at once. */
const SIGN_INS = 34;

/** More changes or Setups than are let in at once, and few enough to be light work without a limit. */
const CHANGES = 10;

const send = (
  zayla: RunningZayla,
  method: string,
  path: string,
  body: unknown,
  headers: Record<string, string> = {},
) =>
  fetch(`${zayla.url}${path}`, {
    method,
    headers: { "Content-Type": "application/json", ...headers },
    body: JSON.stringify(body),
  });

const passwordLogin = (zayla: RunningZayla, password: string) =>
  send(zayla, "POST", "/api/auth/password/login", { password });

/** The statuses of `size` requests sent at once, after checking each refusal for want of room. */
async function crowd(
  size: number,
  request: () => Promise<Response>,
): Promise<number[]> {
  const answers = await Promise.all(Array.from({ length: size }, request));
  for (const res of answers.filter((res) => res.status === 429))
    await expectTooMany(res);
  return answers.map((res) => res.status);
}

async function expectTooMany(res: Response) {
  expect(res.status).toBe(429);
  expect(Number(res.headers.get("Retry-After"))).toBeGreaterThan(0);
  expect(res.headers.getSetCookie()).toEqual([]);
  expect(await res.json()).toEqual({
    error: "Too many password attempts right now. Try again in a few seconds.",
  });
}

/**
 * Get the password wrong until sign-in is slowed down, and check that it is:
 * without that, a crowd of sign-ins would all be hashed at once.
 */
async function getItWrongRepeatedly(zayla: RunningZayla) {
  let asked = 0;
  for (let i = 0; i < 6; i++) {
    asked = performance.now();
    expect((await passwordLogin(zayla, "not the password")).status).toBe(401);
  }
  expect(performance.now() - asked).toBeGreaterThan(490);
}

for (const [owner, password] of [
  ["an owner with a password", PASSWORD],
  ["an owner without one", undefined],
] as const)
  test(
    `too many wrong passwords at once are refused alike for ${owner}`,
    async () => {
      library = await newLibrary();
      await writeUser(library, { username: "owner", password });
      const started = await reader.start(library);
      zayla = started;
      await getItWrongRepeatedly(started);

      const statuses = await crowd(SIGN_INS, () =>
        passwordLogin(started, "not the password"),
      );
      expect(statuses.filter((status) => status === 401)).toHaveLength(32);
      expect(statuses.filter((status) => status === 429)).toHaveLength(2);

      // Nobody is locked out: the next attempt is only a little slower.
      if (password)
        expect((await passwordLogin(started, password)).status).toBe(200);
    },
    TIMEOUT,
  );

test(
  "while wrong passwords crowd sign-in, sessions, passkeys and changing a password carry on",
  async () => {
    library = await newLibrary();
    const device = new PasskeyDevice(ZAYLA_URL);
    const { cookie } = await writeUser(library, {
      username: "owner",
      password: PASSWORD,
      passkeys: [device.stored],
    });
    const started = await writer.start(library, { zaylaUrl: ZAYLA_URL });
    zayla = started;
    await getItWrongRepeatedly(started);

    const wrong = crowd(SIGN_INS, () =>
      passwordLogin(started, "not the password"),
    );
    const documents = await fetch(`${started.url}/api/documents`, {
      headers: { Cookie: cookie },
    });
    expect(documents.status).toBe(200);
    expect(await signInWithPasskey(started, device)).not.toBe("");
    const changed = await send(
      started,
      "PUT",
      "/api/auth/password",
      { password: "tr0ub4dor & three", currentPassword: PASSWORD },
      { Cookie: cookie },
    );
    expect(changed.status).toBe(200);
    expect(await wrong).toContain(429);
  },
  TIMEOUT,
);

test("changing a password too many times at once is refused, and one of the rest goes through", async () => {
  library = await newLibrary();
  const { cookie } = await writeUser(library, {
    username: "owner",
    password: PASSWORD,
  });
  const started = await writer.start(library);
  zayla = started;

  const statuses = await crowd(CHANGES, () =>
    send(
      started,
      "PUT",
      "/api/auth/password",
      { password: PASSWORD, currentPassword: PASSWORD },
      { Cookie: cookie },
    ),
  );
  // The one that goes through ends the session the others were asked from.
  expect(statuses.filter((status) => status === 200)).toHaveLength(1);
  expect(statuses).toContain(429);
  expect(new Set(statuses)).toEqual(new Set([200, 401, 429]));
});

test("finishing Setup too many times at once is refused, and one of the rest claims the Library", async () => {
  library = await newLibrary();
  const started = await writer.start(library);
  zayla = started;
  const code = started.output().match(/\b[A-Z0-9]{4}(?:-[A-Z0-9]{4})+\b/)?.[0];

  const statuses = await crowd(CHANGES, () =>
    send(started, "POST", "/api/setup", {
      code,
      password: PASSWORD,
      languages: ["EN"],
      provider: null,
    }),
  );
  expect(statuses.filter((status) => status === 200)).toHaveLength(1);
  expect(statuses).toContain(429);
  await started.stop();

  zayla = await reader.start(library);
  expect((await passwordLogin(zayla, PASSWORD)).status).toBe(200);
});
