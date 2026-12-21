//! Claims and slot-table tests.

use super::*;

/// A knowledge agent's `kept` mark is neither working nor waiting: the critic's placement
/// and the other session's "mid-turn" test look at those two only.
#[test]
fn a_kept_agent_counts_for_neither_the_critic_nor_the_working_sessions() {
    let mut users: HashMap<String, User> = HashMap::new();
    users.insert(
        "mine/t1".into(),
        User {
            model: "m".into(),
            kept: 1,
            ..User::default()
        },
    );
    assert!(!critic_may_have_gpu(&users, "mine"));
    assert!(!other_session_working(&users, "theirs"));
    // The same agent waiting is what the critic looks for, and working is what blocks it.
    users.get_mut("mine/t1").unwrap().waiting = 1;
    assert!(critic_may_have_gpu(&users, "mine"));
    users.insert(
        "theirs/t1".into(),
        User {
            model: "m".into(),
            working: 1,
            ..User::default()
        },
    );
    assert!(!critic_may_have_gpu(&users, "mine"));
    assert!(other_session_working(&users, "mine"));
}

#[test]
fn a_slot_is_intact_only_for_the_holder_that_used_it_last() {
    let mut table = SlotTable::new(2);
    let (slot, intact) = table.take("a").unwrap();
    assert!(!intact, "nobody's prompt was there");
    table.give_back(slot, "a");
    let (again, intact) = table.take("a").unwrap();
    assert_eq!((again, intact), (slot, true));
    table.give_back(again, "a");
    // Another holder takes the slot and the cells change hands.
    let (other, _) = table.take("b").unwrap();
    let (third, _) = table.take("c").unwrap();
    table.give_back(other, "b");
    table.give_back(third, "c");
    let (_, intact) = table.take("a").unwrap();
    assert!(!intact);
    // Reserved for a restore, or erased: not intact either.
    let mut table = SlotTable::new(1);
    assert!(table.reserve(0, "a"));
    assert!(!table.take("a").unwrap().1);
    table.give_back(0, "a");
    let slot = table.take_own("a").unwrap();
    table.give_back_suspended(slot, "a", true);
    assert!(!table.take("a").unwrap().1);
}
