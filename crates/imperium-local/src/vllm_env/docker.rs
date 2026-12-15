//! Docker mode: pulling the image and the `docker run` arguments for one model.

use super::containers::{PID_LABEL, SCOPE_LABEL, valid_scope};
use super::plan::{Mode, Plan, valid_image};
use super::record::{Managed, write_managed};
use super::runner::Runner;
use super::setup::{Event, SetupError, step};
use std::path::Path;

pub(super) fn setup_docker(
    runner: &dyn Runner,
    data_dir: &Path,
    plan: &Plan,
    on: &mut dyn FnMut(Event),
) -> Result<Managed, SetupError> {
    let record = Managed {
        mode: Mode::Docker,
        version: plan.version.clone(),
        image: Some(plan.image.clone()),
        distro: None,
        venv: None,
    };
    step(
        runner,
        on,
        "checking Docker",
        "docker",
        &["--version".into()],
        "Docker is not installed or not on PATH; install it and run this again",
    )?;
    step(
        runner,
        on,
        "pulling the image (several GiB)",
        "docker",
        &["pull".into(), plan.image.clone()],
        "Docker is not installed",
    )?;
    write_managed(data_dir, &record).map_err(|message| SetupError {
        step: "recording the environment".into(),
        message,
        tail: Vec::new(),
    })?;
    Ok(record)
}

/// The arguments of `docker run` for one vLLM model: `serve_args` are the `vllm serve` ones
/// ([`crate::backend::Vllm`]'s launch args, without the port), whose model folder is mounted
/// read-only and whose host is opened inside the container; the port is published on the
/// loopback only. The container is named, so it can be removed when the model stops.
pub fn docker_run_args(
    image: &str,
    name: &str,
    port: u16,
    scope: &str,
    serve_args: &[String],
) -> Result<Vec<String>, String> {
    valid_image(image)?;
    valid_scope(scope)?;
    let [serve, folder, rest @ ..] = serve_args else {
        return Err("no model folder to serve".into());
    };
    if serve != "serve" {
        return Err("expected vllm serve arguments".into());
    }
    if folder.contains(',') || folder.contains('\n') {
        return Err(format!("{folder:?} cannot be mounted into a container"));
    }
    // `--pull=never`: only the image `setup --docker` pulled is used, never one fetched while a
    // model loads. `--gpus all` and `--ipc=host` are what vLLM's own instructions use (they give
    // the container every GPU and the host's shared memory); `no-new-privileges` keeps the
    // process from gaining more. Dropping capabilities (`--cap-drop=ALL`) is not done: it is not
    // known to work with the NVIDIA runtime and vLLM.
    let mut args: Vec<String> = [
        "run",
        "--rm",
        "--pull=never",
        "--name",
        name,
        "--gpus",
        "all",
        "--ipc=host",
        "--security-opt",
        "no-new-privileges",
        "-e",
        "VLLM_NO_USAGE_STATS=1",
        "-e",
        "DO_NOT_TRACK=1",
        "--label",
        &format!("{SCOPE_LABEL}={scope}"),
        "--label",
        &format!("{PID_LABEL}={}", std::process::id()),
        "-p",
    ]
    .map(String::from)
    .to_vec();
    args.push(format!("127.0.0.1:{port}:{port}"));
    args.push("--mount".into());
    args.push(format!(
        "type=bind,source={folder},target=/models/model,readonly"
    ));
    args.extend(["--entrypoint".into(), "vllm".into(), image.to_string()]);
    args.push("serve".into());
    args.push("/models/model".into());
    let mut rest = rest.iter();
    while let Some(arg) = rest.next() {
        args.push(arg.clone());
        // Inside the container the server must listen on all its interfaces.
        if arg == "--host" && rest.next().is_some() {
            args.push("0.0.0.0".into());
        }
    }
    args.push("--port".into());
    args.push(port.to_string());
    Ok(args)
}
