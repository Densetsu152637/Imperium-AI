# Language guide: Make and CMake

Role: shared. Lane: core. Load when: writing or reviewing Makefiles or CMake build scripts.

## Paradigm

- Declarative dependency graphs: targets with explicit inputs and outputs; the build tool decides order and parallelism.

## Conventions

- Make: mark non-file targets `.PHONY`; set `.DELETE_ON_ERROR`; use `:=` for values computed once and `=` only where deferred expansion is needed; call sub-makes with `$(MAKE)`; generate header dependencies with `-MMD -MP`; recipes indented with tabs.
- CMake: modern target-based style. Use `target_link_libraries`, `target_include_directories`, `target_compile_options` and `target_compile_features` with `PRIVATE`, `PUBLIC` or `INTERFACE`, instead of global `include_directories`, `add_definitions` or edits to `CMAKE_CXX_FLAGS`.
- CMake: `cmake_minimum_required` first, out-of-source builds, `CMakePresets.json` for shared configurations, `find_package` in config mode, and `FetchContent` or a package manager (vcpkg, Conan) for dependencies.
- Format CMake with gersemi or cmake-format (cmakelang), and lint with cmake-lint where used.

## Safety

- Make: unquoted variables with spaces break recipes; recipes run each line in a new shell unless `.ONESHELL` is set.
- CMake: `file(GLOB)` misses new files until reconfiguration unless `CONFIGURE_DEPENDS` is used; listing sources explicitly is clearer.
- Never download unpinned dependencies at build time; pin versions and hashes.

## Performance

- Prefer complete and accurate dependency declarations, because they allow safe parallel builds (`make -j`, Ninja) and correct incremental rebuilds.
- Prefer the Ninja generator for CMake builds, because it schedules and checks changes faster than Makefiles.
- Prefer a compiler cache (ccache or sccache through `CMAKE_<LANG>_COMPILER_LAUNCHER`) in CI and development.
- Prefer precompiled headers (`target_precompile_headers`) or unity builds (`CMAKE_UNITY_BUILD`) for large C++ targets, measured.
- Prefer avoiding recursive Make across directories for large projects, because it hides cross-directory dependencies and serialises work.
- Prefer measuring with the compiler's time trace (`-ftime-trace` in Clang) or Ninja's log before restructuring.

## Workloads

- C and C++ projects: separate targets for libraries and executables, link-time optimisation through `CMAKE_INTERPROCEDURAL_OPTIMIZATION` for release builds.
- Polyglot task runners: a small Makefile of `.PHONY` targets delegating to language tools, or a dedicated runner the project already uses.

## Tooling

- `make -n` (dry run) and `make --warn-undefined-variables` for debugging Makefiles
- `cmake --preset <name>` and `cmake --build --preset <name>` in CI
- Formatting and linting with gersemi, or cmake-format and cmake-lint
