// The row that picks the Ratio profile new sessions start on (`harness.select`, PROFILE-PICK).

import { useEffect, useState } from "react";
import type { ConfigEntry, HarnessesListResult } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";
import { Select } from "../components/Select";
import { Row } from "../components/SettingsRow";
import { NATIVE, profileLabel, profileOptions, type ProfileOption } from "../sessions/profiles";

/** The option the setting's value names (by profile, qualified or bare name), if it is offered. */
const optionFor = (options: ReadonlyArray<ProfileOption>, value: string): ProfileOption | undefined =>
  options.find((option) => option.aliases.includes(value));

/**
 * `harness.select` as a select of the profiles that can run a session (as the new-session picker
 * lists them), native first. Native is the unset value, so choosing it removes the key. A value
 * the daemon does not offer (a package without `@turn`, a `.ratio` path) stays listed, marked as
 * not starting sessions.
 */
export function DefaultProfileRow({
  entry,
  client,
  onSet,
}: {
  entry: ConfigEntry;
  client: DaemonClient;
  onSet: (key: string, value: unknown) => void;
}) {
  const [list, setList] = useState<HarnessesListResult | null>(null);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    client.call<HarnessesListResult>("harnesses.list", {}).then(
      (result) => live && setList(result),
      (reason: unknown) => live && setError(reason instanceof Error ? reason.message : String(reason)),
    );
    return () => {
      live = false;
    };
  }, [client]);

  const raw = typeof entry.value === "string" ? entry.value.trim() : "";
  const options = list ? profileOptions(list) : [];
  const chosen = raw === "" ? optionFor(options, NATIVE) : optionFor(options, raw);
  const value = chosen?.value ?? (raw || NATIVE);
  const shown = [
    ...options.map((option) => ({
      value: option.value,
      label: option.label,
      description: option.value === NATIVE ? "Default · Imperium's own agent loop" : option.description,
    })),
    ...(list && !chosen && raw ? [{ value: raw, label: profileLabel(raw), description: "Cannot start a session: new sessions run native" }] : []),
  ];
  const badge =
    entry.source === "user" ? (
      <button className="ghost reset-link" onClick={() => onSet(entry.key, null)} aria-label="Reset the default profile to native">
        reset
      </button>
    ) : null;
  const description = `${entry.description} (${entry.key})${error ? ` Could not list the profiles: ${error}` : ""}`;
  return (
    <Row label={entry.label} description={description} badge={badge}>
      <Select
        value={value}
        options={shown}
        onChange={(next) => onSet(entry.key, next === NATIVE ? null : next)}
        disabled={!list}
        placeholder={list ? "Native" : error ? "Profiles unavailable" : "Loading…"}
        aria-label={entry.label}
      />
    </Row>
  );
}
