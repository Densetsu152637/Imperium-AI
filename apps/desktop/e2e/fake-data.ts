// The data the journeys give the fake daemon: a model table, a review, local models, connectors
// and plugins. Each is typed by `@imperium/protocol`, so a renamed field fails the typecheck.

import type {
  CatalogServer,
  InstalledPlugin,
  MarketplaceInfo,
  McpCatalogResult,
  McpListResult,
  McpLoginResult,
  McpSaveResult,
  McpServerInfo,
  McpStatus,
  ModelRow,
  PluginHookRun,
  PluginListing,
  PluginPreview,
  PluginsBrowseResult,
  PluginsInstallResult,
  PluginsListResult,
  PluginsMarketplaceListResult,
  PluginsSuggestionsResult,
} from "@imperium/protocol";

import { INVALID_PARAMS, RpcFailure, type FakeDaemon } from "./fake-daemon.ts";

/** A hosted model with a configured endpoint. */
export function cloudModel(id: string, reasoning: boolean): ModelRow {
  return {
    id,
    spec: `cloud:${id}`,
    alias: null,
    location: "cloud",
    tier: "standard",
    tags: [],
    input_usd_per_mtok: 1,
    output_usd_per_mtok: 2,
    endpoint_configured: true,
    context_window: 100_000,
    enabled: true,
    reasoning,
  };
}

/** Two hosted models: `swift` does not reason, `sage` does. */
export const MODEL_TABLE: ModelRow[] = [cloudModel("swift", false), cloudModel("sage", true)];

/** A connector in the catalogue that signs in with OAuth: nothing to fill in. */
export const CATALOG_SERVER: CatalogServer = {
  id: "tracker",
  name: "Tracker",
  description: "Issues and projects from the Tracker service.",
  category: "Productivity",
  icon: null,
  publisher: "Tracker",
  homepage: null,
  command: null,
  args: [],
  env: {},
  url: "https://mcp.tracker.test/mcp",
  headers: {},
  bearer: null,
  fields: [],
};

/**
 * Connectors: a catalogue with one server, installed with `mcp.install`, signed in with
 * `mcp.login` and switched with `mcp.set_enabled`. Returns the installed servers, as they change.
 */
export function fakeConnectors(daemon: FakeDaemon): { servers: McpServerInfo[] } {
  const state = { servers: [] as McpServerInfo[] };
  const replace = (server: McpServerInfo): McpSaveResult => {
    state.servers = [...state.servers.filter((one) => one.name !== server.name), server];
    return { server };
  };
  const named = (name: string): McpServerInfo => {
    const server = state.servers.find((one) => one.name === name);
    if (!server) throw new RpcFailure(INVALID_PARAMS, `no connector named ${name}`);
    return server;
  };
  daemon.on(
    "mcp.list",
    (): McpListResult => ({ servers: state.servers, plugins: [], skills: [], agents: [], user_file: "/config/imperium.toml", problems: [] }),
  );
  daemon.on("mcp.catalog", (): McpCatalogResult => ({ entries: [CATALOG_SERVER], override_file: "/config/catalog.toml", problems: [] }));
  daemon.on("mcp.install", (params) => {
    const { name } = params as { name: string };
    return replace({
      name,
      config: {
        command: null,
        args: [],
        env: {},
        secret_env: {},
        url: CATALOG_SERVER.url,
        headers: {},
        bearer_secret: null,
        allow: [],
        enabled: true,
        timeout_s: null,
        catalog: CATALOG_SERVER.id,
      },
      status: { state: "untested", tools: [], error: null, checked_at: null, missing_secrets: [], sign_in: "needs_sign_in" },
    });
  });
  // The sign-in finishes in the user's browser; here it is done as soon as it is asked for.
  daemon.on("mcp.login", (params): McpLoginResult => {
    const server = named((params as { name: string }).name);
    replace({ ...server, status: { ...server.status, state: "connected", tools: ["search_issues"], sign_in: "signed_in" } });
    return { authorization_url: "https://tracker.test/oauth/authorize" };
  });
  daemon.on("mcp.test", (params): McpStatus => named((params as { name: string }).name).status);
  daemon.on("mcp.set_enabled", (params) => {
    const { name, enabled } = params as { name: string; enabled: boolean };
    const server = named(name);
    return replace({ ...server, config: { ...server.config, enabled }, status: { ...server.status, state: enabled ? "connected" : "disabled" } });
  });
  return state;
}

