# Pattern guide: process ownership

Role: shared. Lane: core. Load when: designing, implementing or reviewing code that starts child processes or pipelines, or that decides which process owns or started another.

Load under the [coding standards loading rule](../SKILL.md#apply-these-rules) when working on process-launching code. Existing project conventions win. Apply [function and class structure](structure.md) alongside, and the [Rust language guide](../languages/rust.md) for Rust.

## Ownership

- Track each child from spawn through final status to release of its resources. Name the code that requests termination and the code that waits afterwards.
- Dropping a child handle neither stops nor reaps the process. Check how the runtime's wrapper behaves before relying on drop.
- A timeout ends the wait, not the process. Stopping one process can leave its descendants running. When the requirement covers a whole process tree, use a process group, a job object (Windows) or a cgroup (Linux).
- Handle errors that occur after spawn. The child is still running, so stop it or wait for it.

## Arguments and environment

- Pass arguments as separate values, never as assembled shell text.
- Keep non-UTF-8 arguments as OS strings. Do not force them through a lossy conversion.
- Choose the executable lookup, working directory and inherited environment on purpose.
- Literal arguments still reach the child's option parser. Use its end-of-options marker where it has one, and never let a value that starts with a dash act as an option.
- Windows batch files and command interpreters apply their own quoting and trust rules. Avoid them unless the requirement needs them, and keep untrusted input away from them.
- Do not widen the child's authority (inherited handles, environment, privileges) without a stated need.
- Keep secrets out of arguments, logs and error messages.

## Streams and status

- Choose inherited, discarded or captured streams for each one. Capturing collects output in memory, so use bounded streaming for potentially large output.
- Drain stdout and stderr at the same time. If one pipe fills while the code waits on the other, both sides block.
- Close every stdin writer you own when input is complete, including one taken out of the child handle. Otherwise the child may wait forever.
- Tell a spawn failure apart from a nonzero exit and from termination by signal. Inspect the status even when the output looks valid.
- For a pipeline, keep the documented rule for the overall outcome, and report which stage failed when that is known.

## Parent chains and identity

- Do not decide who started a process by walking parent process IDs alone. On Windows, a child keeps the parent ID it was created with after the parent exits, and that ID can be reused. The chain can then point at the wrong process or at nothing.
- Prefer positive membership: a job object, a cgroup, or a token or marker recorded at spawn time.
- When a chain is broken or cannot be verified, the answer is Unknown. A broken parent chain never yields User.

## Verification

- To check a change to arguments, pipes, status or termination, test that property with controlled child processes. A simple argument change does not need every interruption case.
- Bound every wait in tests. Kill and reap each spawned test child, even when an assertion fails.
