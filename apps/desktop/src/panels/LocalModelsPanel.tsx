// Local models: the models found with one-click Use / Test / Settings, downloads from Hugging
// Face, and at the bottom the llama.cpp runtime and whether it sees the GPU. Model folders are
// set in Settings → Models (the Resources panel shows free memory). With nothing set up it shows
// the first-run choices instead. Local models are off by default (`models.local.enabled`): a
// switch at the top turns them on, and until then everything stays listed, shown as off, and
// nothing downloads, installs or starts (models/localModels.ts).

import { callAsUser, userCaller } from "../daemon/userCall";
import { Check, Download, FlaskConical, RefreshCw, Search, SlidersHorizontal, X } from "lucide-react";
import { useEffect, useRef, useState, type FormEvent, type RefObject } from "react";
import type {
  DownloadJob,
  HfFilesResult,
  LocalModelListResult,
  LocalModelRow,
  ModelDownloadsResult,
  ModelTestResult,
  ModelUseResult,
  RuntimeInstallJob,
  RuntimeStatusResult,
  RuntimeUpdateCheck,
  RuntimeUpdateJob,
} from "@imperium/protocol";
import { Badge } from "../components/Badge";
import { Switch } from "../components/Switch";
import { EmptyState } from "../components/EmptyState";
import { IconButton } from "../components/IconButton";
import { Notice } from "../components/Notice";
import { Select } from "../components/Select";
import { Spinner } from "../components/LoadingState";
import { Tooltip } from "../components/Tooltip";
import type { DaemonClient } from "../daemon/client";
import { pickFile } from "../daemon/connection";
import { ModelSetup } from "./ModelSetup";
import { HOUSE_MODELS, approxSize } from "../models/houseModels";
import {
  LOCAL_OFF_NOTE,
  downloadSummary,
  localEnabled,
  offersOf,
  offReason,
  rowIsOff,
  runRescan,
  setLocalEnabled,
  setModelEnabled,
  sizeText,
  updateAvailable,
  type Call,
  type RescanState,
} from "../models/localModels";
import { arrangeModels, markOf, type ModelMark } from "../models/modelPrefs";
import { prefersReducedMotion, useModelMarks } from "../settings/settings";
import { HiddenGroupRow, ModelMarkButtons } from "./ModelMarks";
import { localDescription, localSpec, memoryPlan } from "./ModelSelect";

const GIB = 1024 ** 3;
const MIB = 1024 ** 2;

const gib = (bytes: number): string => `${(bytes / GIB).toFixed(1)} GiB`;

/**
 * Downloads, a package manager's upgrade of your own llama-server, and the choice of llama-server
 * (a path, a build, or back to the installed runtime) go
 * through the app's own connection to the daemon (the `runtime_user_call` command, daemon/userCall.ts): the
 * daemon answers them only to a process of the user's own on its local socket, never to an
 * agent's, a mod's, a phone's, or one over TCP.
 */
const userCall = <T,>(method: "runtime.install" | "runtime.update" | "runtime.update_external" | "runtime.set_server", params: unknown): Promise<T> =>
  userCaller.call<T>(method, params);

/**
 * How the model runs, from the daemon's plan under its settings (live values while loaded):
 * layers on the GPU and the memory it takes, with a warning when layers would run on the CPU.
 */
function placement(row: LocalModelRow): string {
  if (row.problem) return "cannot run here";
  if (!row.loaded && row.placement === "none") return "too large for this machine";
  const clamped = row.pool_clamped ? " · KV pool cut to fit the GPU" : "";
  const plan = memoryPlan(row);
  const split = !row.cpu_lane && row.layers != null && (row.gpu_layers ?? 0) > 0 && (row.gpu_layers ?? 0) < row.layers;
  const warning = split ? " · the rest of the layers run on the CPU" : "";
  if (row.loaded) {
    const queue = row.queued > 0 ? ` · ${row.queued} waiting` : "";
    const lane = row.cpu_lane ? "CPU lane · " : "";
    return `${lane}loaded · ${row.slots_in_use}/${row.slots} busy${queue} · ${plan}${warning}${clamped}`;
  }
  return `${row.cpu_lane ? "CPU lane · " : ""}${plan}${warning}${clamped}`;
}

/** Whether a download would fit, in words: the hint never relies on colour. */
function fitHint(fit: HfFilesResult["variants"][number]["fit"]): string {
  switch (fit) {
    case "gpu":
      return "fits on GPU";
    case "partial":
      return "fits split across GPU and RAM";
    case "cpu":
      return "fits in RAM (CPU)";
    case "none":
      return "does not fit";
  }
}

/** A context length in words: 131072 → "128K". */
function context(tokens: number | null): string {
  if (!tokens) return "?";
  return tokens >= 1024 ? `${Math.round(tokens / 1024)}K` : String(tokens);
}

