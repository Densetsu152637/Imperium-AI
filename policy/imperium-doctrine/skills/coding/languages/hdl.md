# Language guide: Verilog, SystemVerilog and VHDL

Role: shared. Lane: core. Load when: writing or reviewing hardware description code or its testbenches.

## Paradigm

- Synchronous register-transfer design: clocked processes hold state, combinational logic computes next state, modules connect through explicit ports. Synthesisable code and testbench code follow different rules; keep them separate.

## Conventions

- SystemVerilog: `logic` over `reg`/`wire`, `always_ff` for sequential logic with non-blocking assignments (`<=`), `always_comb` for combinational logic with blocking assignments (`=`), `` `default_nettype none `` at the top of files, named port connections, `typedef enum` for state machines.
- VHDL: `numeric_std` (never `std_logic_arith` or `std_logic_unsigned`), `rising_edge(clk)`, records for grouped signals, one entity per file.
- One clock domain per module where possible; a documented reset strategy (synchronous or asynchronous, active level) used consistently.
- Lint and format: Verible (`verible-verilog-lint`, `verible-verilog-format`) or Verilator lint for SystemVerilog; VSG (VHDL Style Guide) for VHDL.

## Safety

- Incomplete assignments in combinational logic infer latches; assign every output in every branch (default assignments at the top).
- Clock domain crossings need synchronisers (two-flop for single bits, handshakes or asynchronous FIFOs for buses); never sample an asynchronous signal directly.
- Simulation-only constructs (`#` delays, `initial` in ASIC flows) must not be relied upon in synthesisable code.
- Mixing blocking and non-blocking assignments in one sequential block causes simulation and synthesis mismatches.

## Performance

Timing closure, area and power are the performance metrics.

- Prefer pipelining long combinational paths over deeper logic between registers, because the critical path sets the maximum clock frequency.
- Prefer inference templates the synthesis tool maps to DSP blocks and block RAM over hand-built multipliers and register arrays.
- Prefer one-hot or tool-chosen state encoding for FPGA state machines over dense binary encoding on critical paths.
- Prefer clock enables over gated clocks on FPGAs, because gated clocks create skew and timing problems.
- Prefer registering module outputs at boundaries, because it isolates timing between blocks.
- Prefer resource sharing only where the area saving is measured, because shared resources add multiplexers on the path.

## Workloads

- FPGA: read the timing report after each change; constrain all clocks and I/O.
- ASIC: follow the library's design rules; run static timing analysis and equivalence checks.
- Verification: constrained-random and assertion-based testing (SystemVerilog assertions), formal checks for control logic.

## Tooling

- `verilator --lint-only -Wall`; Verible lint and format checks; `vsg` for VHDL
- Simulation: Verilator, Icarus Verilog, GHDL, or vendor simulators; testbenches with cocotb, UVM, VUnit or OSVVM
- Synthesis and formal: Yosys and SymbiYosys, or vendor tools with timing reports
