//! `plugins.marketplace_*` and `plugins.browse`: the plugin marketplaces the user (or Imperium,
//! for the official one) lists, and what they offer.
//!
//! A marketplace is `[plugins.marketplaces.<name>]` in the user's config. A git source is cloned
//! into `<data>/marketplaces/<name>/` (made on the first browse or refresh, replaced as a whole
//! when a refresh finds a new commit); a folder is read in place. The daemon's own record of what
//! it read (commit, time, a hash of each entry, problems) is `<data>/marketplaces.json`.
//!
//! Adding, refreshing and browsing fetch and parse; none of them runs a hook, a server, a build
//! step, an install script or a git hook (`extension_install`'s git call turns the `ext::`
//! transport off and never prompts). A plugin's files are not fetched here at all: browsing
//! reads only the marketplace's own repository. The official marketplace is built into the
//! settings, so listing it needs no network.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use imperium_api::encoding::hex;
use imperium_api::time::unix_ms;
use imperium_config::{
    MarketplaceSettings, OFFICIAL_MARKETPLACE, OFFICIAL_MARKETPLACE_SOURCE, Settings,
    same_marketplace_source,
};
use imperium_extensions::marketplace::{self, Entry, Marketplace, Source as PluginSource};
use imperium_extensions::plugins::{Declared, inside};
use imperium_protocol::methods::{
    MarketplaceInfo, MarketplaceKind, MarketplaceRefresh, PluginComponents, PluginListing,
    PluginsBrowseParams, PluginsBrowseResult, PluginsMarketplaceAddParams,
    PluginsMarketplaceListResult, PluginsMarketplaceRefreshParams, PluginsMarketplaceRefreshResult,
    PluginsMarketplaceRemoveParams, PluginsMarketplaceRemoveResult,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::extension_install::{self, Staging, move_tree, remove_tree};
use crate::state::DaemonState;

mod browse;
mod manage;
mod source;
mod store;
pub(crate) use browse::Located;
pub(crate) use browse::browse;
pub(crate) use browse::locate;
pub(crate) use browse::markdown_names;
pub(crate) use browse::skill_names;
pub(crate) use manage::add;
pub(crate) use manage::list;
use manage::read_again;
pub(crate) use manage::refresh;
pub(crate) use manage::remove;
use source::{Place, Resolved, display_path, resolve};
pub(crate) use store::is_added;
pub(crate) use store::lock;
use store::{
    OPERATIONS, Record, Store, clone_dir, clone_key, clones_dir, current_settings, load_store,
    update_store,
};

#[cfg(test)]
mod tests;