const message = (error: unknown): string => (error instanceof Error ? error.message : String(error));

/** The client's `call`, as the pure helpers take it. */
const callOf =
  (client: DaemonClient): Call =>
  (method, params) =>
    client.call(method, params);

/**
 * `callOf`, except that a save of model settings (`models.set_config`, the user's own call) goes
 * through the app's own connection.
 */
const savingAsUser =
  (client: DaemonClient): Call =>
  <T,>(method: string, params?: unknown) =>
    method === "models.set_config" ? callAsUser<T>(client, method, params) : client.call<T>(method, params);

export function LocalModelsPanel({
  listing,
  onRefresh,
  onListing,
  client,
  onConfigure,
}: {
  listing: LocalModelListResult | null;
  onRefresh: () => void;
  /** Takes the listing a rescan returned, so the app's other views follow it. */
  onListing?: (listing: LocalModelListResult) => void;
  client: DaemonClient | null;
  /** Opens the model settings dialog, on one model when `id` is given. */
  onConfigure: (id?: string) => void;
}) {
  const hfInput = useRef<HTMLInputElement>(null);
  const showDownload = () => {
    hfInput.current?.scrollIntoView({ behavior: prefersReducedMotion() ? "auto" : "smooth", block: "center" });
    hfInput.current?.focus();
  };
  const [rescan, setRescan] = useState<RescanState>({ kind: "idle" });
  const download = <HfDownload client={client} onDone={onRefresh} inputRef={hfInput} off={listing !== null && !localEnabled(listing)} />;
  const switchCard = listing && <LocalSwitchCard listing={listing} client={client} onChanged={onRefresh} />;
  if (!listing || !listing.enabled) {
    return (
      <div className="models local-models">
        {switchCard}
        <ModelSetup client={client} onChanged={onRefresh} onDownload={showDownload} localOff={listing !== null && !localEnabled(listing)} />
        {download}
        {client && <RuntimeCard client={client} onChanged={onRefresh} />}
      </div>
    );
  }
  return (
    <div className="models local-models">
      {switchCard}
      <div className="models-toolbar local-models-toolbar">
        {rescan.kind === "scanning" && (
          <span className="muted rescan-status" role="status">
            <Spinner /> Scanning…
          </span>
        )}
        {rescan.kind === "done" && (
          <span className="muted rescan-status" role="status">
            {rescan.message}
          </span>
        )}
        <Tooltip text="Scan the model folders and the download folder again (set them in Settings → Models). Turns nothing on.">
          <button
            className="ghost small"
            disabled={!client || rescan.kind === "scanning"}
            onClick={() => client && void runRescan(callOf(client), setRescan, (next) => (onListing ? onListing(next) : onRefresh()))}
          >
            <RefreshCw aria-hidden="true" /> Rescan
          </button>
        </Tooltip>
        <button className="ghost small" onClick={() => onConfigure()}>
          <SlidersHorizontal aria-hidden="true" /> Configure
        </button>
      </div>
      {rescan.kind === "failed" && <Notice tone="danger">{rescan.message}</Notice>}
      <ModelTable listing={listing} client={client} onChanged={onRefresh} onConfigure={onConfigure} />
      {listing.skipped.length > 0 && (
        <details className="skipped">
          <summary className="muted">
            Left out {listing.skipped.length} item{listing.skipped.length === 1 ? "" : "s"} that are not usable chat models
          </summary>
          <ul>
            {listing.skipped.map((s) => (
              <li key={s.path}>
                <code title={s.path}>{s.path}</code> — {s.reason}
              </li>
            ))}
          </ul>
        </details>
      )}
      {download}
      {client && <RuntimeCard client={client} onChanged={onRefresh} />}
    </div>
  );
}

/**
 * The global switch (`models.local.enabled`) and, while it is off, the note saying so and the
 * house-model choices (Emperor and Consul), which stay listed but off.
 */
