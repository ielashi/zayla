/**
 * Run the parity harness against a backend that doesn't pass all of it yet
 * (the Rust one), and check the result against `expected-failures.txt`: the
 * tests that backend is known to fail, one per line.
 *
 * The run fails when a test not on the list fails, when a test on the list
 * passes (take it off: the list only ever shrinks), or when the list names a
 * test that doesn't exist. With `--update` it rewrites the list to exactly
 * the tests that failed instead.
 *
 *   bun test/parity/expected-failures.ts [--update]
 *
 * The backend is the one `PARITY_SERVER` and `PARITY_CLI` name (see
 * README.md), the Rust debug build in `target/debug/zayla` when they are
 * unset.
 */

import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, relative } from "node:path";

const ROOT = join(import.meta.dir, "..", "..");
const LIST = join(import.meta.dir, "expected-failures.txt");
const RUST = join(ROOT, "target", "debug", "zayla");

/** One test's outcome, by the name the list knows it by. */
export type Outcome = { name: string; passed: boolean };

const unescapeXml = (text: string) =>
  text
    .replaceAll("&lt;", "<")
    .replaceAll("&gt;", ">")
    .replaceAll("&quot;", '"')
    .replaceAll("&apos;", "'")
    .replaceAll("&amp;", "&");

const attribute = (tag: string, name: string) => {
  const found = tag.match(new RegExp(`\\s${name}="([^"]*)"`));
  return found?.[1] === undefined ? undefined : unescapeXml(found[1]);
};

/**
 * The outcomes in `bun test`'s JUnit report. A test is named by its file,
 * the `describe` blocks around it, and its own name, joined by " > ".
 */
export function outcomesOf(junit: string): Outcome[] {
  const outcomes: Outcome[] = [];
  // The open <testsuite>s: the file's, then one per describe block.
  const suites: string[] = [];
  const tags =
    /<testsuite\b[^>]*>|<\/testsuite>|<testcase\b[^>]*?(\/>|>[\s\S]*?<\/testcase>)/g;
  for (const [tag] of junit.matchAll(tags)) {
    if (tag.startsWith("</testsuite")) suites.pop();
    else if (tag.startsWith("<testsuite"))
      suites.push(attribute(tag, "name") ?? "");
    else {
      const name = attribute(tag, "name") ?? "";
      const file = attribute(tag, "file") ?? suites[0] ?? "";
      const passed = !/<(failure|error)\b/.test(tag);
      outcomes.push({
        name: [file, ...suites.slice(1), name].join(" > "),
        passed,
      });
    }
  }
  return outcomes;
}

/** The test names a list file holds: one per line, blank lines and `#` comments skipped. */
export function namesIn(list: string): string[] {
  return list
    .split("\n")
    .map((line) => line.trim())
    .filter((line) => line !== "" && !line.startsWith("#"));
}

/** What is wrong with a run, given the failures expected; empty when nothing is. */
export function problems(outcomes: Outcome[], expected: string[]): string[] {
  const listed = new Set(expected);
  const known = new Set(outcomes.map((o) => o.name));
  return [
    ...outcomes
      .filter((o) => !o.passed && !listed.has(o.name))
      .map((o) => `failed, and isn't expected to: ${o.name}`),
    ...outcomes
      .filter((o) => o.passed && listed.has(o.name))
      .map((o) => `passed, so take it off the list: ${o.name}`),
    ...expected
      .filter((name) => !known.has(name))
      .map((name) => `listed, but there's no such test: ${name}`),
  ];
}

const HEADER = `# Parity tests the Rust backend fails, one per line. The list only shrinks:
# remove a test's line once it passes. Regenerate with
#   bun run parity:rust --update
# See test/parity/README.md.
`;

async function main() {
  const update = process.argv.includes("--update");
  const reportDir = await mkdtemp(join(tmpdir(), "zayla-parity-"));
  const report = join(reportDir, "junit.xml");
  try {
    const proc = Bun.spawn(
      [
        "bun",
        "test",
        relative(process.cwd(), import.meta.dir) || ".",
        "--reporter=junit",
        `--reporter-outfile=${report}`,
      ],
      {
        env: {
          ...process.env,
          PARITY_SERVER: process.env.PARITY_SERVER || `${RUST} serve`,
          PARITY_CLI: process.env.PARITY_CLI || RUST,
        },
        stdout: "inherit",
        stderr: "inherit",
      },
    );
    await proc.exited;
    const junit = Bun.file(report);
    if (!(await junit.exists()))
      throw new Error("bun test wrote no report; did the harness run?");
    const outcomes = outcomesOf(await junit.text());
    if (outcomes.length === 0) throw new Error("the report has no tests in it");

    const failed = outcomes.filter((o) => !o.passed).map((o) => o.name);
    if (update) {
      await Bun.write(
        LIST,
        HEADER +
          [...failed]
            .sort()
            .map((n) => `${n}\n`)
            .join(""),
      );
      console.log(
        `\n${relative(ROOT, LIST)}: ${failed.length} of ${outcomes.length} tests expected to fail`,
      );
      return;
    }

    const list = Bun.file(LIST);
    const expected = namesIn((await list.exists()) ? await list.text() : "");
    const found = problems(outcomes, expected);
    if (found.length > 0) {
      console.error(`\n${found.join("\n")}`);
      console.error(
        `\nThe run doesn't match ${relative(ROOT, LIST)}; see test/parity/README.md.`,
      );
      process.exit(1);
    }
    console.log(
      `\n${outcomes.length - failed.length} passed, ${failed.length} failed as expected`,
    );
  } finally {
    await rm(reportDir, { recursive: true, force: true });
  }
}

if (import.meta.main) await main();
