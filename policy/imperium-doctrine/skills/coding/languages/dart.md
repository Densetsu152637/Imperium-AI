# Language guide: Dart

Role: shared. Lane: core. Load when: writing or reviewing Dart or Flutter code.

## Paradigm

- Object-oriented with functional, immutable data: immutable classes (`final` fields, `const` constructors), sealed classes with exhaustive `switch` (Dart 3), records and pattern matching for small results.
- Flutter: composition of small widgets; state in a dedicated state-management layer (the project's choice of Provider, Riverpod, Bloc or similar).

## Conventions

- Follow Effective Dart: `lowerCamelCase` members, `UpperCamelCase` types, `lowercase_with_underscores` files and packages.
- Format with `dart format`; lint with `dart analyze` using `package:lints/recommended.yaml` (or `package:flutter_lints/flutter.yaml` in Flutter apps); enable strict analysis modes (`strict-casts`, `strict-inference`, `strict-raw-types`) where the project allows.
- Sound null safety: avoid `!` without a proven invariant; prefer `late` only with guaranteed initialisation.
- Errors: throw `Exception` subclasses for recoverable failures and `Error` for programmer errors; never catch `Error` broadly; await every `Future` (the `unawaited_futures` lint).
- Packages: `lib/src/` for private implementation with exports from `lib/`.

## Safety

- Unawaited futures lose errors; use `unawaited` only deliberately.
- Using `BuildContext` after an `await` in a widget that may be disposed: check `mounted` first.
- Dispose controllers, streams and subscriptions in `dispose`.

## Performance

- Prefer `const` constructors for widgets and values, because Flutter skips rebuilding identical `const` subtrees.
- Prefer `ListView.builder` and other lazy builders over building all children for long lists.
- Prefer splitting large `build` methods into smaller widgets so state changes rebuild less.
- Prefer `Isolate.run` (or `compute`) for heavy parsing and computation, because the UI isolate must stay responsive.
- Prefer `StringBuffer` over repeated string concatenation.
- Prefer typed data lists (`Float64List`, `Uint8List`) for large numeric or byte data.
- Prefer avoiding `saveLayer`-triggering effects (`Opacity` on large subtrees, clips) in animations; use `AnimatedOpacity` or `FadeTransition`.

## Workloads

- Flutter apps: profile in profile mode, not debug; cache images with appropriate sizes (`cacheWidth`); keep frame build and raster times under budget.
- Server or CLI Dart: ahead-of-time compile with `dart compile exe` for fast startup.

## Tooling

- `dart format --output=none --set-exit-if-changed .`
- `dart analyze --fatal-infos` (or `flutter analyze`)
- `dart test` or `flutter test`
- Profiling: Flutter DevTools (performance, CPU and memory views)
