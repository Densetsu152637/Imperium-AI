import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

// The device token is the only secret on the phone. It must not leave the device through Android's
// cloud backup (Auto Backup) or device-to-device transfer, so the committed manifest turns backup
// off and its data extraction rules exclude every domain from both channels.

const main = new URL("../src-tauri/gen/android/app/src/main/", import.meta.url);
const manifest = readFileSync(new URL("AndroidManifest.xml", main), "utf8");
const DOMAINS = ["root", "file", "database", "sharedpref", "external"];

/** The text between `<tag>` and `</tag>`. */
function section(xml: string, tag: string): string {
  const match = new RegExp(`<${tag}>([\\s\\S]*?)</${tag}>`).exec(xml);
  assert.ok(match, `<${tag}> is missing`);
  return match[1]!;
}

/** The manifest without XML comments, so a commented-out attribute counts as absent. */
const live = manifest.replace(/<!--[\s\S]*?-->/g, "");

test("the manifest turns backup off", () => {
  assert.match(live, /<application\b[^>]*\sandroid:allowBackup="false"/);
  assert.doesNotMatch(live, /android:allowBackup="true"/);
});

test("the manifest names the data extraction rules, and the file exists", () => {
  const ref = /android:dataExtractionRules="@xml\/([\w]+)"/.exec(live);
  assert.ok(ref, "android:dataExtractionRules is missing");
  const rules = readFileSync(new URL(`res/xml/${ref[1]}.xml`, main), "utf8");
  assert.ok(rules.includes("<data-extraction-rules>"));
});

test("the rules exclude all app data from cloud backup and from device transfer", () => {
  const rules = readFileSync(new URL("res/xml/data_extraction_rules.xml", main), "utf8").replace(
    /<!--[\s\S]*?-->/g,
    "",
  );
  assert.doesNotMatch(rules, /<include\b/, "an include rule re-admits data");
  for (const channel of ["cloud-backup", "device-transfer"]) {
    const body = section(rules, channel);
    const excluded = [...body.matchAll(/<exclude\s+domain="(\w+)"\s*\/>/g)].map((m) => m[1]);
    assert.deepEqual(excluded.sort(), [...DOMAINS].sort(), `${channel} must exclude every domain`);
  }
});
