# Language guide: Ada and SPARK

Role: shared. Lane: core. Load when: writing or reviewing Ada or SPARK code.

## Paradigm

- Strongly typed procedural and object-oriented design with packages as modules: distinct types and constrained subtypes for domain values, private types for encapsulation, tagged types only where dispatch is needed; tasks and protected objects for concurrency.

## Conventions

- `Mixed_Case_With_Underscores` identifiers; package specification and body in separate files (GNAT naming: `.ads` and `.adb`).
- Format with gnatformat or gnatpp; enforce rules with GNATcheck; build and manage dependencies with Alire (`alr`) and GPRbuild project files.
- Errors: exceptions for exceptional conditions with handlers at boundaries; contracts (`Pre`, `Post`, `Type_Invariant`) for specification; SPARK for proof of absence of runtime errors where required.
- Use range-constrained subtypes so the compiler and runtime check values.

## Safety

- Suppressing checks (`pragma Suppress`, `-gnatp`) removes range and overflow checks; do it only where SPARK proof or analysis covers the code.
- Unchecked conversions and `Unchecked_Deallocation` bypass safety; isolate and review them.
- Tasking: share data only through protected objects.

## Performance

- Prefer constrained arrays and records with known sizes over heap allocation, because they live on the stack or statically.
- Prefer passing large objects as `in` parameters (passed by reference where the compiler chooses) over copying with access types.
- Prefer protected objects over rendezvous for simple shared state, because they are cheaper.
- Prefer proving checks away with SPARK over suppressing them, keeping safety at no runtime cost.
- Prefer `-O2` with inlining (`-gnatn`) for release builds.

## Workloads

- Embedded and real-time: Ravenscar or Jorvik profiles for analysable tasking; no dynamic allocation after elaboration (`pragma Restrictions (No_Allocators)` where suitable).

## Tooling

- gnatformat or gnatpp check in CI; `gnatcheck` with a rules file
- `gnatprove` for SPARK code
- Tests: AUnit
- Profiling: gprof or perf with GNAT
