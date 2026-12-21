use super::*;
use crate::{
    db::{Account, TREASURY_ACCOUNT_ID},
    wallet::{PaymentError, PreparedPayment},
};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

#[tokio::test]
async fn deliberately_orphaned_startup_funding_is_not_reexecuted_or_required_again() {
    let (state, _dir) = crate::state::tests::state_with_local_wallet();
    let funding = state
        .0
        .store
        .claim_faucet(1, "ironwood", 5 * ZATOSHIS_PER_ZEC, INITIAL_FUNDING_KEY)
        .unwrap();
    state
        .0
        .store
        .record_prepared(&funding.id, "startup-tx", b"startup bytes", 140)
        .unwrap();
    state
        .0
        .store
        .confirm(&funding.id, "startup-tx", "removed")
        .unwrap();
    state.0.store.unconfirm_blocks(&["removed".into()]).unwrap();
    tokio::time::timeout(
        Duration::from_secs(1),
        provision_initial_balance_with_history(&state, false),
    )
    .await
    .unwrap()
    .unwrap();
    let current = state
        .0
        .store
        .activity_for_key(INITIAL_FUNDING_KEY)
        .unwrap()
        .unwrap();
    assert_eq!(current.id, funding.id);
    assert_eq!(current.txid, "startup-tx");
    assert_eq!(current.status, "unconfirmed");
    assert_eq!(
        state
            .0
            .store
            .prepared_transaction(&funding.id)
            .unwrap()
            .raw_transaction,
        b"startup bytes"
    );
}
struct RecordingFaucetRuntime {
    events: Mutex<Vec<String>>,
    funds_available: AtomicBool,
    reward_discovered: AtomicBool,
    height: AtomicUsize,
    anchor_pending_until: AtomicUsize,
    anchor_stays_pending: AtomicBool,
    mining_progress: AtomicBool,
    // Models mempool mode: plain mining is skipped, height-only mining runs.
    empty_only_mining: AtomicBool,
    cursor: Mutex<Option<crate::db::TreasuryCursor>>,
}

impl Default for RecordingFaucetRuntime {
    fn default() -> Self {
        Self {
            events: Mutex::new(Vec::new()),
            funds_available: AtomicBool::new(false),
            reward_discovered: AtomicBool::new(false),
            height: AtomicUsize::new(2),
            anchor_pending_until: AtomicUsize::new(0),
            anchor_stays_pending: AtomicBool::new(false),
            mining_progress: AtomicBool::new(true),
            empty_only_mining: AtomicBool::new(false),
            cursor: Mutex::new(None),
        }
    }
}

