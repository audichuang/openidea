import assert from "node:assert/strict";
import { test } from "node:test";
import { flakyTests } from "./nextest-flaky.mjs";

test("lists only test cases with a flaky failure", () => {
  const xml = `<testsuites><testcase name="first_quiet" classname="ide-core" time="0.1"/><testsuite name="ide-host::integration">
<testcase name="remote_daemon::upgraded_build" classname="ide-host::integration" timestamp="t" time="1.2">
<flakyFailure message="exit 101" type="test failure">Err(Closed)</flakyFailure></testcase>
<testcase name="leaky" classname="ide-core" time="0.2"><flakyError message="leaked" type="test error"/></testcase>
<testcase name="ok_test" classname="ide-host::integration" time="0.1"></testcase>
<testcase name="quiet" classname="ide-vcs" time="0.1"/>
<testcase name="broken" classname="ide-vcs" time="0.1"><failure message="x"/><rerunFailure message="x"/></testcase>
</testsuite></testsuites>`;
  assert.deepEqual(flakyTests(xml), ["ide-host::integration remote_daemon::upgraded_build", "ide-core leaky"]);
});
