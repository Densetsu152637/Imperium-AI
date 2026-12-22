# Language guide: Perl

Role: shared. Lane: core. Load when: writing or reviewing Perl code.

## Paradigm

- Procedural with modules, plus object-oriented code with Moose or Moo (or the core `class` feature in Perl 5.38+) for domain objects; functional list processing with `map`, `grep` and `List::Util`.

## Conventions

- `use strict; use warnings;` in every file (or `use v5.36;`, which enables both); lexical variables with `my`.
- Format with Perl::Tidy; lint with Perl::Critic at an agreed severity.
- Naming: `snake_case` subroutines and variables, `CamelCase` package names; one package per file under `lib/`.
- Errors: `die` with exception objects (Throwable, Exception::Class) or messages ending in a newline; catch with `try`/`catch` (feature in 5.34+) or Try::Tiny; check every system call result (`open ... or die`); `autodie` where suitable.
- Three-argument `open` with lexical filehandles.

## Safety

- Use taint mode (`-T`) for scripts processing untrusted input, and DBI placeholders for SQL.
- Never use string `eval` or two-argument `open` on input; use the list form of `system` and `exec` to avoid the shell.
- Context bugs: a list in scalar context yields its count; be explicit with `scalar`.

## Performance

- Prefer hashes over linear `grep` for repeated membership checks.
- Prefer precompiled regexes (`qr//`) reused in loops, and anchored patterns where possible.
- Prefer `while (my $line = <$fh>)` streaming over slurping large files into arrays.
- Prefer `join` over repeated concatenation in loops, and `tr///` over regexes for character counting and mapping.
- Prefer `List::Util` functions (implemented in C) over hand-written reductions.

## Workloads

- Text processing: stream line by line, use `split` with limits, compile patterns once.
- Web: PSGI or Plack with a persistent server rather than CGI.

## Tooling

- `perltidy` with a checked-in `.perltidyrc`
- `perlcritic`
- Tests: `prove -lr t/` with Test::More or Test2
- Profiling: Devel::NYTProf
