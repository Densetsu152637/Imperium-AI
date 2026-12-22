// What the user can do in the Plugins window, as functions over the window's state and runner:
// marketplaces and offers, the trust flow, and what is installed.

import { invoke } from "@tauri-apps/api/core";
import type { InstalledPlugin, MarketplaceInfo } from "@imperium/protocol";

import { withAttachedDaemon } from "../daemon/userCall";
import type { Scope } from "./InstalledView";
import { EMPTY_DRAFT, addSequence, message, mutedOffers, plain, refreshSequence, reload, removeSequence, uninstallSequence, withoutOffer } from "./model";
import type { PluginsRunner, PluginsState, TrustState } from "./pluginsState";
import { approvePlugin, cannotApprove, describeOutcome, loadFolderTrust, loadTrust, type ApproveAction, type TrustData } from "./trust";

/** What a trust view previews. */
type TrustPreview = TrustData["preview"];

/** Adding, refreshing, removing and turning on marketplaces; dismissing and muting offers. */
export function marketplaceActions(s: PluginsState, { act, applyReloaded }: PluginsRunner) {
  const { api, draft, marketplace, setDraft, setNotes, setOffers, setChanged, setMarketplace } = s;
  const add = () =>
    act(
      "add",
      () => addSequence(api!, draft),
      (result) => {
        setDraft(EMPTY_DRAFT);
        setNotes(result.notes);
        applyReloaded(result);
        setOffers(result.offers);
      },
    );

  const refresh = (name?: string) =>
    act(
      name ?? "*",
      () => refreshSequence(api!, name),
      (result) => {
        setNotes(result.notes);
        setChanged((all) => new Set([...all, ...result.changed]));
        applyReloaded(result);
      },
    );

  const remove = (name: string) =>
    act(
      name,
      () => removeSequence(api!, name),
      (result) => {
        setNotes(result.notes);
        if (marketplace === name) setMarketplace(null);
        applyReloaded(result);
      },
    );

  // Turning the built-in marketplace back on is adding its source again.
  const turnOn = (m: MarketplaceInfo) =>
    act(
      m.name,
      async () => {
        await api!.addMarketplace(m.source, m.revision ?? undefined);
        return reload(api!);
      },
      (result) => {
        setNotes([`Turned on ${plain(m.name)}.`]);
        applyReloaded(result);
      },
    );

  const dismiss = (key: string) =>
    act(
      key,
      () => api!.dismissOffer(key),
      () => setOffers((current) => current && withoutOffer(current, key)),
    );

  const mute = (folder: string) =>
    act(
      "mute",
      () => api!.muteProject(folder),
      () => setOffers((current) => current && mutedOffers(current)),
    );
  return { add, refresh, remove, turnOn, dismiss, mute };
}

/** Opening the trust view, and approving, or installing or updating without approval. */
export function trustActions(s: PluginsState, { act, reloadAfter }: PluginsRunner) {
  const { api, generation, setTold, setError, setTrust, setBlocked, setTab } = s;
  /** Opens the trust view: `id` is `name@marketplace`, or, for `folder`, the name of an installed folder that did not come from a marketplace. */
  const openTrust = async (action: ApproveAction, id: string, name: string, commit: string | null, folder = false, kind?: "skill") => {
    const token = generation.current;
    setTold(null);
    setError(null);
    setTrust({ action, id, name, kind, data: null });
    try {
      const data = folder ? await loadFolderTrust(api!, id, kind) : await loadTrust(api!, action, id, commit);
      if (generation.current === token) setTrust((current) => (current && current.id === id ? { ...current, data } : current));
    } catch (failure) {
      if (generation.current !== token) return;
      setError(message(failure));
      setTrust(null);
    }
  };

  /** Approve through the app's own command; the native dialog and the system check follow. */
  const approve = (trust: TrustState) =>
    act(
      "trust",
      () => approvePlugin(withAttachedDaemon(invoke), trust.id, trust.action, undefined, trust.kind),
      (outcome) => {
        setTold(describeOutcome(outcome));
        if (cannotApprove(outcome.reason)) setBlocked(plain(outcome.reason));
        if (outcome.cancelled) return;
        setTrust(null);
        setTab("installed");
        void reloadAfter();
      },
    );

  /** Install or update and leave the plugin withheld. */
  const withoutApproval = (current: TrustState, preview: TrustPreview) => {
    return act(
      "trust",
      async () => {
        if (current.action === "update") {
          const result = await api!.update(preview);
          return result.up_to_date ? "already up to date" : result.withheld ? "updated and withheld until it is approved again" : "updated";
        }
        const result = await api!.install(preview);
        return result.withheld ? "installed and withheld until it is approved" : "installed";
      },
      (what) => {
        setTold({ tone: "info", text: `${plain(current.name)} ${what}.` });
        setTrust(null);
        setTab("installed");
        void reloadAfter();
      },
    );
  };
  return { openTrust, approve, withoutApproval };
}

/** Turning plugins on and off, uninstalling and undoing, saving secrets, and choosing the scope. */
export function installedActions(s: PluginsState, { act, reloadAfter, applyReloaded }: PluginsRunner) {
  const { api, claimList, scope, scopeEnv, setInstalled, setTold, setError, setScope } = s;
  /** Shows the list an action read, unless a newer request (a scope change, say) has been made since. */
  const showList = () => {
    const newest = claimList();
    return (list: Parameters<typeof setInstalled>[0]) => {
      if (newest()) setInstalled(list);
    };
  };

  const toggle = (plugin: InstalledPlugin, enabled: boolean) =>
    act(
      plugin.name,
      async () => {
        await api!.setEnabled(plugin.name, enabled, scopeEnv(scope));
        return api!.installed(scopeEnv(scope));
      },
      showList(),
    );

  const uninstall = (plugin: InstalledPlugin, deleteSecrets: boolean) => {
    const show = showList();
    return act(
      plugin.name,
      () => uninstallSequence(api!, plugin.name, deleteSecrets, scopeEnv(scope)),
      (result) => {
        show(result.installed);
        setTold({ tone: "info", text: `Uninstalled ${result.name}.`, undo: result.changeId });
        void reload(api!).then(applyReloaded, (failure: unknown) => setError(message(failure)));
      },
    );
  };

  const undo = (id: number) =>
    act(
      "undo",
      () => api!.undo(id),
      (result) => {
        setTold({ tone: "ok", text: plain(result.message) });
        void reloadAfter();
      },
    );

  const withSecret = (plugin: InstalledPlugin, run: () => Promise<unknown>, text: string) => {
    const show = showList();
    return act(
      plugin.name,
      async () => {
        await run();
        return api!.installed(scopeEnv(scope));
      },
      (list) => {
        show(list);
        setTold({ tone: "ok", text });
      },
    );
  };

  const chooseScope = (value: Scope) => {
    setScope(value);
    setInstalled(null);
    void act("scope", () => api!.installed(scopeEnv(value)), showList());
  };
  return { toggle, uninstall, undo, withSecret, chooseScope };
}