#[async_trait::async_trait]
impl FaucetRuntime for RecordingFaucetRuntime {
    async fn prepare_payment<F>(
        &self,
        _activity_id: Option<&str>,
        _replacement_txid: Option<&str>,
        _seed: &str,
        _destination: &str,
        _amount_zatoshi: u64,
        record: F,
    ) -> anyhow::Result<PreparedPayment>
    where
        F: FnOnce(PreparedPayment) -> anyhow::Result<PreparedPayment> + Send + 'static,
    {
        self.events.lock().unwrap().push("prepare".into());
        let anchor_height = self.anchor_pending_until.load(Ordering::SeqCst);
        if anchor_height > 0
            && (self.height.load(Ordering::SeqCst) < anchor_height
                || self.anchor_stays_pending.load(Ordering::SeqCst))
        {
            return Err(PaymentError::AnchorPending {
                height: anchor_height as u64,
            }
            .into());
        }
        if self.funds_available.load(Ordering::SeqCst) {
            record(PreparedPayment {
                txid: "recovered-txid".into(),
                raw_transaction: b"recovered transaction".to_vec(),
                expiry_height: 240,
            })
        } else {
            Err(anyhow::Error::new(PaymentError::InsufficientFunds {
                available: 0,
                required: 100_010_000,
            }))
        }
    }
    async fn chain_height(&self) -> anyhow::Result<u64> {
        Ok(self.height.load(Ordering::SeqCst) as u64)
    }
    async fn block_hash(&self, height: u32) -> anyhow::Result<String> {
        Ok(format!("{height:064x}"))
    }
    async fn synchronize_latest(&self) -> anyhow::Result<()> {
        self.events.lock().unwrap().push("sync".into());
        Ok(())
    }
    async fn treasury_cursor(&self) -> anyhow::Result<Option<crate::db::TreasuryCursor>> {
        Ok(self.cursor.lock().unwrap().clone())
    }
    async fn initialize_treasury_cursor(
        &self,
        receiver: &str,
        height: u32,
        hash: &str,
    ) -> anyhow::Result<crate::db::TreasuryCursor> {
        let cursor = crate::db::TreasuryCursor {
            receiver: receiver.into(),
            height,
            block_hash: hash.into(),
        };
        *self.cursor.lock().unwrap() = Some(cursor.clone());
        Ok(cursor)
    }
    async fn discover_reward(
        &self,
        cursor: &crate::db::TreasuryCursor,
        _treasury: &Account,
    ) -> anyhow::Result<crate::db::TreasuryCursor> {
        assert_eq!(cursor.height, 1);
        self.events.lock().unwrap().push("discover:2".into());
        self.reward_discovered.store(true, Ordering::SeqCst);
        let cursor = crate::db::TreasuryCursor {
            receiver: cursor.receiver.clone(),
            height: 2,
            block_hash: format!("{:064x}", 2),
        };
        *self.cursor.lock().unwrap() = Some(cursor.clone());
        Ok(cursor)
    }
    async fn shield_coinbase(
        &self,
        _seed: &str,
        _treasury: &Account,
        minimum_net: u64,
    ) -> anyhow::Result<()> {
        assert_eq!(minimum_net, 100_010_000);
        self.events.lock().unwrap().push("shield".into());
        if !self.reward_discovered.load(Ordering::SeqCst) {
            return Err(anyhow::Error::new(PaymentError::TreasuryExhausted));
        }
        self.funds_available.store(true, Ordering::SeqCst);
        Ok(())
    }
    async fn mine_and_sync(&self, blocks: u32) -> anyhow::Result<()> {
        self.events.lock().unwrap().push(format!("mine:{blocks}"));
        if self.mining_progress.load(Ordering::SeqCst)
            && !self.empty_only_mining.load(Ordering::SeqCst)
        {
            self.height.fetch_add(blocks as usize, Ordering::SeqCst);
        }
        Ok(())
    }
    async fn mine_empty_and_sync(&self, blocks: u32) -> anyhow::Result<()> {
        self.events.lock().unwrap().push(format!("mine:{blocks}"));
        if self.mining_progress.load(Ordering::SeqCst) {
            self.height.fetch_add(blocks as usize, Ordering::SeqCst);
        }
        Ok(())
    }
}

#[tokio::test]
async fn insufficient_funds_discovers_only_the_needed_mature_reward_and_retries() {
    let runtime = RecordingFaucetRuntime::default();
    let treasury = Account {
        id: TREASURY_ACCOUNT_ID,
        name: "Account 6".into(),
        unified_address: "uregtest-treasury".into(),
        transparent_address: "tmTreasury".into(),
        unified_full_viewing_key: None,
        transparent_zatoshi: 0,
        ironwood_zatoshi: 0,
        pq_transparent_address: None,
        pq_transparent_zatoshi: 0,
    };

    let prepared = prepare_with_replenishment(
        &runtime,
        None,
        None,
        "seed",
        &treasury,
        "uregtest-recipient",
        100_000_000,
        Ok,
    )
    .await
    .unwrap();
    assert_eq!(prepared.txid, "recovered-txid");
    assert_eq!(runtime.cursor.lock().unwrap().as_ref().unwrap().height, 2);
    assert_eq!(
        runtime.events.into_inner().unwrap(),
        [
            "prepare",
            "shield",
            "mine:99",
            "discover:2",
            "shield",
            "mine:1",
            "prepare"
        ]
    );
}

fn anchor_pending_runtime() -> RecordingFaucetRuntime {
    let runtime = RecordingFaucetRuntime::default();
    runtime.funds_available.store(true, Ordering::SeqCst);
    runtime.anchor_pending_until.store(3, Ordering::SeqCst);
    runtime
}

fn treasury_account() -> Account {
    Account {
        id: TREASURY_ACCOUNT_ID,
        name: "Account 6".into(),
        unified_address: "uregtest-treasury".into(),
        transparent_address: "tmTreasury".into(),
        unified_full_viewing_key: None,
        transparent_zatoshi: 0,
        ironwood_zatoshi: 100_010_000,
        pq_transparent_address: None,
        pq_transparent_zatoshi: 0,
    }
}

