//! Slot hand-out and queueing tests.

use super::*;

#[tokio::test]
async fn an_agent_gets_back_the_slot_it_used_last() {
    let supervisor = supervisor(Arc::new(FakeLauncher::default()));
    let (a, b) = tokio::join!(
        supervisor.acquire("a", "agent-a"),
        supervisor.acquire("a", "agent-b")
    );
    let (a, b) = (a.unwrap(), b.unwrap());
    let (slot_a, slot_b) = (a.slot.unwrap(), b.slot.unwrap());
    assert_ne!(slot_a, slot_b);
    // b's slot has been free the longest, yet a gets its own back.
    drop(b);
    drop(a);
    let again = supervisor.acquire("a", "agent-a").await.unwrap();
    assert_eq!(again.slot, Some(slot_a));
    drop(again);
    let again = supervisor.acquire("a", "agent-b").await.unwrap();
    assert_eq!(again.slot, Some(slot_b));
}

#[tokio::test]
async fn a_newcomer_takes_the_slot_free_the_longest() {
    let supervisor = supervisor(Arc::new(FakeLauncher::default()));
    let first = supervisor.acquire("a", "agent-a").await.unwrap();
    let second = supervisor.acquire("a", "agent-b").await.unwrap();
    let (slot_a, slot_b) = (first.slot.unwrap(), second.slot.unwrap());
    // a is free longer than b, so the newcomer overwrites a's prompt and keeps b's.
    drop(first);
    drop(second);
    let newcomer = supervisor.acquire("a", "agent-c").await.unwrap();
    assert_eq!(newcomer.slot, Some(slot_a));
    let other = supervisor.acquire("a", "agent-b").await.unwrap();
    assert_eq!(other.slot, Some(slot_b));
}

#[tokio::test]
async fn waiters_get_slots_first_come_first_served_and_show_in_the_queue() {
    let supervisor = supervisor(Arc::new(FakeLauncher::default()));
    let held = vec![
        supervisor.acquire("a", "h0").await.unwrap(),
        supervisor.acquire("a", "h1").await.unwrap(),
    ];
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    for name in ["w1", "w2", "w3"] {
        let supervisor = Arc::clone(&supervisor);
        let tx = tx.clone();
        tokio::spawn(async move {
            let lease = supervisor.acquire("a", name).await.unwrap();
            tx.send((name, lease)).unwrap();
        });
        // Let the waiter join the queue before the next one starts.
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(supervisor.loaded()[0].queued, 3);
    assert_eq!(supervisor.loaded()[0].slots_in_use, 2);
    let mut served = Vec::new();
    let mut holding = Vec::new();
    for lease in held {
        drop(lease);
        let (name, lease) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        served.push(name);
        holding.push(lease);
    }
    assert_eq!(served, ["w1", "w2"]);
    assert_eq!(supervisor.loaded()[0].queued, 1);
    holding.pop();
    let (name, _lease) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(name, "w3");
    assert_eq!(supervisor.loaded()[0].queued, 0);
}

#[tokio::test]
async fn the_expected_queue_wait_follows_busy_slots_and_queued_calls() {
    let supervisor = supervisor(Arc::new(FakeLauncher::default()));
    // Not loaded: nothing to wait for.
    assert_eq!(LocalModels::queue_wait_s(supervisor.as_ref(), "a"), 0);
    let first = supervisor.acquire("a", "h0").await.unwrap();
    // A slot is free.
    assert_eq!(LocalModels::queue_wait_s(supervisor.as_ref(), "a"), 0);
    let second = supervisor.acquire("a", "h1").await.unwrap();
    // Both slots busy, nobody queued: this call is next, half a default call per slot.
    assert_eq!(LocalModels::queue_wait_s(supervisor.as_ref(), "a"), 15);
    for name in ["w1", "w2", "w3"] {
        let supervisor = Arc::clone(&supervisor);
        tokio::spawn(async move {
            let _lease = supervisor.acquire("a", name).await;
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    // Three queued ahead: four calls over two slots.
    assert_eq!(LocalModels::queue_wait_s(supervisor.as_ref(), "a"), 60);
    drop((first, second));
}

#[tokio::test]
async fn load_s_uses_the_measured_load_else_the_size_estimate() {
    let supervisor = supervisor(Arc::new(FakeLauncher::default()));
    // 6 GiB at the assumed 2 GiB per second.
    assert_eq!(LocalModels::load_s(supervisor.as_ref(), "a"), 3);
    assert_eq!(LocalModels::load_s(supervisor.as_ref(), "missing"), 0);
    lock(&supervisor.state)
        .load_seconds
        .insert("a".to_string(), 41.2);
    assert_eq!(LocalModels::load_s(supervisor.as_ref(), "a"), 42);
    // Loaded, there is nothing left to load.
    let lease = supervisor.acquire("a", "holder").await.unwrap();
    assert_eq!(LocalModels::load_s(supervisor.as_ref(), "a"), 0);
    drop(lease);
}

#[tokio::test]
async fn a_cancelled_wait_leaves_the_queue() {
    let supervisor = supervisor(Arc::new(FakeLauncher::default()));
    let _held = [
        supervisor.acquire("a", "h0").await.unwrap(),
        supervisor.acquire("a", "h1").await.unwrap(),
    ];
    let waiting =
        tokio::time::timeout(Duration::from_millis(50), supervisor.acquire("a", "late")).await;
    assert!(waiting.is_err(), "both slots are busy");
    assert_eq!(supervisor.loaded()[0].queued, 0);
}

#[tokio::test]
async fn only_runtimes_that_address_slots_hand_out_slot_indexes() {
    let launcher = Arc::new(FakeLauncher::default());
    let mut hf = model("hf", 2);
    hf.format = Format::Safetensors;
    let supervisor = Supervisor::start(
        vec![hf, model("gguf", 2)],
        settings(),
        Runtimes {
            vllm_available: true,
            ..Runtimes::default()
        },
        &hardware(),
        launcher,
    );
    assert!(
        supervisor
            .acquire("gguf", "h")
            .await
            .unwrap()
            .slot
            .is_some()
    );
    assert_eq!(supervisor.acquire("hf", "h").await.unwrap().slot, None);
}