/** A plugin a marketplace lists: one skill and one hook, so installing it needs the user's approval. */
export const PLUGIN_LISTING: PluginListing = {
  id: "changelog@house",
  name: "changelog",
  marketplace: "house",
  description: "Writes a changelog from the commits since the last tag.",
  version: "1.0.0",
  author: "Imperium",
  homepage: null,
  license: "MIT",
  category: "Writing",
  keywords: [],
  tags: [],
  source_kind: "git",
  source: "https://example.test/house/changelog.git",
  components: { skills: ["changelog"], commands: [], agents: [], hooks: 1, mcp_servers: [] },
};

/** The command the plugin runs after each commit, which is what the user approves. */
const HOOK: PluginHookRun = { event: "PostToolUse", matcher: "git_commit", command: "node write-changelog.js", url: null, launcher: false };

/**
 * Plugins: one marketplace listing one plugin, previewed with `plugins.inspect` and installed
 * with `plugins.install`. An installed plugin is withheld until the user approves it in the
 * app's own dialog: a test answers `plugin_approve` with `install` and `approve`, as the shell
 * installs the plugin and has the daemon record the approval.
 */
export function fakePlugins(daemon: FakeDaemon): { installed: InstalledPlugin[]; install(): PluginsInstallResult; approve(name: string): void } {
  const state = {
    installed: [] as InstalledPlugin[],
    install,
    /** Approves an installed plugin, by its name or its id (`name@marketplace`). */
    approve(name: string): void {
      state.installed = state.installed.map((plugin) =>
        plugin.name === name || plugin.id === name ? { ...plugin, withheld: false, reason: null, approval: "approved", enabled: true } : plugin,
      );
    },
  };
  const marketplace: MarketplaceInfo = {
    name: "house",
    source: "https://example.test/house/marketplace.git",
    revision: null,
    kind: "git",
    built_in: false,
    enabled: true,
    commit: "0123456789abcdef0123456789abcdef01234567",
    refreshed_unix_ms: 1_700_000_000_000,
    plugin_count: 1,
    problems: [],
  };
  daemon.on("plugins.marketplace_list", (): PluginsMarketplaceListResult => ({ marketplaces: [marketplace] }));
  daemon.on("plugins.browse", (): PluginsBrowseResult => ({ plugins: [PLUGIN_LISTING], problems: [] }));
  daemon.on("plugins.list", (): PluginsListResult => ({ plugins: state.installed, problems: [] }));
  daemon.on(
    "plugins.suggestions",
    (): PluginsSuggestionsResult => ({ source_folder: null, trusted: false, muted: false, marketplaces: [], plugins: [] }),
  );
  daemon.on(
    "plugins.inspect",
    (): PluginPreview => ({
      id: PLUGIN_LISTING.id,
      name: PLUGIN_LISTING.name,
      marketplace: marketplace.name,
      marketplace_source: marketplace.source,
      marketplace_commit: marketplace.commit,
      source_kind: PLUGIN_LISTING.source_kind,
      source: PLUGIN_LISTING.source,
      commit: "89abcdef0123456789abcdef0123456789abcdef",
      description: PLUGIN_LISTING.description,
      version: PLUGIN_LISTING.version,
      author: PLUGIN_LISTING.author,
      homepage: null,
      license: PLUGIN_LISTING.license,
      hooks: [HOOK],
      servers: [],
      launcher: false,
      skills: ["changelog"],
      commands: [],
      agents: [],
      commands_with_shell: [],
      sha256: "a".repeat(64),
      runs_digest: "b".repeat(64),
      installed: null,
      notes: [],
    }),
  );
  /** Installs the listed plugin, withheld; the app's shell does the same before it asks for an approval. */
  function install(): PluginsInstallResult {
    state.installed = [
      {
        name: PLUGIN_LISTING.name,
        folder: "/config/plugins/changelog",
        id: PLUGIN_LISTING.id,
        origin: "user",
        source: PLUGIN_LISTING.source,
        commit: "89abcdef0123456789abcdef0123456789abcdef",
        approval: null,
        enabled: false,
        decided_by: "default",
        withheld: true,
        reason: "not approved yet",
        hooks: 1,
        servers: [],
        required_secrets: [],
        missing_secrets: [],
      },
    ];
    return { name: PLUGIN_LISTING.name, path: "/config/plugins/changelog", withheld: true, reason: "not approved yet", notes: [] };
  }
  daemon.on("plugins.install", install);
  return state;
}
