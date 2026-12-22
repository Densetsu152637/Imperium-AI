# Language guide: Objective-C

Role: shared. Lane: core. Load when: writing or reviewing Objective-C or Objective-C++ code.

## Paradigm

- Object-oriented with Cocoa conventions (delegation, target-action, key-value observing); keep data transformation in small pure functions or immutable value classes; plain C for hot numeric code.
- New Apple-platform code usually belongs in Swift when the project allows; keep Objective-C interfaces Swift-friendly.

## Conventions

- Follow Apple's Coding Guidelines for Cocoa: class prefixes (three letters for new code), descriptive method names with labelled arguments, `camelCase` methods, `initWith...` initialisers.
- Format with clang-format (project style); analyse with the Clang Static Analyzer (Xcode Analyze) and enable warnings such as `-Wall` and `-Wextra` with warnings as errors.
- ARC for memory management; `nullable`/`nonnull` annotations with `NS_ASSUME_NONNULL_BEGIN`/`END`; lightweight generics (`NSArray<NSString *> *`); `NS_ENUM` and `NS_OPTIONS`.
- Errors: `NSError **` out-parameters with a `BOOL` or `nil` return for recoverable failures; exceptions only for programmer errors.
- Properties: `copy` for `NSString`, blocks and value-like classes with mutable subclasses; `weak` for delegates.

## Safety

- Retain cycles through blocks: capture `__weak` self and re-strengthen inside.
- Messaging `nil` returns zero silently and hides bugs; assert required objects.
- Format strings: never pass untrusted strings as the format argument of `NSLog` or `stringWithFormat:`.
- Check `respondsToSelector:` before calling optional protocol methods.

## Performance

- Prefer `@autoreleasepool` blocks inside loops that create many temporary objects, because memory otherwise peaks until the loop ends.
- Prefer C arrays or structs for large numeric data over `NSArray` of `NSNumber`, because boxing and message sends dominate.
- Prefer `NSMutableString` or `componentsJoinedByString:` over repeated `stringByAppendingString:`.
- Prefer caching method implementations (`IMP`) only in measured hot loops, because dynamic dispatch costs a lookup per message.
- Prefer fast enumeration (`for ... in`) or block enumeration over index loops with `objectAtIndex:`.
- Prefer `dispatch_async` to background queues for heavy work and return to the main queue for UI.

## Workloads

- UI: reuse table and collection cells; decode images off the main thread.
- Interop: expose clean Swift-facing headers with nullability and generics so Swift callers avoid force-unwrapping.

## Tooling

- `clang-format --dry-run --Werror`
- `xcodebuild analyze` (Clang Static Analyzer)
- Tests: XCTest via `xcodebuild test`
- Profiling: Instruments (Time Profiler, Allocations, Leaks)
