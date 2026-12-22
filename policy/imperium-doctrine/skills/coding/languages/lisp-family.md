# Language guide: Common Lisp, Scheme and Racket

Role: shared. Lane: core. Load when: writing or reviewing Common Lisp, Scheme (R7RS, Chez, Guile, Chicken) or Racket code.

## Paradigm

- Functional with pure functions over lists, vectors and structures; macros only where a function cannot do the job; CLOS (Common Lisp) or Racket classes for stateful components.

## Conventions

- `kebab-case` names; predicates ending in `-p` (Common Lisp) or `?` (Scheme, Racket); `*earmuffs*` for Common Lisp special variables, `+plus+` for constants.
- Standard indentation as produced by Emacs (SLIME or Sly) or DrRacket; Racket also has `raco fmt` (the fmt package).
- Common Lisp: ASDF systems, Quicklisp or Qlot dependencies, one package per module; signal conditions with `error` and handle with `handler-case`; restarts for recoverable protocols.
- Scheme: R7RS libraries (`define-library`); `guard` and `raise` for errors.
- Racket: `#lang racket/base` for smaller dependencies, contracts at module boundaries, Typed Racket where static types are wanted.

## Safety

- Unhygienic Common Lisp macros capture variables; use `gensym` or a once-only helper.
- `read` on untrusted input can evaluate code via `#.` in Common Lisp; bind `*read-eval*` to `nil`.
- Mutating quoted literal data is undefined behaviour.

## Performance

- Prefer tail recursion or named `let` loops in Scheme and Racket, because tail calls are guaranteed there; prefer `loop` or `do` in Common Lisp, where tail-call elimination is implementation-dependent.
- Prefer vectors and hash tables over association lists for large or indexed data.
- Prefer type declarations with `(declare (optimize (speed 3)))` in measured Common Lisp hot spots (SBCL reports missed optimisations), keeping `safety` above 0 unless proven.
- Prefer specialised arrays (`simple-array double-float`) and fixnum or flonum operations (Racket `racket/flonum`, `racket/fixnum`) for numeric code.
- Prefer `defstruct` over CLOS objects for hot field access in Common Lisp.
- Prefer string ports or `with-output-to-string` over repeated string appends.
- Prefer `for/vector` with `#:length` and `for/fold` in Racket over building lists then converting.

## Workloads

- Compilers and DSLs: macros for syntax, pattern matching (`match`, Trivia), hash tables for symbol tables.
- Numeric: SBCL with declarations, or Chez Scheme for fast native code.

## Tooling

- Common Lisp: compile with all warnings visible and treat style warnings seriously; tests with FiveAM or Parachute; profile with `sb-sprof`
- Racket: `raco make`, `raco test`, `raco fmt`; profile with the `profile` library
- Scheme: the implementation's test SRFI (SRFI 64) and profiler
