//! The order of the confined launch (`spawn_confined`): the process is created suspended,
//! restricted, put in every job and only then resumed, read from the launch trace.

use imperium_ipc::confine::{Job, JobLimits, SpawnSpec, spawn_confined, take_spawn_trace};

use super::{fixture, minimal_env};

/// Starts the probe directly in `jobs` and returns the launch trace and whether it started.
fn launch_trace(jobs: &[&Job]) -> (Vec<&'static str>, bool) {
    let fixture = fixture();
    let _ = take_spawn_trace();
    let started = spawn_confined(&SpawnSpec {
        container: &fixture.container,
        program: &fixture.probe,
        args: &["worker".into()],
        env: &minimal_env(),
        cwd: &fixture.root,
        jobs,
        stdio: [None, None, None],
        inherit: &[],
    });
    let trace = take_spawn_trace();
    let ok = match started {
        Ok(child) => {
            child.terminate(1).unwrap();
            true
        }
        Err(_) => false,
    };
    (trace, ok)
}

#[test]
fn confine_a_process_is_created_suspended_restricted_and_in_every_job_before_it_resumes() {
    let server = Job::create(JobLimits::default()).unwrap();
    let worker = Job::create(JobLimits {
        nested: true,
        ..JobLimits::default()
    })
    .unwrap();
    let (trace, ok) = launch_trace(&[&server, &worker]);
    assert!(ok);
    assert_eq!(
        trace,
        [
            "create_suspended",
            "restrict_default_dacl",
            "assign_job",
            "resume"
        ]
    );
}

#[test]
fn confine_a_process_whose_job_assignment_fails_is_terminated_and_never_resumed() {
    // Both jobs carry UI restrictions (`nested` is false), and Windows refuses to nest a job with
    // UI restrictions in another that has them, so the assignment to the second fails.
    assert!(!JobLimits::default().nested);
    let first = Job::create(JobLimits::default()).unwrap();
    let second = Job::create(JobLimits::default()).unwrap();
    let (trace, ok) = launch_trace(&[&first, &second]);
    assert!(!ok);
    assert_eq!(
        trace,
        [
            "create_suspended",
            "restrict_default_dacl",
            "assign_job",
            "terminate"
        ]
    );
}
