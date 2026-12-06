// Fails when a browser project would run no tests: reads `playwright test --list --reporter=json`
// from stdin. Playwright reports "no tests found" as an error already, but a config that moves
// the test folder could still leave one project empty and the run green.

export type Spec = { tests?: { projectName: string }[] };
type Suite = { specs?: Spec[]; suites?: Suite[] };

const PROJECTS = ["chromium", "webkit"];

function count(suites: Suite[] | undefined, counts: Map<string, number>): void {
  for (const suite of suites ?? []) {
    for (const spec of suite.specs ?? []) {
      for (const test of spec.tests ?? []) counts.set(test.projectName, (counts.get(test.projectName) ?? 0) + 1);
    }
    count(suite.suites, counts);
  }
}

let text = "";
for await (const chunk of process.stdin) text += String(chunk);
const counts = new Map<string, number>();
count((JSON.parse(text) as Suite).suites, counts);
const empty = PROJECTS.filter((project) => (counts.get(project) ?? 0) === 0);
if (empty.length > 0) {
  console.error(`no end-to-end tests are listed for: ${empty.join(", ")}`);
  process.exit(1);
}
console.log(`end-to-end tests listed: ${PROJECTS.map((project) => `${project} ${counts.get(project)}`).join(", ")}`);
