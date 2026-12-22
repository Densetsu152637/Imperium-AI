# Language guide: R

Role: shared. Lane: core. Load when: writing or reviewing R code.

## Paradigm

- Functional and vectorised: pure functions over vectors and data frames, pipelines (`|>` or `%>%`), no global state mutation; S3 classes for simple dispatch, R6 or S7 only for genuine state.

## Conventions

- Follow the tidyverse style guide: `snake_case` names, `<-` for assignment, spaces around operators.
- Format with styler; lint with lintr.
- Errors: `stop()` with informative messages or condition classes (`rlang::abort`); `tryCatch` at boundaries; `stopifnot` or checkmate for argument checks.
- Packages: functions in `R/`, documentation with roxygen2, dependencies in `DESCRIPTION`, environments pinned with renv.

## Safety

- `T` and `F` can be reassigned; write `TRUE` and `FALSE`.
- `sapply` returns inconsistent types; use `vapply` with a template or purrr's typed maps.
- `1:length(x)` misbehaves on empty vectors; use `seq_along(x)`.
- Factors convert silently; set `stringsAsFactors` explicitly in older code.

## Performance

- Prefer vectorised operations over `for` loops on elements, because the loop body runs in the interpreter.
- Prefer preallocating results (`vector("list", n)`, `numeric(n)`) over growing with `c()` or `rbind` in loops, which is quadratic.
- Prefer data.table, dplyr with a database or Arrow backend, or DuckDB for large data over base data frame loops.
- Prefer matrices over data frames for homogeneous numeric work.
- Prefer `vapply` and `lapply` over `sapply` for type stability, and Rcpp for hot loops that do not vectorise.
- Prefer reading only needed columns (`data.table::fread(select = )`, `arrow::open_dataset`) over full loads.

## Workloads

- Data analysis: arrow or duckdb for larger-than-memory data, Parquet storage, grouped operations in data.table.
- Parallel: future and furrr, or `parallel::mclapply` on Unix, for independent iterations.

## Tooling

- `styler::style_dir()` check, `lintr::lint_package()`
- Tests: testthat; `R CMD check` for packages
- Profiling: profvis, `Rprof`; benchmarks with bench
