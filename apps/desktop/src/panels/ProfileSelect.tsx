// The new-session composer's Ratio profile picker (PROFILE-PICK): the profiles the daemon's
// `harnesses.list` says can run a session, starting on the user's `harness.select`. Picking one
// is for this session only; the setting is not changed. With `ratio.enabled` off it stays in its
// place, disabled, with the reason beside it; a daemon without profiles shows no picker.

import { useEffect, useId, useState } from "react";

import type { HarnessesListResult } from "@imperium/protocol";
import type { DaemonClient } from "@imperium/client";
import { Select } from "../components/Select";
import { defaultOption, defaultUnavailable, profileChoices, profileLabel, type ProfileChoices } from "../sessions/profiles";

/** What `harnesses.list` says, asked once per client; `unavailable` when the daemon cannot say. */
export function useProfileChoices(client: DaemonClient | null): ProfileChoices {
  const [choices, setChoices] = useState<ProfileChoices>({ kind: "loading" });
  useEffect(() => {
    if (!client) return;
    let live = true;
    setChoices({ kind: "loading" });
    client.call<HarnessesListResult>("harnesses.list", {}).then(
      (list) => live && setChoices(profileChoices(list)),
      () => live && setChoices({ kind: "unavailable" }),
    );
    return () => {
      live = false;
    };
  }, [client]);
  return choices;
}

type Props = {
  choices: ProfileChoices;
  /** The profile shown (`shownProfile`), or null while none can be picked. */
  value: string | null;
  onChange: (value: string) => void;
};

/** Ratio's own switch, named where the picker is off. */
const OFF_REASON = "Ratio profiles are off. Turn them on with ratio.enabled in your configuration file.";

export function ProfileSelect({ choices, value, onChange }: Props) {
  const noteId = useId();
  if (choices.kind === "unavailable") return null;
  if (choices.kind === "off" || choices.kind === "loading") {
    const off = choices.kind === "off";
    return (
      <span className="model-select profile-select">
        <Select
          aria-label="Profile"
          className="profile-select-button"
          value=""
          placeholder={off ? "Native" : "Loading profiles…"}
          options={[]}
          onChange={onChange}
          inert
          aria-describedby={off ? noteId : undefined}
        />
        {off && (
          <small className="muted" id={noteId} role="note">
            {OFF_REASON}
          </small>
        )}
      </span>
    );
  }
  const fallback = defaultOption(choices);
  const options = choices.options.map((option) => ({
    value: option.value,
    label: option.label,
    description: option === fallback ? `Your default · ${option.description}` : option.description,
  }));
  return (
    <span className="model-select profile-select">
      <Select aria-label="Profile" className="profile-select-button" value={value ?? ""} placeholder="Native" options={options} onChange={onChange} />
      {defaultUnavailable(choices) && (
        <small className="muted" role="note">
          Your default profile, {profileLabel(choices.select)}, cannot run a session; pick one.
        </small>
      )}
    </span>
  );
}
