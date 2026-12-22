# Language guide: Lua

Role: shared. Lane: core. Load when: writing or reviewing Lua or LuaJIT code (embedded scripting, game engines, Neovim, OpenResty).

## Paradigm

- Procedural modules returning tables, with functional helpers; metatable-based objects only for state with behaviour.

## Conventions

- `local` for every variable and function; modules return a table and never set globals.
- Format with StyLua; lint with luacheck or selene (declare the host's globals in the config).
- Naming: `snake_case` functions and variables (or the host project's convention), `PascalCase` for class-like tables.
- Errors: `error()` with a table or message and `pcall`/`xpcall` at boundaries; return `nil, err` for expected failures.
- Indices start at 1; the length operator `#` is unreliable on tables with holes.

## Safety

- Accidental globals from missing `local` leak across modules; lint for them.
- Never `load` or `loadstring` untrusted code without a restricted environment.
- `nil` in arrays truncates them; use a sentinel or explicit length.

## Performance

- Prefer caching globals and module functions in locals in hot code (`local insert = table.insert`), because local access is a register read and globals are table lookups.
- Prefer `table.concat` over repeated `..` in loops, because each concatenation creates a new string.
- Prefer `t[#t + 1] = v` over `table.insert(t, v)` in hot loops.
- Prefer reusing tables over creating new ones per iteration, because garbage collection pauses hurt frame times.
- Prefer numeric `for` loops over `ipairs` in LuaJIT hot paths, and avoid functions the LuaJIT compiler cannot trace (consult its "not yet implemented" list).
- Prefer LuaJIT FFI structs and arrays for large numeric data in LuaJIT.

## Workloads

- Games: avoid per-frame allocation and closures; tune or step the garbage collector (`collectgarbage("step")`) between frames.
- OpenResty: use cosockets and shared dictionaries; never block the worker.

## Tooling

- `stylua --check .`
- `luacheck .` or `selene .`
- Tests: busted
- Profiling: LuaJIT `-jp` profiler or the host's profiler
