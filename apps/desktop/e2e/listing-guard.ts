export {};

// Fails when a browser project would run no tests: reads `playwright test --list --reporter=json`
// from stdin. Playwright reports "no tests found" as an error already, but a config that moves
// the test folder, or skips every test of one project, could still leave it empty and the run
// green. The projects are the config's own.

type Spec = { tests?: { projectName: string; expectedStatus?: string }[] };
type Suite = { specs?: Spec[]; suites?: Suite[] };
type Listing = { config?: { projects?: { name: string }[] }; suites?: Suite[] };

function count(suites: Suite[] | undefined, counts: Map<string, number>): void {
  for (const suite of suites ?? []) {
    for (const spec of suite.specs ?? []) {
      for (const test of spec.tests ?? []) {
        if (test.expectedStatus !== "skipped") counts.set(test.projectName, (counts.get(test.projectName) ?? 0) + 1);
      }
    }
    count(suite.suites, counts);
  }
}

const chunks: string[] = [];
for await (const chunk of process.stdin) chunks.push(String(chunk));
const text = chunks.join("");
const listing = JSON.parse(text) as Listing;
const projects = (listing.config?.projects ?? []).map((project) => project.name);
if (projects.length === 0) {
  console.error("the listing names no projects");
  process.exit(1);
}
const counts = new Map<string, number>();
count(listing.suites, counts);
const empty = projects.filter((project) => (counts.get(project) ?? 0) === 0);
if (empty.length > 0) {
  console.error(`no end-to-end tests are listed for: ${empty.join(", ")}`);
  process.exit(1);
}
console.log(`end-to-end tests listed: ${projects.map((project) => `${project} ${counts.get(project)}`).join(", ")}`);
