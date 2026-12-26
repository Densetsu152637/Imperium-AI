//! Tracks observed Unix process identities across inconclusive metadata reads.

use std::collections::HashMap;

pub(crate) enum Observation {
    Running(u64),
    Exited,
    Unreadable,
}

/// Keeps unresolved identities for the next poll. Only positively identified members
/// are returned as seeds for descendant discovery or individual signals.
pub(crate) fn retain_known(
    known: &mut HashMap<i32, u64>,
    mut observe: impl FnMut(i32) -> Observation,
) -> Vec<i32> {
    let mut verified = Vec::new();
    known.retain(|&pid, start| match observe(pid) {
        Observation::Running(observed) if observed == *start => {
            verified.push(pid);
            true
        }
        Observation::Unreadable => true,
        Observation::Running(_) | Observation::Exited => false,
    });
    verified
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inconclusive_reads_hold_the_identity_without_authorizing_a_signal() {
        let mut known = HashMap::from([(7, 30)]);
        assert!(retain_known(&mut known, |_| Observation::Unreadable).is_empty());
        assert_eq!(known.get(&7), Some(&30));
        assert_eq!(retain_known(&mut known, |_| Observation::Running(30)), [7]);

        assert!(retain_known(&mut known, |_| Observation::Unreadable).is_empty());
        assert!(retain_known(&mut known, |_| Observation::Exited).is_empty());
        assert!(known.is_empty());
    }

    #[test]
    fn a_reused_pid_does_not_keep_the_old_process_alive() {
        let mut known = HashMap::from([(7, 30)]);
        assert!(retain_known(&mut known, |_| Observation::Unreadable).is_empty());
        assert!(retain_known(&mut known, |_| Observation::Running(31)).is_empty());
        assert!(known.is_empty());
    }
}
