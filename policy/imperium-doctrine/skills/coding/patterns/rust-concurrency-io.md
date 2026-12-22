# Pattern guide: concurrency and I/O

Role: shared. Lane: core. Load when: designing, implementing or reviewing the structure of non-trivial code.

Load under the [coding standards loading rule](../SKILL.md#apply-these-rules) when code runs work in parallel, passes data between stages, or moves bytes through files, pipes or sockets. Existing project conventions win. Pair with [function and class structure](structure.md). Examples use Rust terms (channels, tasks), but the rules hold in any language.

## Use when / avoid when

Use when:

- Work is split across threads, tasks or processes that hand data to each other.
- A stream of input is read, transformed and written out, with a size that is not known in advance.
- Output must match input in content, order or byte layout.

Avoid when:

- One sequential pass over a small, bounded input. Plain code is clearer.

## Bounded queues

- Give every queue or channel between stages a fixed capacity. Pick it from a memory budget, not from "large enough".
- Decide what happens when the queue is full: block the producer, reject with a clear error, or drop and count. Never grow without limit.
- Signal completion by closing the channel. Consumers drain what is left, then stop.

## Cancellation

- Check a cancellation signal at each await point, loop iteration or blocking call, so a stop request takes effect promptly.
- Cancel from the top down. A parent waits for its children to finish cleanup before it reports its own result.
- A cancelled operation reports cancelled. It never reports success, and it does not leave output that looks complete.
- Cleanup of files, locks, temporary data and child processes runs on the cancel path too.

## Ordering

- Decide which order matters before writing the stage. Results that must match input order carry a sequence number or go through an ordered collector.
- Never rely on arrival order from parallel workers.
- A reorder buffer needs a bound. When it is full, apply back-pressure instead of waiting forever for a late item.
- State the ordering guarantee in the interface documentation.

## Bounded buffering

- Read and write in fixed-size chunks. Peak memory must not depend on the size of the input.
- A streaming parser keeps a bounded window. A record longer than the limit is an error, not a reason to allocate more.
- Set limits on line length, header size and total bytes. Fail closed when a limit is reached.

## Byte fidelity

- Keep data as bytes until a step truly needs text. Do not decode and re-encode data that only passes through.
- Do not assume UTF-8 for paths, environment values or process output. Use the platform's lossless path and string APIs. Where a lossy conversion is unavoidable, say so in the code and in the output.
- Handle short reads and short writes. Loop until the full count is done or an error is returned.
- Preserve line endings and trailing bytes when copying content. Compare checksums when the content must match exactly.

## Review questions

- What is the capacity of each queue, and what happens when it fills?
- Does every stage stop on cancellation, and does cleanup still run?
- Which order does the output promise, and how is it enforced?
- Does peak memory stay flat as the input grows?
- Could any step silently change bytes, line endings or path contents?
