# Language guides

Role: shared. Lane: core. Load when: writing or reviewing code in a language; load only that language's guide. A React file (`.jsx` or `.tsx`, or a React component or hook in `.js` or `.ts`) loads both react.md and typescript-javascript.md; plain `.js` or `.ts` loads only typescript-javascript.md.

Load under the [coding standards loading rule](${CLAUDE_PLUGIN_ROOT}/skills/coding/SKILL.md#apply-these-rules). Each guide applies a language's mainstream community conventions. Project configuration (formatter settings, lint rule sets, style guides, toolchain versions) wins over a guide; a surrounding file's style is not a project convention. The [language defaults](${CLAUDE_PLUGIN_ROOT}/skills/coding/conventions.md#language-defaults) table stays the paradigm summary, and each guide's Paradigm section agrees with it.

## Template

Every guide has the same six sections, kept short and checkable (a guide may add subsections, such as SQL dialect notes):

1. **Paradigm**: the default paradigm and how to apply it in that language.
2. **Conventions**: naming, layout, formatter and linter with recommended rule sets, error handling, modules and packages, typing.
3. **Safety**: pitfalls that cause defects or vulnerabilities.
4. **Performance**: optimisations a reviewer looks for, each as "prefer X over Y because Z".
5. **Workloads**: recipes for common workloads with their typical wins.
6. **Tooling**: commands to enforce the guide in CI.

## Using a guide

- Writing: follow Paradigm and Conventions for new code, check Safety before finishing, and use Performance and Workloads where the code is on a hot path or handles large inputs.
- Reviewing: check new or changed code against Paradigm, Conventions and Safety, and look for missed Performance and Workloads items. Rank and route performance findings with the [performance review guide](${CLAUDE_PLUGIN_ROOT}/skills/coding/performance.md#review-findings). Safety violations and paradigm deviations in new code are defects; style already enforced by the project's formatter or linter is not reported; other convention points are improvements.
- Tooling: run the project's configured tools; where a project has none, the Tooling section names the usual set. Flags and rule names are given only where they are stable; check the tool's documentation for the installed version.
- Mixed code (for example SQL inside Python, or shaders inside a C++ engine) uses each language's guide for its part.

## Index

| Language | Guide |
| -------- | ----- |
| Python | [python.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/python.md) |
| TypeScript, JavaScript | [typescript-javascript.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/typescript-javascript.md) |
| React (JSX, TSX) | [react.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/react.md), loaded with typescript-javascript.md |
| Rust | [rust.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/rust.md) |
| Go | [go.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/go.md) |
| C | [c.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/c.md) |
| C++ | [cpp.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/cpp.md) |
| C# | [csharp.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/csharp.md) |
| Java | [java.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/java.md) |
| Kotlin | [kotlin.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/kotlin.md) |
| Swift | [swift.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/swift.md) |
| Objective-C | [objective-c.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/objective-c.md) |
| Dart, Flutter | [dart.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/dart.md) |
| SQL (all dialects) | [sql.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/sql.md) |
| Ruby, Rails | [ruby.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/ruby.md) |
| PHP | [php.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/php.md) |
| Perl | [perl.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/perl.md) |
| Lua, LuaJIT | [lua.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/lua.md) |
| R | [r.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/r.md) |
| Julia | [julia.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/julia.md) |
| MATLAB, Octave | [matlab-octave.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/matlab-octave.md) |
| Scala | [scala.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/scala.md) |
| Haskell | [haskell.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/haskell.md) |
| OCaml, ReasonML | [ocaml.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/ocaml.md) |
| F# | [fsharp.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/fsharp.md) |
| Elixir, Erlang, Gleam | [beam.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/beam.md) |
| Clojure, ClojureScript | [clojure.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/clojure.md) |
| Common Lisp, Scheme, Racket | [lisp-family.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/lisp-family.md) |
| Zig | [zig.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/zig.md) |
| Nim | [nim.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/nim.md) |
| D | [d.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/d.md) |
| Fortran | [fortran.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/fortran.md) |
| COBOL | [cobol.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/cobol.md) |
| Ada, SPARK | [ada.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/ada.md) |
| Visual Basic .NET | [vbnet.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/vbnet.md) |
| Groovy, Gradle Groovy DSL, Jenkins pipelines | [groovy.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/groovy.md) |
| Elm | [elm.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/elm.md) |
| Crystal | [crystal.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/crystal.md) |
| Solidity | [solidity.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/solidity.md) |
| Bash, POSIX sh, zsh | [shell.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/shell.md) |
| PowerShell | [powershell.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/powershell.md) |
| HTML | [html.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/html.md) |
| CSS, SCSS, Sass | [css.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/css.md) |
| WebAssembly | [webassembly.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/webassembly.md) |
| GLSL, HLSL, WGSL, Metal Shading Language | [shaders.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/shaders.md) |
| CUDA, HIP, OpenCL | [gpu-compute.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/gpu-compute.md) |
| Verilog, SystemVerilog, VHDL | [hdl.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/hdl.md) |
| Assembly (x86-64, ARM64) | [assembly.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/assembly.md) |
| Prolog | [prolog.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/prolog.md) |
| Terraform, OpenTofu (HCL) | [terraform.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/terraform.md) |
| Nix | [nix.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/nix.md) |
| Make, CMake | [build-systems.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/build-systems.md) |
| YAML, JSON, TOML | [config-formats.md](${CLAUDE_PLUGIN_ROOT}/skills/coding/languages/config-formats.md) |

For a language with no guide, apply the Template using its official style guide, formatter and linter, and keep its paradigm consistent with the closest row of the [language defaults](${CLAUDE_PLUGIN_ROOT}/skills/coding/conventions.md#language-defaults).