function LocalSwitchCard({
  listing,
  client,
  onChanged,
}: {
  listing: LocalModelListResult;
  client: DaemonClient | null;
  onChanged: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const on = localEnabled(listing);
  const toggle = async (next: boolean) => {
    if (!client) return;
    setBusy(true);
    setError(null);
    try {
      // `models.local.enabled` is the user's own setting: made through the app's own connection.
      const own = client;
      await setLocalEnabled(<T,>(method: string, params?: unknown) => callAsUser<T>(own, method, params), next);
      onChanged();
    } catch (failure) {
      setError(message(failure));
    } finally {
      setBusy(false);
    }
  };
  return (
    <section className="card local-switch" aria-labelledby="local-switch-title">
      <div className="local-switch-row">
        <strong id="local-switch-title">Local models</strong>
        <Switch checked={on} onChange={(next) => void toggle(next)} label="Enabled: local models" disabled={!client || busy} />
      </div>
      {on ? (
        <p className="muted">On. Each model below has its own switch too; a model runs only when both are on.</p>
      ) : (
        <>
          <Notice tone="info">{LOCAL_OFF_NOTE}</Notice>
          <ul className="house-off" aria-label="House models">
            {HOUSE_MODELS.map((model) => (
              <li key={model.id}>
                <span>
                  <strong>{model.name}</strong> <span className="muted">· {approxSize(model.approxBytes)}</span>
                </span>
                <Badge className="off" title="Local models are off, so it is neither downloaded nor chosen">
                  off
                </Badge>
              </li>
            ))}
          </ul>
        </>
      )}
      {error && <Notice tone="danger">{error}</Notice>}
    </section>
  );
}

/** How a found `llama-server` was installed, in words. */
const KIND_NAMES: Record<RuntimeStatusResult["install_kind"], string> = {
  managed: "Imperium's build",
  winget: "winget",
  scoop: "scoop",
  chocolatey: "Chocolatey",
  homebrew: "Homebrew",
  lmstudio: "LM Studio",
  folder: "a llama.cpp folder",
  other: "this computer",
};

/** Where the `llama-server` in use comes from, in words. */
function runtimeSource(status: RuntimeStatusResult): string {
  switch (status.source) {
    case "custom":
      return "Your llama-server";
    case "detected":
      return `Found on this computer (${KIND_NAMES[status.install_kind]})`;
    default:
      return status.installed ? `Imperium's build: llama.cpp ${status.llama_cpp_ref} (${status.pack})` : "Not installed yet";
  }
}

/** Whether the GPU is visible, in words. */
function gpuVisible(status: RuntimeStatusResult): string {
  if (status.gpu_visible == null) return "unknown until a model loads";
  return status.gpu_visible ? "yes" : "no";
}

/** The `llama-server` path shown for a found candidate: its folder's last parts. */
function shortPath(path: string): string {
  const parts = path.split(/[\\/]/).filter(Boolean);
  return parts.length > 4 ? `…/${parts.slice(-4).join("/")}` : path;
}

/**
 * The llama.cpp runtime: which `llama-server` is used (yours, one found on this computer, or
 * Imperium's build), its backend and whether it sees the GPU, updates, and how to change it.
 * Nothing is downloaded without a yes: a download or an update first shows its source and size
 * (the confirmation below), and only its button starts it; progress shows here. The daily check
 * for a newer release downloads nothing. `onChanged` runs once the server in use may have
 * changed, so the model listing follows.
 */
function RuntimeCard({ client, onChanged }: { client: DaemonClient; onChanged?: () => void }) {
  const [status, setStatus] = useState<RuntimeStatusResult | null>(null);
  const [checking, setChecking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [install, setInstall] = useState<RuntimeInstallJob | null>(null);
  const [update, setUpdate] = useState<RuntimeUpdateJob | null>(null);
  const [candidate, setCandidate] = useState("");
  // A download waiting for the user's yes: what it is, shown with its source and size first.
  const [pending, setPending] = useState<"install" | "update" | null>(null);
  const [asking, setAsking] = useState(false);
  // The server last reported, so the model listing is refreshed when it changes.
  const usedRef = useRef<string | null>(null);

  const check = async (work?: () => Promise<RuntimeStatusResult>) => {
    setChecking(true);
    setError(null);
    try {
      const next = await (work ? work() : client.call<RuntimeStatusResult>("runtime.status"));
      const used = `${next.source}:${next.server_path}:${next.installed}`;
      if (usedRef.current !== null && usedRef.current !== used) onChanged?.();
      usedRef.current = used;
      setStatus(next);
      if (next.install) setInstall(next.install);
      if (next.update_job) setUpdate(next.update_job);
    } catch (failure) {
      setError(message(failure));
    } finally {
      setChecking(false);
    }
  };

  useEffect(() => {
    // The daily check for a newer release (cached by the daemon; it downloads nothing), then the status.
    void client
      .call<RuntimeUpdateCheck>("runtime.check_update", { force: false })
      .catch(() => undefined)
      .then(() => check());
    const off = client.onNotification((notification) => {
      if (notification.method === "runtime.install_progress") {
        const job = notification.params as RuntimeInstallJob;
        setInstall(job);
        if (job.state !== "running") void check();
      } else if (notification.method === "runtime.update_progress") {
        const job = notification.params as RuntimeUpdateJob;
        setUpdate(job);
        if (job.state !== "running") void check();
      }
    });
    return () => {
      off();
    };
    // Checking again follows the client; `check` is a fresh closure each render.
  }, [client]);

  const useServer = (path: string | null) =>
    check(() => userCall<RuntimeStatusResult>("runtime.set_server", { path }));
  const choose = async () => {
    const path = await pickFile("Choose llama-server");
    if (path) await useServer(path);
  };
  // The release the user was shown and approved: the daemon installs exactly it, and refuses when
  // the latest has changed since.
  const startInstall = () => {
    const release = status?.update_check?.latest;
    if (!release) {
      setError("Read the latest llama.cpp release first (Check), so you can see what it downloads.");
      return;
    }
    userCall<RuntimeInstallJob>("runtime.install", { release }).then(setInstall, (failure) => setError(message(failure)));
  };
  // Imperium's build is preferred over a found one once installed; over your own only when
  // the custom path is cleared.
  const useOfficial = async () => {
    if (status?.source === "custom") await useServer(null);
    startInstall();
  };
  const startUpdate = () => {
    userCall<RuntimeUpdateJob>("runtime.update_external", {}).then(setUpdate, (failure) => setError(message(failure)));
  };
  // Shows what would be downloaded (reading the release first when its size is not known) and
  // waits for the yes.
  const ask = async (what: "install" | "update") => {
    setPending(what);
    if (status?.update_check?.bytes != null && status.update_check.latest != null) return;
    setAsking(true);
    try {
      await client.call<RuntimeUpdateCheck>("runtime.check_update", { force: true });
      await check();
    } catch (failure) {
      setError(message(failure));
      setPending(null);
    } finally {
      setAsking(false);
    }
  };
  const approve = async () => {
    const what = pending;
    setPending(null);
    if (what === "update") {
      const release = status?.update_check?.latest;
      if (!release) return;
      userCall<RuntimeInstallJob>("runtime.update", { release }).then(setInstall, (failure) => setError(message(failure)));
    } else if (what === "install") {
      await useOfficial();
    }
  };

  const ready = status?.runs && !status.problem;
  const installing = install?.state === "running";
  const updating = update?.state === "running";
  const percent = install && install.total_bytes > 0 ? Math.floor((install.done_bytes / install.total_bytes) * 100) : 0;
  const candidates = status?.candidates ?? [];
  const picked = candidates.includes(candidate) ? candidate : (candidates[0] ?? "");
  return (
    <section className={`card runtime-card${ready ? " ready" : status ? " attention" : ""}`} aria-labelledby="runtime-title">
      <div className="section-head">
        <h3 id="runtime-title">llama.cpp runtime</h3>
        {status && (
          <Badge tone={ready ? "ok" : "danger"}>{ready ? "ready" : status.runs ? "check" : "not ready"}</Badge>
        )}
        <Tooltip text="Run llama-server again to check">
          <button className="ghost small" onClick={() => void check()} disabled={checking}>
            <RefreshCw aria-hidden="true" /> Check
          </button>
        </Tooltip>
      </div>
      {!status && checking && (
        <p className="muted setup-status" role="status">
          <Spinner /> Checking llama-server…
        </p>
      )}
      {status && (
        <>
          <p className="runtime-path">
            {runtimeSource(status)}: <code title={status.server_path}>{status.server_path}</code>
          </p>
          <dl className="runtime-facts">
            <dt>Backend</dt>
            <dd>{status.backend}</dd>
            <dt>GPU visible</dt>
            <dd>{gpuVisible(status)}</dd>
            {status.build != null && (
              <>
                <dt>Build</dt>
                <dd>
                  b{status.build}
                  {status.pinned_build != null && status.build < status.pinned_build ? ` (Imperium uses b${status.pinned_build})` : ""}
                </dd>
              </>
            )}
          </dl>
          {status.installed && <p>{status.summary}</p>}
          {!status.installed && status.source === "pack" && (
            <p>
              No llama.cpp runtime yet. Imperium never downloads one without your approval: install the official build for this computer (
              {status.suggested_pack}), which shows its source and size first, or choose a llama-server you already have.
            </p>
          )}
          {offersOf(status).map((offer) => (
            <div className="runtime-update" key={offer.runtime}>
              <p>{offer.message}</p>
              {offer.runtime === "llamacpp" ? (
                <button className="primary small" onClick={() => void ask("install")} disabled={installing || asking || checking}>
                  <Download aria-hidden="true" /> Download llama.cpp{sizeText(offer.bytes) ? ` (${sizeText(offer.bytes)})` : ""}
                </button>
              ) : (
                <p className="muted">
                  Approve it from a terminal with <code>{offer.command}</code>; it shows what it needs and asks before downloading.
                </p>
              )}
            </div>
          ))}
          {updateAvailable(status.update_check) && (
            <div className="runtime-update">
              <p className="update-warning">{updateAvailable(status.update_check)}</p>
              <button className="small" onClick={() => void ask("update")} disabled={installing || asking || checking}>
                <Download aria-hidden="true" /> Update to {status.update_check?.latest}
              </button>
            </div>
          )}
          {pending && (
            <div className="runtime-update" role="group" aria-label="Confirm download">
              <p>{downloadSummary(status.update_check)}</p>
              <button className="primary small" onClick={() => void approve()} disabled={asking || installing}>
                <Download aria-hidden="true" /> Download and install
              </button>
              <button className="small" onClick={() => setPending(null)}>
                Cancel
              </button>
            </div>
          )}
          {status.problem && status.installed && <Notice tone="warn">{status.problem}</Notice>}
          {status.update && (
            <div className="runtime-update">
              <p className={status.update.action === "managed" ? "muted" : "update-warning"}>{status.update.message}</p>
              {status.update.action === "package_manager" && (
                <button className="small" onClick={startUpdate} disabled={updating || checking} title={status.update.command ?? undefined}>
                  <Download aria-hidden="true" /> Update
                </button>
              )}
              {status.update.action === "use_managed" && (
                <button className="small" onClick={() => void ask("install")} disabled={installing || asking || checking}>
                  <Download aria-hidden="true" /> Use Imperium's build instead
                </button>
              )}
            </div>
          )}
          {candidates.length > 0 && (
            <div className="runtime-candidates">
              <label htmlFor="runtime-candidate" className="muted">
                Use detected…
              </label>
              <Select
                id="runtime-candidate"
                value={picked}
                onChange={setCandidate}
                options={candidates.map((path) => ({ value: path, label: shortPath(path), description: path }))}
              />
              <button className="small" onClick={() => void useServer(picked)} disabled={checking || !picked}>
                Use this
              </button>
            </div>
          )}
          <div className="models-toolbar">
            <button
              className={status.source === "pack" && !status.installed ? "primary small" : "small"}
              onClick={() => void ask("install")}
              disabled={installing || asking}
              title="Shows what it downloads from ggml-org/llama.cpp on GitHub (source and size) and asks before downloading"
            >
              <Download aria-hidden="true" /> {status.installed && status.source === "pack" ? "Reinstall" : "Install"} official build (
              {status.suggested_pack})
            </button>
            <button className="small" onClick={() => void choose()} disabled={checking}>
              Choose file…
            </button>
            {status.source === "custom" && (
              <button className="small" onClick={() => void useServer(null)} disabled={checking}>
                Stop using my llama-server
              </button>
            )}
          </div>
        </>
      )}
      {install && (install.state === "running" || install.state === "failed") && (
        <div className="runtime-install">
          <progress max={100} value={percent} aria-label={`Installing ${install.pack}`} />
          {install.state === "failed" ? (
            <Notice tone="danger">{`Installing ${install.pack} failed — ${install.message ?? "no reason given"}`}</Notice>
          ) : (
            <p className="muted" role="status">
              {`Installing ${install.pack} — ${percent}%${install.total_bytes > 0 ? ` of ${(install.total_bytes / MIB).toFixed(0)} MiB` : ""}`}
            </p>
          )}
        </div>
      )}
      {update && (
        <div className="runtime-install">
          {update.state === "failed" ? (
            <Notice tone="danger">{`Updating llama.cpp failed (${update.command})`}</Notice>
          ) : (
            <p className="muted" role="status">
              {update.state === "running" ? `Updating llama.cpp: ${update.command}` : `Updated llama.cpp with ${update.command}`}
            </p>
          )}
          {update.output && <pre className="runtime-output">{update.output}</pre>}
        </div>
      )}
      {error && <Notice tone="danger">{error}</Notice>}
    </section>
  );
}

/**
 * The models found, each with Use (make it the default), Test, Settings, and the favourite and
 * hide toggles: favourites first, hidden models last in a collapsed group.
 */
function ModelTable({
  listing,
  client,
  onChanged,
  onConfigure,
}: {
  listing: LocalModelListResult;
  client: DaemonClient | null;
  onChanged: () => void;
  onConfigure: (id?: string) => void;
}) {
  const [testing, setTesting] = useState<string | null>(null);
  const [results, setResults] = useState<Record<string, ModelTestResult | { error: string }>>({});
  const [error, setError] = useState<string | null>(null);
  const [showHidden, setShowHidden] = useState(false);
  const { marks, toggle } = useModelMarks();

  if (listing.models.length === 0) {
    return (
      <EmptyState
        title={`No models in ${listing.folders.join(", ")} yet`}
        body="GGUF files and Hugging Face folders are recognised."
      />
    );
  }
  const use = (row: LocalModelRow) => {
    setError(null);
    if (!client) return;
    // `models.default` is the user's own setting: the app's own connection.
    callAsUser<ModelUseResult>(client, "models.use", { model: localSpec(row) }).then(onChanged, (failure) => setError(message(failure)));
  };
  const test = async (row: LocalModelRow) => {
    if (!client) return;
    setTesting(row.id);
    setResults((all) => {
      const { [row.id]: _, ...rest } = all;
      return rest;
    });
    try {
      const result = await client.call<ModelTestResult>("models.test", { model: localSpec(row) });
      setResults((all) => ({ ...all, [row.id]: result }));
      onChanged();
    } catch (failure) {
      setResults((all) => ({ ...all, [row.id]: { error: message(failure) } }));
    } finally {
      setTesting(null);
    }
  };
  const arranged = arrangeModels(listing.models, localSpec, marks);
  const modelRows = (row: LocalModelRow, hidden: boolean) => {
    const spec = localSpec(row);
    return (
      <ModelRows
        key={row.id}
        row={row}
        isDefault={listing.default_model === spec}
        unusable={row.problem != null || rowIsOff(listing, row) || (row.placement === "none" && !row.loaded)}
        offReason={offReason(listing, row)}
        globalOff={!localEnabled(listing)}
        onSwitch={(on) => {
          setError(null);
          if (client) setModelEnabled(savingAsUser(client), localSpec(row), on).then(onChanged, (failure) => setError(message(failure)));
        }}
        hidden={hidden}
        mark={markOf(marks, spec)}
        testing={testing === row.id}
        busy={testing !== null}
        result={results[row.id]}
        onUse={() => use(row)}
        onTest={() => void test(row)}
        onSettings={() => onConfigure(row.id)}
        onMark={(mark) => toggle(spec, mark)}
      />
    );
  };
  return (
    <>
      <table className="table compact local-model-table" role="table">
        <thead role="rowgroup">
          <tr role="row">
            <th role="columnheader">Model</th>
            <th role="columnheader">Quant</th>
            <th role="columnheader">Size</th>
            <th role="columnheader">Context</th>
            <th role="columnheader">On this machine</th>
            <th role="columnheader">
              <span className="visually-hidden">Actions</span>
            </th>
          </tr>
        </thead>
        <tbody role="rowgroup">
          {[...arranged.favourites, ...arranged.normal].map((row) => modelRows(row, false))}
          {arranged.hidden.length > 0 && (
            <HiddenGroupRow count={arranged.hidden.length} open={showHidden} colSpan={6} onToggle={() => setShowHidden((open) => !open)} />
          )}
          {showHidden && arranged.hidden.map((row) => modelRows(row, true))}
        </tbody>
      </table>
      {error && <Notice tone="danger">{error}</Notice>}
    </>
  );
}

function ModelRows({
  row,
  isDefault,
  unusable,
  offReason,
  globalOff,
  onSwitch,
  hidden,
  mark,
  testing,
  busy,
  result,
  onUse,
  onTest,
  onSettings,
  onMark,
}: {
  row: LocalModelRow;
  isDefault: boolean;
  unusable: boolean;
  /** Why the model is off, or null when it is on. */
  offReason: string | null;
  /** Local models are off as a whole. */
  globalOff: boolean;
  /** The model's own "Enabled" switch. */
  onSwitch: (on: boolean) => void;
  /** In the collapsed "Hidden" group, drawn dimmed. */
  hidden: boolean;
  mark: ModelMark | null;
  onMark: (mark: ModelMark) => void;
  testing: boolean;
  busy: boolean;
  result: ModelTestResult | { error: string } | undefined;
  onUse: () => void;
  onTest: () => void;
  onSettings: () => void;
}) {
  const fit = `${placement(row)}${row.tokens_per_s != null ? ` · ${row.tokens_per_s.toFixed(1)} tok/s` : ""}`;
  return (
    <>
      <tr role="row" className={[unusable ? "unusable" : null, hidden ? "model-hidden" : null].filter(Boolean).join(" ") || undefined} title={row.path}>
        <td role="cell" className="model-name">
          <span className="model-id" title={row.alias ? row.id : undefined}>
            {row.alias ?? row.id}
          </span>
          <span className="model-meta">
            {row.alias && <span className="muted">{row.id}</span>}
            {row.repo && <span className="muted">{row.repo}</span>}
            {row.runtime === "vllm" && <Badge>vLLM</Badge>}
            {row.runtime === "ncm" && <Badge>NCM</Badge>}
            {row.mmproj && <Badge title={row.mmproj}>vision</Badge>}
            {isDefault && <Badge tone="ok">default</Badge>}
            {offReason !== null && (
              <Badge className="off" title={offReason}>
                off
              </Badge>
            )}
            <span className="muted spec-inline">
              {row.quantization ?? (row.runtime !== "llamacpp" ? "safetensors" : "?")} · {gib(row.size_bytes)} · {context(row.context_length)} context{row.context > 0 && row.context !== row.context_length ? ` · ${context(row.context)}/agent` : ""}
            </span>
            <span className="muted fit-inline">{fit}</span>
          </span>
        </td>
        <td role="cell">{row.quantization ?? (row.runtime !== "llamacpp" ? "safetensors" : "?")}</td>
        <td role="cell">{gib(row.size_bytes)}</td>
        <td
          role="cell"
          title={
            row.context > 0
              ? `Trained for ${context(row.context_length)} tokens; one agent may use up to ${context(row.context)}${row.context_auto ? " (auto: what fits in memory)" : ""}. The KV cache reserves ${context(row.pool_tokens)} now and grows on demand.`
              : undefined
          }
        >
          {context(row.context_length)}
          {row.context > 0 && row.context !== row.context_length && <span className="muted"> · {context(row.context)}/agent</span>}
        </td>
        <td role="cell" className="model-fit">
          <Badge tone={row.loaded ? "ok" : "neutral"} title={row.problem ?? `needs ${gib(row.required_bytes)}`}>
            {fit}
          </Badge>
        </td>
        <td role="cell" className="model-actions">
          <div className="model-actions-row">
          {isDefault ? (
            <span className="muted default-mark">
              <Check aria-hidden="true" /> Default
            </span>
          ) : (
            <button className="small" onClick={onUse} disabled={row.problem != null || offReason !== null} title={offReason === null ? `Use for new sessions: ${localDescription(row)}` : `Off: ${offReason}`}>
              Use
            </button>
          )}
          <Switch checked={row.own_enabled} onChange={onSwitch} label={`Enabled: ${row.alias ?? row.id}`} />
          <button className="small" onClick={onTest} disabled={busy || unusable} title={globalOff ? "Turn on local models first" : "Load it and send one short prompt"}>
            <FlaskConical aria-hidden="true" /> {testing ? "Testing…" : "Test"}
          </button>
          <IconButton
            size="sm"
            icon={SlidersHorizontal}
            onClick={onSettings}
            label={`Settings for ${row.alias ?? row.id}`}
            tooltip="Context, slots, GPU layers…"
          />
          <ModelMarkButtons name={row.id} mark={mark} onToggle={onMark} />
          </div>
        </td>
      </tr>
      {row.problem && (
        <tr role="row" className="model-note">
          <td role="cell" colSpan={6} className="muted">
            {row.problem}
          </td>
        </tr>
      )}
      {testing && (
        <tr role="row" className="model-note">
          <td colSpan={6} className="muted" role="status">
            Loading {row.alias ?? row.id} and sending a short prompt…
          </td>
        </tr>
      )}
      {result && (
        <tr role="row" className="model-note">
          <td role="cell" colSpan={6}>
            {"error" in result ? (
              <Notice tone="danger">Test failed — {result.error}</Notice>
            ) : result.ok ? (
              <span role="status">
                <strong>“{result.reply}”</strong>{" "}
                <span className="muted">
                  {result.completion_tokens} tokens in {result.seconds.toFixed(1)} s
                  {result.tokens_per_s != null ? ` · ${result.tokens_per_s.toFixed(1)} tok/s` : ""}
                  {result.load_seconds >= 1 ? ` · loaded in ${result.load_seconds.toFixed(0)} s` : ""}
                </span>
              </span>
            ) : (
              <Notice tone="danger">Test failed — {result.message ?? "no reason given"}</Notice>
            )}
          </td>
        </tr>
      )}
    </>
  );
}

/** The "Download from Hugging Face" form and the progress of downloads. */
function HfDownload({
  client,
  onDone,
  inputRef,
  off,
}: {
  client: DaemonClient | null;
  onDone: () => void;
  inputRef: RefObject<HTMLInputElement | null>;
  /** Local models are off: nothing downloads until they are turned on. */
  off: boolean;
}) {
  const [repo, setRepo] = useState("");
  const [files, setFiles] = useState<HfFilesResult | null>(null);
  const [variant, setVariant] = useState("");
  const [mmproj, setMmproj] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [jobs, setJobs] = useState<DownloadJob[]>([]);

  // Follow every download, including ones started elsewhere (the CLI, another window).
  useEffect(() => {
    if (!client) return;
    client.call<ModelDownloadsResult>("models.downloads").then(({ jobs }) => setJobs(jobs), () => {});
    const off = client.onNotification((notification) => {
      if (notification.method !== "models.download_progress") return;
      const job = notification.params as DownloadJob;
      setJobs((current) => {
        const index = current.findIndex((other) => other.job_id === job.job_id);
        return index < 0 ? [...current, job] : current.map((other, i) => (i === index ? job : other));
      });
      if (job.state === "done") onDone();
    });
    return () => {
      off();
    };
    // onDone is a fresh closure on every render; following the client is what matters.
  }, [client]);

  const list = async (event: FormEvent) => {
    event.preventDefault();
    if (!client || !repo.trim()) return;
    setBusy(true);
    setError(null);
    setFiles(null);
    try {
      const result = await client.call<HfFilesResult>("models.hf_files", { repo: repo.trim() });
      setFiles(result);
      setVariant(result.default ?? result.variants[0]?.name ?? "");
      setMmproj(false);
    } catch (failure) {
      setError(message(failure));
    } finally {
      setBusy(false);
    }
  };

  const start = async () => {
    if (!client || !files || !variant) return;
    setBusy(true);
    setError(null);
    try {
      const job = await client.call<DownloadJob>("models.download", {
        repo: files.repo,
        revision: files.revision,
        quant: variant,
        mmproj,
      });
      setJobs((current) => (current.some((other) => other.job_id === job.job_id) ? current : [...current, job]));
    } catch (failure) {
      setError(message(failure));
    } finally {
      setBusy(false);
    }
  };

  const cancel = (jobId: string) => {
    client?.call("models.download_cancel", { job_id: jobId }).catch((failure) => setError(message(failure)));
  };

  return (
    <section className="hf-download" aria-labelledby="hf-download-title">
      <h3 id="hf-download-title">Download from Hugging Face</h3>
      {off && <p className="muted">Local models are off, so nothing downloads. Turn them on above first.</p>}
      <form className="models-toolbar" onSubmit={list}>
        <label htmlFor="hf-repo" className="field-label">
          Repository
        </label>
        <input
          id="hf-repo"
          className="field"
          ref={inputRef}
          value={repo}
          placeholder="owner/name, e.g. Qwen/Qwen3-8B-GGUF"
          spellCheck={false}
          autoComplete="off"
          onChange={(event) => setRepo(event.target.value)}
        />
        <button type="submit" className="small" disabled={!client || off || busy || !repo.trim()}>
          <Search aria-hidden="true" /> List files
        </button>
      </form>
      {busy && (
        <p className="muted setup-status" role="status">
          <Spinner /> Working…
        </p>
      )}
      {error && <Notice tone="danger">{error}</Notice>}
      {files && files.variants.length === 0 && <Notice tone="info">{files.repo} has no GGUF or safetensors weights to download.</Notice>}
      {files && files.variants.length > 0 && (
        <div className="models-toolbar">
          <label htmlFor="hf-variant" className="field-label">
            Quantisation
          </label>
          <Select
            id="hf-variant"
            value={variant}
            onChange={setVariant}
            options={files.variants.map((option) => ({
              value: option.name,
              label: option.name,
              description: `${gib(option.size_bytes)} · ${fitHint(option.fit)}`,
            }))}
          />
          {files.projectors.length > 0 && (
            <label className="check-label">
              <input type="checkbox" checked={mmproj} onChange={(event) => setMmproj(event.target.checked)} /> Include
              vision projector
            </label>
          )}
          <button className="primary small" onClick={start} disabled={off || busy || !variant}>
            <Download aria-hidden="true" /> Download
          </button>
        </div>
      )}
      {files && files.variants.length > 0 && <p className="muted">Saves to {files.download_dir}</p>}
      {jobs.length > 0 && (
        <ul className="downloads" aria-label="Downloads">
          {jobs.map((job) => (
            <DownloadRow key={job.job_id} job={job} onCancel={() => cancel(job.job_id)} />
          ))}
        </ul>
      )}
    </section>
  );
}

function DownloadRow({ job, onCancel }: { job: DownloadJob; onCancel: () => void }) {
  const percent = job.total_bytes > 0 ? Math.floor((job.done_bytes / job.total_bytes) * 100) : 0;
  let status: string;
  switch (job.state) {
    case "running":
      status = `Downloading ${job.file ?? ""} — ${percent}% (${gib(job.done_bytes)} of ${gib(job.total_bytes)})`;
      break;
    case "done":
      status = `Done — use it as ${job.model}`;
      break;
    case "failed":
      status = `Failed — ${job.message ?? "no reason given"}`;
      break;
    case "cancelled":
      status = "Cancelled — downloading it again resumes";
      break;
  }
  const label = `${job.repo} ${job.variant}`;
  return (
    <li className={`download ${job.state}`}>
      <div className="download-head">
        <span>{label}</span>
        <Badge tone={job.state === "done" ? "ok" : job.state === "running" ? "accent" : job.state === "failed" ? "danger" : "neutral"}>
          {job.state}
        </Badge>
        {job.state === "running" && (
          <button className="small" onClick={onCancel} aria-label={`Cancel download of ${label}`}>
            <X aria-hidden="true" /> Cancel
          </button>
        )}
      </div>
      <progress max={100} value={job.state === "done" ? 100 : percent} aria-label={`${label} progress`} />
      {job.state === "failed" ? <Notice tone="danger">{status}</Notice> : <p className="muted">{status}</p>}
    </li>
  );
}
