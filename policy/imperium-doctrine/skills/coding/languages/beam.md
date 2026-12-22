# Language guide: Elixir, Erlang and Gleam

Role: shared. Lane: core. Load when: writing or reviewing code for the BEAM virtual machine (Elixir, Erlang or Gleam).

## Paradigm

- Functional with immutable data and processes for state and concurrency: pure functions transform data; GenServers, agents or actors own state; supervision trees own process lifecycles ("let it crash" for unexpected failures, explicit handling for expected ones).
- Gleam adds static types and has no exceptions: use `Result` and custom types throughout.

## Conventions

- Elixir: `snake_case` functions and variables, `PascalCase` modules; pipelines with `|>`; `with` for chained fallible steps; `{:ok, value}` and `{:error, reason}` tuples; functions ending in `!` raise. Format with `mix format`, lint with Credo, type-check with Dialyzer (dialyxir) and `@spec` annotations.
- Erlang: `snake_case` atoms and functions, `CamelCase` variables; OTP behaviours (`gen_server`, `supervisor`); `-spec` for public functions. Build with rebar3, format with erlfmt, lint with Elvis, type-check with Dialyzer.
- Gleam: `snake_case` values and functions, `PascalCase` types; labelled arguments; `use` for callbacks. Format with `gleam format`; the compiler's checks are the linter.
- Pattern match in function heads rather than branching inside bodies.

## Safety

- Atoms are not garbage collected; never convert untrusted strings to atoms (`String.to_atom`, `list_to_atom`); use `String.to_existing_atom` or keep strings.
- Unbounded mailboxes grow until memory runs out; apply back-pressure or bounded queues.
- `binary_to_term` on untrusted data needs the `safe` option, and even then is risky.
- Ecto: use parameterised queries (the query DSL does this); never interpolate into `fragment`.

## Performance

- Prefer ETS tables for read-heavy shared data over a single GenServer that serialises every read, because one process is a bottleneck.
- Prefer passing references or small terms between processes over large terms, because messages are copied (except large binaries, which are reference-counted).
- Prefer iodata (nested lists of binaries) over string concatenation when building output, because sockets and files accept it without copying.
- Prefer `Stream` over `Enum` for large or infinite sequences consumed once; `Enum` for small collections.
- Prefer maps for keyed lookups over keyword lists or proplists beyond a handful of entries.
- Prefer `Task.async_stream` with `max_concurrency` over spawning unbounded tasks.
- Prefer binary pattern matching for parsing over converting to lists.
- Prefer Ecto `preload` or joins over N+1 association loads.

## Workloads

- Phoenix: LiveView with temporary assigns or streams for large lists, PubSub for fan-out, connection pooling sized to the database.
- Pipelines: GenStage or Broadway for back-pressured data processing.
- Numeric: Nx with an accelerated backend (EXLA) rather than plain Elixir loops.

## Tooling

- Elixir: `mix format --check-formatted`, `mix credo --strict`, `mix dialyzer`, `mix test`; Sobelow for Phoenix security
- Erlang: `rebar3 fmt --check` (erlfmt plugin), `rebar3 lint` (Elvis), `rebar3 dialyzer`, `rebar3 eunit` and `rebar3 ct`
- Gleam: `gleam format --check`, `gleam check`, `gleam test`
- Profiling and benchmarks: Benchee, `:eprof`, `:fprof`, `:observer`, recon