#[tokio::test]
async fn pending_treasury_anchor_mines_to_required_height_without_replenishment() {
    let runtime = anchor_pending_runtime();
    let prepared = prepare_with_replenishment(
        &runtime,
        None,
        None,
        "seed",
        &treasury_account(),
        "uregtest-recipient",
        100_000_000,
        Ok,
    )
    .await
    .unwrap();
    assert_eq!(prepared.txid, "recovered-txid");
    assert_eq!(runtime.height.load(Ordering::SeqCst), 3);
    assert_eq!(
        runtime.events.into_inner().unwrap(),
        ["prepare", "mine:1", "sync", "prepare"]
    );
    assert!(!runtime.reward_discovered.load(Ordering::SeqCst));
    assert!(runtime.cursor.into_inner().unwrap().is_none());
}

#[tokio::test]
async fn treasury_anchor_is_retried_at_most_once_when_it_stays_pending() {
    let runtime = anchor_pending_runtime();
    runtime.anchor_stays_pending.store(true, Ordering::SeqCst);
    let error = prepare_with_replenishment(
        &runtime,
        None,
        None,
        "seed",
        &treasury_account(),
        "uregtest-recipient",
        100_000_000,
        Ok,
    )
    .await
    .err()
    .expect("anchor must remain pending");
    assert!(matches!(
        error.downcast_ref::<PaymentError>(),
        Some(PaymentError::AnchorPending { height: 3 })
    ));
    assert_eq!(
        runtime.events.into_inner().unwrap(),
        ["prepare", "mine:1", "sync", "prepare"]
    );
    assert!(!runtime.reward_discovered.load(Ordering::SeqCst));
    assert!(runtime.cursor.into_inner().unwrap().is_none());
}

#[tokio::test]
async fn treasury_anchor_without_mining_progress_remains_pending_without_replenishment() {
    let runtime = anchor_pending_runtime();
    runtime.mining_progress.store(false, Ordering::SeqCst);
    let error = prepare_with_replenishment(
        &runtime,
        None,
        None,
        "seed",
        &treasury_account(),
        "uregtest-recipient",
        100_000_000,
        Ok,
    )
    .await
    .err()
    .expect("anchor must remain pending");
    assert!(matches!(
        error.downcast_ref::<PaymentError>(),
        Some(PaymentError::AnchorPending { height: 3 })
    ));
    assert_eq!(runtime.height.load(Ordering::SeqCst), 2);
    let events = runtime.events.into_inner().unwrap();
    assert_eq!(events.iter().filter(|event| *event == "mine:1").count(), 1);
    assert!((1..=2).contains(&events.iter().filter(|event| *event == "prepare").count()));
    assert!(
        events
            .iter()
            .all(|event| event == "prepare" || event == "mine:1")
    );
    assert!(!runtime.reward_discovered.load(Ordering::SeqCst));
    assert!(runtime.cursor.into_inner().unwrap().is_none());
}

#[tokio::test]
async fn treasury_anchor_block_is_mined_when_only_height_mining_runs() {
    let runtime = anchor_pending_runtime();
    runtime.empty_only_mining.store(true, Ordering::SeqCst);
    runtime.funds_available.store(true, Ordering::SeqCst);
    let prepared = prepare_with_replenishment(
        &runtime,
        None,
        None,
        "seed",
        &treasury_account(),
        "uregtest-recipient",
        100_000_000,
        Ok,
    )
    .await
    .unwrap();
    assert_eq!(prepared.txid, "recovered-txid");
    assert_eq!(runtime.height.load(Ordering::SeqCst), 3);
}

/// From NU8 Zakura mines a v7 coinbase, which has no transparent inputs. The
/// treasury must still find its reward outputs in it.
#[test]
fn coinbase_candidate_finds_the_treasury_reward_in_a_v7_coinbase() {
    let raw = "0700008020a387879230e14202000000020000eb1595f3ffffffff010015ea6a0c0000000002000026000115ea6a0c000000001976a914751e76e8199196d454941c45d1b3a323f1433bd688ac00000100350200000015ea6a0c000000000026f09f8cb83a20913acd27213e46d1a9cf2ef66fe9e1d81fedbbe9a000e910d641ef599bddc5cd0000";
    let txid = "cba783feb1c04a26b002fd5c49f8a41cc1c5dc3d46c03689dc381425c93c1db5";
    let block = serde_json::json!({"height": 2, "tx": [{"txid": txid, "hex": raw}]});

    let candidate = coinbase_candidate(&block, "tmLPctKo9j49rtCSKpwEBpLBeykiTGomGQs")
        .unwrap()
        .expect("the v7 coinbase pays the treasury");
    assert_eq!(candidate.txid, txid);
    assert_eq!(candidate.output_indexes, [0]);
    assert!(
        coinbase_candidate(&block, "tmKsU5kudKZ9vZbAzwLBBReicFG6hFk4hyM")
            .unwrap()
            .is_none()
    );
}
