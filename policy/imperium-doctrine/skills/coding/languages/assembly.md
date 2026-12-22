# Language guide: assembly (x86-64 and ARM64)

Role: shared. Lane: core. Load when: writing or reviewing assembly code or inline assembly.

## Paradigm

- Procedural and data-oriented: small leaf routines for measured hot spots or hardware access, called from a higher-level language. Prefer compiler intrinsics over hand-written assembly unless the intrinsic form cannot express the need.

## Conventions

- Follow the platform ABI exactly: System V AMD64 (Linux, macOS) or Microsoft x64 (Windows) for x86-64; AAPCS64 for ARM64. Preserve callee-saved registers, keep the stack 16-byte aligned at calls, and reserve the 32-byte shadow space on Windows x64.
- One syntax per project: Intel or AT&T for x86-64 (GAS `.intel_syntax noprefix` for Intel syntax), with the assembler named (NASM, GAS, MASM, or the LLVM integrated assembler).
- Comment each routine with its inputs, outputs, clobbered registers and preconditions; add call-frame information (CFI) directives so debuggers and unwinders work.

## Safety

- Clobbering a callee-saved register or misaligning the stack causes failures far from the bug.
- Inline assembly must declare all outputs, inputs and clobbers (including `"memory"` and flags) accurately, or the compiler miscompiles surrounding code.
- Constant-time code for cryptography must avoid secret-dependent branches and memory addresses.

## Performance

- Prefer measuring the compiler's output first (Compiler Explorer, `objdump -d`), because modern compilers often match hand-written code.
- Prefer SIMD (SSE, AVX2, AVX-512 on x86-64; NEON or SVE on ARM64) for data-parallel loops, with a scalar tail.
- Prefer branch-free forms (`cmov`, `setcc`, `csel`) for unpredictable branches, and predictable branches otherwise.
- Prefer zeroing idioms (`xor eax, eax`) and full-width writes over partial register writes, because partial writes create false dependencies on some cores; 32-bit writes zero the upper half on x86-64.
- Prefer aligned, sequential memory access and avoid store-to-load forwarding stalls (loads that partially overlap recent stores).
- Prefer `ldp`/`stp` pair loads and stores on ARM64 for adjacent data.
- Prefer static analysis of throughput (llvm-mca, uiCA) together with real measurements, because the analysers model but do not run the code.

## Workloads

- Codecs and cryptography: runtime CPU feature detection with dispatch to SIMD variants; constant-time implementations for secrets.
- Bootloaders and embedded: minimal startup code, then a higher-level language.

## Tooling

- Assemblers' warnings enabled; tests through the calling language's test suite
- Analysis: llvm-mca, uiCA, `perf stat` and `perf record`, vendor tools (Intel VTune, Arm tools)
