import { expect, test } from "bun:test";
import { namesIn, outcomesOf, problems } from "./expected-failures.ts";

const REPORT = `<?xml version="1.0" encoding="UTF-8"?>
<testsuites name="bun test" tests="3" failures="2">
  <testsuite name="test/parity/a.test.ts" file="test/parity/a.test.ts" tests="2">
    <testcase name="lists &quot;Documents&quot; &amp; more" classname="" file="test/parity/a.test.ts" line="3">
      <failure type="AssertionError" />
    </testcase>
    <testsuite name="signing in" file="test/parity/a.test.ts" tests="1">
      <testcase name="with a password" classname="signing in" file="test/parity/a.test.ts" line="9" />
    </testsuite>
  </testsuite>
  <testsuite name="test/parity/b.test.ts" file="test/parity/b.test.ts" tests="1">
    <testcase name="opens an Original" classname="" file="test/parity/b.test.ts" line="4">
      <failure type="AssertionError" />
    </testcase>
  </testsuite>
</testsuites>
`;

test("a JUnit report reads as each test's file, describe blocks and name, and whether it passed", () => {
  expect(outcomesOf(REPORT)).toEqual([
    {
      name: 'test/parity/a.test.ts > lists "Documents" & more',
      passed: false,
    },
    {
      name: "test/parity/a.test.ts > signing in > with a password",
      passed: true,
    },
    { name: "test/parity/b.test.ts > opens an Original", passed: false },
  ]);
});

test("a list is one name per line, without blank lines or comments", () => {
  expect(namesIn("# header\n\na > one\n  b > two  \n")).toEqual([
    "a > one",
    "b > two",
  ]);
});

test("a run matching its list has no problems", () => {
  expect(
    problems(
      [
        { name: "a", passed: false },
        { name: "b", passed: true },
      ],
      ["a"],
    ),
  ).toEqual([]);
});

test("a run fails on a test failing off the list, a listed test passing, and a listed test that doesn't exist", () => {
  expect(
    problems(
      [
        { name: "new failure", passed: false },
        { name: "now passes", passed: true },
      ],
      ["now passes", "gone"],
    ),
  ).toEqual([
    "failed, and isn't expected to: new failure",
    "passed, so take it off the list: now passes",
    "listed, but there's no such test: gone",
  ]);
});
