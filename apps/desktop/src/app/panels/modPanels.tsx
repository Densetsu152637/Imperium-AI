// Panels from enabled mods, by the side they dock on (the right unless they ask for the left).

import type { PanelSpec } from "../../layout/Columns";
import { MainContextPanel } from "../../mods/MainContextHost";
import { ModFrame } from "../../mods/ModFrame";
import { modEnabled } from "../../settings/settings";
import type { PanelCtx } from "./context";

/** The panels enabled mods contribute to one side: in this window when the mod is trusted to run here, else in a frame. */
export const modPanels = ({ state, link }: Pick<PanelCtx, "state" | "link">, side: "left" | "right"): PanelSpec[] => {
  const { mainMods, modHost } = link;
  const { modBus } = state;
  return (state.data.mods?.mods ?? [])
    .filter((mod) => modEnabled(state.settingsModel.settings, mod))
    .flatMap((mod) =>
      mod.panels
        .filter((panel) => (panel.slot === "sidebar.left" ? "left" : "right") === side)
        .map((panel) => ({
          id: `mod:${mod.id}:${panel.id}`,
          title: panel.title,
          body: mainMods[mod.id] ? (
            <MainContextPanel modId={mod.id} panelId={panel.id} load={mainMods[mod.id]} />
          ) : (
            <ModFrame mod={mod} panelId={panel.id} bus={modBus} host={modHost} />
          ),
        })),
    );
};
