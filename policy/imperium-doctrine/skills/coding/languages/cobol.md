# Language guide: COBOL

Role: shared. Lane: core. Load when: writing or reviewing COBOL code.

## Paradigm

- Structured procedural record processing: clear divisions, paragraphs and sections invoked with `PERFORM`, data described in the `DATA DIVISION` with copybooks shared across programs.

## Conventions

- Follow the shop's standard (fixed or free format); meaningful hyphenated names with prefixes by level or usage (`WS-` working storage, `LS-` linkage); copybooks for shared record layouts.
- No `GO TO` except `GO TO` an exit paragraph where the standard allows; use `PERFORM ... UNTIL`, `EVALUATE` and scope terminators (`END-IF`, `END-PERFORM`).
- Errors: check `FILE STATUS` after every file operation and `SQLCODE` or `SQLSTATE` after every embedded SQL statement; handle `ON SIZE ERROR` for arithmetic that may overflow.
- One program, one responsibility; called subprograms with a documented `LINKAGE SECTION`.

## Safety

- Moves between fields of different sizes truncate silently; check `PIC` sizes on every `MOVE` and `COMPUTE`.
- Uninitialised working storage contains garbage; `INITIALIZE` records before use.
- Subscript out of range is unchecked unless the compiler option (for example `SSRANGE` in IBM Enterprise COBOL) is enabled; enable it in test builds.

## Performance

- Prefer `COMP` (binary) fields for subscripts, counters and indexes, and `COMP-3` (packed decimal) for decimal arithmetic, over `DISPLAY` numeric fields, because display arithmetic needs conversion.
- Prefer `INDEXED BY` with `SEARCH ALL` (binary search) on sorted tables over sequential `SEARCH` for large tables.
- Prefer larger block sizes for sequential files and fewer, larger I/O operations.
- Prefer the `SORT` verb or the system sort utility over hand-written sorting.
- Prefer set-based embedded SQL with indexed predicates and multi-row fetch over row-by-row cursors with per-row logic.
- Prefer compiling with optimisation (for example `OPT` in IBM Enterprise COBOL) for production.

## Workloads

- Batch: checkpoint and restart for long jobs; process sorted input with control breaks in one pass.
- Online (CICS): keep transactions short, avoid holding locks across terminal interactions.

## Tooling

- Compiler warnings: GnuCOBOL `cobc -Wall`, or the vendor compiler's listing diagnostics
- Unit tests: cobol-check (Open Mainframe Project) or the vendor's unit test framework
- Profiling: the platform's performance tools (for example IBM Application Performance Analyzer)
