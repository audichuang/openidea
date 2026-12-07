// Lists the tests nextest passed only on a retry (<flakyFailure> in its JUnit report) as warning
// annotations and in the step summary, so a flake that no longer fails the job still gets an issue.
import { appendFileSync, existsSync, readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

export function flakyTests(xml) {
  const out = [];
  // A passing test with no output is a self-closing <testcase/>.
  for (const m of xml.matchAll(/<testcase\b([^>]*?)(?:\/>|>([\s\S]*?)<\/testcase>)/g)) {
    if (!/<flakyFailure\b/.test(m[2] ?? "")) continue;
    const attr = (n) => m[1].match(new RegExp(`\\b${n}="([^"]*)"`))?.[1] ?? "";
    out.push(`${attr("classname")} ${attr("name")}`.trim());
  }
  return out;
}

// pathToFileURL: a Windows argv path is not a file:// URL as written.
if (import.meta.url === pathToFileURL(process.argv[1]).href) {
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
