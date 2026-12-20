/**
 * Putting away what a test left behind: the servers, fake Providers, agents
 * and processes it started, and the folders it wrote.
 *
 * A test file calls `putAwayAfterEach` once, at its top, with what its
 * variables hold:
 *
 *   putAwayAfterEach(() => [agent, zayla, provider, library]);
 *
 * After each test, each thing is put away in the order given (so an agent
 * goes before the server it is connected to), then each folder is removed.
 * A variable still holding something an earlier test started is skipped,
 * as are nulls and empty paths, so the variables need no resetting.
 */

import { afterEach } from "bun:test";
import { rm } from "node:fs/promises";

/** Something a test started. */
export type Running =
  | { stop: () => Promise<unknown> }
  | { close: () => Promise<unknown> }
  | { kill: () => void; exited: Promise<unknown> };

/** What a test left: something it started, a folder it wrote, or nothing yet. */
export type Left = Running | string | null | undefined;

const putAway = new WeakSet<object>();

/** Put away everything in `left`, as `putAwayAfterEach` does. */
export async function cleanUp(left: Left[]): Promise<void> {
  const folders: string[] = [];
  for (const thing of left) {
    if (!thing) continue;
    if (typeof thing === "string") {
      folders.push(thing);
      continue;
    }
    if (putAway.has(thing)) continue;
    putAway.add(thing);
    if ("stop" in thing) await thing.stop();
    else if ("close" in thing) await thing.close();
    else {
      thing.kill();
      await thing.exited;
    }
  }
  for (const folder of folders)
    await rm(folder, { recursive: true, force: true });
}

/** After each test in this file, put away what `left` says it left. */
export function putAwayAfterEach(left: () => Left[]): void {
  afterEach(() => cleanUp(left()));
}
