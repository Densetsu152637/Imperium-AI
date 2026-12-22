# Language guide: Fortran

Role: shared. Lane: core. Load when: writing or reviewing Fortran code.

## Paradigm

- Data-oriented array programming: modules of pure and elemental procedures operating on whole arrays; derived types for data; no `COMMON` blocks or implicit typing in new code.

## Conventions

- Modern free-form Fortran (2008 or 2018): `implicit none` in every program unit, procedures in modules (explicit interfaces), `intent(in)`, `intent(out)` or `intent(inout)` on every dummy argument.
- Naming: lower-case `snake_case`; kinds from `iso_fortran_env` (`real64`, `int32`) rather than `real*8` or `double precision`.
- Format with fprettify; lint with Fortitude or compiler warnings; build with fpm (Fortran Package Manager) or CMake.
- Errors: `stat=` and `iostat=` arguments with `errmsg=` checked on allocation and I/O; return status codes from library procedures.
- `pure` and `elemental` procedures where there are no side effects.

## Safety

- Array bounds are unchecked by default; test with bounds checking enabled (`-fcheck=all` in gfortran, `-check all` in Intel compilers).
- Argument aliasing between dummy arguments that are modified is not allowed and is undefined behaviour.
- Uninitialised variables and `save` semantics on initialised locals (`integer :: n = 0` implies `save`) cause surprises.

## Performance

- Prefer column-major access (inner loop over the first index), because arrays are stored column-major.
- Prefer contiguous arrays (`contiguous` attribute) and avoid non-contiguous array sections passed to procedures, because the compiler may create temporary copies.
- Prefer whole-array operations and intrinsic functions (`matmul`, `dot_product`, `sum`) or BLAS and LAPACK over hand-written loops for linear algebra.
- Prefer `do concurrent` or OpenMP for parallel loops over manual threading; MPI or coarrays for distributed memory.
- Prefer allocating work arrays once outside hot loops.
- Prefer `-O2` or `-O3` with `-march=native` for known hardware; check vectorisation reports.

## Workloads

- HPC: profile before parallelising; balance load across MPI ranks; overlap communication with computation.
- Legacy modernisation: wrap old code in modules with explicit interfaces before refactoring; test numerics against reference outputs with tolerances.

## Tooling

- fprettify check in CI; Fortitude or compiler warnings (`-Wall -Wextra` in gfortran) as errors
- `fpm test` (test-drive, pFUnit or the project's framework)
- Debug builds with `-g -fcheck=all -fbacktrace` (gfortran)
- Profiling: gprof, perf, Intel VTune, or vendor HPC tools
