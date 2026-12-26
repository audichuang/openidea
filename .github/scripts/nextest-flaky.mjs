// Lists the tests nextest passed only on a retry (<flakyFailure> in its JUnit report) as warning
// annotations and in the step summary, so a flake that no longer fails the job still gets recorded (FORK.md "Flaky tests").
import { appendFileSync, existsSync, readFileSync } from "node:fs";

export function flakyTests(xml) {
  const out = [];
  // A passing test with no output is a self-closing <testcase/>.
  for (const m of xml.matchAll(/<testcase\b([^>]*?)(?:\/>|>([\s\S]*?)<\/testcase>)/g)) {
    // flakyError: a first try that failed to start or leaked handles, then passed.
    if (!/<flaky(Failure|Error)\b/.test(m[2] ?? "")) continue;
    const attr = (n) => m[1].match(new RegExp(`\\b${n}="([^"]*)"`))?.[1] ?? "";
    out.push(`${attr("classname")} ${attr("name")}`.trim());
  }
  return out;
}

// Run as a script (the test imports it). Not a URL compare: Windows paths differ in case and form.
if (process.argv[1]?.endsWith("nextest-flaky.mjs")) {
  const path = process.argv[2];
  if (!existsSync(path)) process.exit(0);
  const tests = flakyTests(readFileSync(path, "utf8"));
  for (const t of tests) console.log(`::warning title=Flaky test (passed on retry)::${t}`);
  if (tests.length && process.env.GITHUB_STEP_SUMMARY) {
    appendFileSync(
      process.env.GITHUB_STEP_SUMMARY,
      `### Flaky tests (passed on retry)\n\n${tests.map((t) => `- \`${t}\``).join("\n")}\n`,
    );
  }
  console.log(`${tests.length} flaky test(s)`);
}
