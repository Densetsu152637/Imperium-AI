//! `imperium env` and `imperium env agent`: environments and the named agents in them.

use clap::Subcommand;

use std::path::PathBuf;

use crate::{env, initiative};

#[derive(Debug, Subcommand)]
pub(crate) enum AgentCommand {
    /// List the environment's persistent agents.
    List {
        /// Environment name or id.
        env: String,
    },
    /// Add a persistent agent; it starts at once.
    Add {
        /// Environment name or id.
        env: String,
        /// The agent's name, unique in the environment.
        name: String,
        /// What the agent is for, added to its instructions.
        #[arg(long)]
        role: Option<String>,
        /// How much initiative it takes: off (the default), suggest, or act.
        #[arg(long, value_parser = ["off", "suggest", "act"])]
        initiative: Option<String>,
        #[command(flatten)]
        profile: env::ProfileArgs,
    },
    /// Rename an agent or change its role or permission profile.
    Set {
        /// Environment name or id.
        env: String,
        /// The agent's name or id.
        agent: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        role: Option<String>,
        #[arg(long, value_parser = ["off", "suggest", "act"])]
        initiative: Option<String>,
        #[command(flatten)]
        profile: env::ProfileArgs,
    },
    /// Delete an agent (its session is archived).
    Rm {
        /// Environment name or id.
        env: String,
        /// The agent's name or id.
        agent: String,
    },
    /// Show where an agent's initiative stands.
    Initiative {
        /// Environment name or id.
        env: String,
        /// The agent's name or id.
        agent: String,
    },
    /// List the agent's suggested work and its latest reminder of what is left.
    Suggestions {
        /// Environment name or id.
        env: String,
        /// The agent's name or id.
        agent: String,
    },
    /// Start one of the agent's suggestions as a session.
    Start {
        /// Environment name or id.
        env: String,
        /// The agent's name or id.
        agent: String,
        /// The suggestion's id.
        suggestion: String,
    },
    /// Dismiss one of the agent's suggestions.
    Dismiss {
        /// Environment name or id.
        env: String,
        /// The agent's name or id.
        agent: String,
        /// The suggestion's id.
        suggestion: String,
    },
    /// Ask the agent to review its environment now (it needs initiative turned on).
    Review {
        /// Environment name or id.
        env: String,
        /// The agent's name or id.
        agent: String,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum EnvCommand {
    /// List environments and their folders.
    List,
    /// Create an environment, optionally with folders (the first is the working directory).
    Create { name: String, folders: Vec<PathBuf> },
    /// Add a folder to an environment.
    AddFolder {
        /// Environment name or id.
        env: String,
        folder: PathBuf,
    },
    /// Remove a folder from an environment (the folder itself is untouched).
    RemoveFolder {
        /// Environment name or id.
        env: String,
        folder: PathBuf,
    },
    /// Rename an environment.
    Rename {
        /// Environment name or id.
        env: String,
        name: String,
    },
    /// Delete an environment (its folders are untouched).
    Delete {
        /// Environment name or id.
        env: String,
    },
    /// Choose where an environment's tools run: local, docker, wsl, or ssh. For a remote
    /// runtime, its folders are paths inside it.
    SetRuntime {
        /// Environment name or id.
        env: String,
        /// `local`, `docker`, `wsl`, or `ssh`.
        kind: String,
        /// docker: the image (each command runs in a fresh container with the folders mounted).
        #[arg(long)]
        image: Option<String>,
        /// docker: a running container to `docker exec` into instead.
        #[arg(long)]
        container: Option<String>,
        /// wsl: the distribution.
        #[arg(long)]
        distro: Option<String>,
        /// ssh: a host alias from your SSH config, or user@host[:port].
        #[arg(long)]
        host: Option<String>,
    },
    /// Check that an environment's runtime can be reached.
    Test {
        /// Environment name or id.
        env: String,
    },
    /// Show what the environment's own `.imperium/config.toml` changes for its sessions, and
    /// what it asked for that was refused (it can only narrow your settings).
    Config {
        /// Environment name or id.
        env: String,
    },
    /// Manage an environment's persistent agents (none exist until added).
    Agent {
        #[command(subcommand)]
        command: AgentCommand,
    },
}

/// Runs one `imperium env` subcommand.
pub(crate) fn run(command: EnvCommand) -> anyhow::Result<()> {
    match command {
        EnvCommand::List => env::list(),
        EnvCommand::Create { name, folders } => env::create(name, folders),
        EnvCommand::AddFolder { env: id, folder } => env::add_folder(id, folder),
        EnvCommand::RemoveFolder { env: id, folder } => env::remove_folder(id, folder),
        EnvCommand::Rename { env: id, name } => env::rename(id, name),
        EnvCommand::Delete { env: id } => env::delete(id),
        EnvCommand::SetRuntime {
            env: id,
            kind,
            image,
            container,
            distro,
            host,
        } => env::set_runtime(id, env::runtime(&kind, image, container, distro, host)?),
        EnvCommand::Test { env: id } => env::test(id),
        EnvCommand::Config { env: id } => env::config(id),
        EnvCommand::Agent { command } => agent(command),
    }
}

/// Runs one `imperium env agent` subcommand.
fn agent(command: AgentCommand) -> anyhow::Result<()> {
    match command {
        AgentCommand::List { env: id } => env::agent_list(id),
        AgentCommand::Add {
            env: id,
            name,
            role,
            initiative,
            profile,
        } => env::agent_add(id, name, role, initiative, profile),
        AgentCommand::Set {
            env: id,
            agent,
            name,
            role,
            initiative,
            profile,
        } => env::agent_set(id, agent, name, role, initiative, profile),
        AgentCommand::Rm { env: id, agent } => env::agent_remove(id, agent),
        AgentCommand::Initiative { env: id, agent } => initiative::show(id, agent),
        AgentCommand::Suggestions { env: id, agent } => initiative::suggestions(id, agent),
        AgentCommand::Start {
            env: id,
            agent,
            suggestion,
        } => initiative::start(id, agent, suggestion),
        AgentCommand::Dismiss {
            env: id,
            agent,
            suggestion,
        } => initiative::dismiss(id, agent, suggestion),
        AgentCommand::Review { env: id, agent } => initiative::review(id, agent),
    }
}
