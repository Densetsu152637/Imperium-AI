# Language guide: MATLAB and Octave

Role: shared. Lane: core. Load when: writing or reviewing MATLAB or GNU Octave code.

## Paradigm

- Vectorised array programming: functions over whole matrices, small function files, no hidden global state; classes (`classdef`) for stateful components only.

## Conventions

- One function per file named after it; `lowerCamelCase` or the project's convention; descriptive variable names instead of single letters outside math kernels.
- MATLAB: Code Analyzer (`checkcode`) clean; `arguments` blocks for input validation (R2019b+). Octave: keep to the shared syntax when code must run in both (avoid MATLAB-only features or guard them).
- MISS_HIT (`mh_style`, `mh_lint`, `mh_metric`) provides style checks and lint for both MATLAB and Octave code.
- Errors: `error` with message identifiers (`error('pkg:fn:badInput', ...)`), `try`/`catch` at boundaries.

## Safety

- Avoid `eval`, `evalin` and `assignin`; they hide data flow and are slow.
- Shadowing built-ins with variable names (`sum`, `i`, `j`) breaks later calls.
- Floating point comparisons need tolerances.

## Performance

- Prefer vectorised operations and implicit expansion over element loops, measured; the MATLAB JIT has narrowed the gap for simple loops.
- Prefer preallocating arrays (`zeros(n, m)`) over growing them inside loops, which is quadratic.
- Prefer column-wise access in loops, because arrays are column-major.
- Prefer logical indexing over `find` when only a mask is needed.
- Prefer built-in functions (`sum`, `cumsum`, `accumarray`, `histcounts`) over hand-written loops.
- Prefer `parfor` (Parallel Computing Toolbox) for independent, coarse-grained iterations, and `gpuArray` for large numeric arrays where available.
- Prefer `string` arrays and `strjoin` over repeated `char` concatenation.

## Workloads

- Signal and image processing: toolbox functions, `single` precision where accuracy allows.
- Large data: `datastore` and tall arrays (MATLAB), or chunked reading with `fread` and `textscan`.

## Tooling

- MATLAB: `checkcode`, `runtests` with `matlab.unittest`, the Profiler (`profile on`/`profile viewer`)
- Octave: `test` blocks (`%!test`) run with `test`, and the built-in `profile`
- MISS_HIT in CI for style and lint
