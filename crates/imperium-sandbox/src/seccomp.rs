//! The seccomp filter bubblewrap 0.6 needs to keep a command from making a nested user
//! namespace (bubblewrap 0.8 has `--disable-userns` for that).
//!
//! The filter fails `clone` and `unshare` that ask for `CLONE_NEWUSER` with `EPERM`, and
//! `clone3` with `ENOSYS` (its flags sit behind a pointer a filter cannot read, so libc falls
//! back to `clone`). A process of another architecture than the filter was built for is killed:
//! the numbers below would mean other calls to it. It is written as the raw program
//! (`struct sock_filter` records) bubblewrap reads from a file descriptor.

/// `AUDIT_ARCH_X86_64`.
const ARCH_X86_64: u32 = 0xC000_003E;
/// `AUDIT_ARCH_AARCH64`.
const ARCH_AARCH64: u32 = 0xC000_00B7;

const CLONE_NEWUSER: u32 = 0x1000_0000;

const BPF_LD_W_ABS: u16 = 0x20;
const BPF_JEQ_K: u16 = 0x15;
const BPF_JSET_K: u16 = 0x45;
const BPF_RET_K: u16 = 0x06;

const RET_ALLOW: u32 = 0x7FFF_0000;
const RET_KILL_PROCESS: u32 = 0x8000_0000;
const RET_ERRNO: u32 = 0x0005_0000;
const EPERM: u32 = 1;
const ENOSYS: u32 = 38;

/// Offsets into `struct seccomp_data`.
const OFFSET_NR: u32 = 0;
const OFFSET_ARCH: u32 = 4;
const OFFSET_ARGS0: u32 = 16;

/// The system calls that matter, for one architecture.
struct Calls {
    arch: u32,
    clone: u32,
    unshare: u32,
    clone3: u32,
}

/// The architecture this build runs on, if the filter knows its numbers.
fn native() -> Option<Calls> {
    if cfg!(target_arch = "x86_64") {
        Some(Calls {
            arch: ARCH_X86_64,
            clone: 56,
            unshare: 272,
            clone3: 435,
        })
    } else if cfg!(target_arch = "aarch64") {
        Some(Calls {
            arch: ARCH_AARCH64,
            clone: 220,
            unshare: 97,
            clone3: 435,
        })
    } else {
        None
    }
}

fn instruction(code: u16, jt: u8, jf: u8, k: u32) -> [u8; 8] {
    let mut out = [0u8; 8];
    out[0..2].copy_from_slice(&code.to_ne_bytes());
    out[2] = jt;
    out[3] = jf;
    out[4..8].copy_from_slice(&k.to_ne_bytes());
    out
}

/// The filter for the architecture this build runs on, or `None` where the numbers are not
/// known (the caller then needs a bubblewrap with `--disable-userns`).
pub(crate) fn nested_userns_filter() -> Option<Vec<u8>> {
    native().map(|calls| program(&calls))
}

fn program(calls: &Calls) -> Vec<u8> {
    // Jump offsets count the instructions skipped after the one carrying them.
    let program = [
        // 0: refuse another architecture's calls
        instruction(BPF_LD_W_ABS, 0, 0, OFFSET_ARCH),
        instruction(BPF_JEQ_K, 0, 10, calls.arch),
        // 2: which call
        instruction(BPF_LD_W_ABS, 0, 0, OFFSET_NR),
        instruction(BPF_JEQ_K, 3, 0, calls.clone),
        instruction(BPF_JEQ_K, 2, 0, calls.unshare),
        instruction(BPF_JEQ_K, 4, 0, calls.clone3),
        // 6
        instruction(BPF_RET_K, 0, 0, RET_ALLOW),
        // 7: clone and unshare carry their flags first
        instruction(BPF_LD_W_ABS, 0, 0, OFFSET_ARGS0),
        instruction(BPF_JSET_K, 2, 0, CLONE_NEWUSER),
        // 9
        instruction(BPF_RET_K, 0, 0, RET_ALLOW),
        // 10
        instruction(BPF_RET_K, 0, 0, RET_ERRNO | ENOSYS),
        // 11
        instruction(BPF_RET_K, 0, 0, RET_ERRNO | EPERM),
        // 12
        instruction(BPF_RET_K, 0, 0, RET_KILL_PROCESS),
    ];
    program.concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the program over a call the way the kernel would, for the checks below.
    fn run(bytes: &[u8], arch: u32, nr: u32, arg0: u32) -> u32 {
        let words: Vec<(u16, u8, u8, u32)> = bytes
            .chunks(8)
            .map(|c| {
                (
                    u16::from_ne_bytes([c[0], c[1]]),
                    c[2],
                    c[3],
                    u32::from_ne_bytes([c[4], c[5], c[6], c[7]]),
                )
            })
            .collect();
        let (mut pc, mut acc) = (0usize, 0u32);
        loop {
            let (code, jt, jf, k) = words[pc];
            pc += 1;
            match code {
                BPF_LD_W_ABS => {
                    acc = match k {
                        OFFSET_ARCH => arch,
                        OFFSET_NR => nr,
                        OFFSET_ARGS0 => arg0,
                        other => panic!("unexpected load at {other}"),
                    };
                }
                BPF_JEQ_K => pc += usize::from(if acc == k { jt } else { jf }),
                BPF_JSET_K => pc += usize::from(if acc & k != 0 { jt } else { jf }),
                BPF_RET_K => return k,
                other => panic!("unexpected instruction {other:#x}"),
            }
        }
    }

    fn x86() -> Vec<u8> {
        program(&Calls {
            arch: ARCH_X86_64,
            clone: 56,
            unshare: 272,
            clone3: 435,
        })
    }

    #[test]
    fn a_user_namespace_request_fails_and_everything_else_passes() {
        let filter = x86();
        assert_eq!(filter.len() % 8, 0);
        let eperm = RET_ERRNO | EPERM;
        assert_eq!(run(&filter, ARCH_X86_64, 56, CLONE_NEWUSER), eperm);
        assert_eq!(run(&filter, ARCH_X86_64, 56, CLONE_NEWUSER | 0x11), eperm);
        assert_eq!(run(&filter, ARCH_X86_64, 272, CLONE_NEWUSER), eperm);
        // A thread, a fork, another namespace: allowed.
        assert_eq!(run(&filter, ARCH_X86_64, 56, 0x0001_0F00), RET_ALLOW);
        assert_eq!(run(&filter, ARCH_X86_64, 272, 0x0002_0000), RET_ALLOW);
        assert_eq!(run(&filter, ARCH_X86_64, 0, 0), RET_ALLOW);
        assert_eq!(run(&filter, ARCH_X86_64, 435, 0), RET_ERRNO | ENOSYS);
    }

    #[test]
    fn another_architecture_is_killed() {
        assert_eq!(run(&x86(), ARCH_AARCH64, 0, 0), RET_KILL_PROCESS);
        assert_eq!(run(&x86(), 0x4000_0003, 56, 0), RET_KILL_PROCESS);
    }

    #[test]
    fn the_filter_exists_where_the_numbers_are_known() {
        assert_eq!(
            nested_userns_filter().is_some(),
            cfg!(any(target_arch = "x86_64", target_arch = "aarch64"))
        );
    }
}
