use super::*;
use zcash_client_backend::{
    pq_transparent::payment::{Destination, PaymentAmount},
    proto::service::{ChainSpec, compact_tx_streamer_client::CompactTxStreamerClient},
};
use zcash_client_sqlite::{AccountUuid, WalletDb, util::SystemClock};
use zcash_primitives::transaction::fees::zip317::FeeRule;
use zcash_protocol::{consensus::BlockHeight, local_consensus::LocalNetwork};

const ZEC: u64 = 100_000_000;

/// The fixture's chain: every upgrade, NU8 included, at height 1.
fn nu8_network() -> LocalNetwork {
    let one = Some(BlockHeight::from_u32(1));
    LocalNetwork {
        overwinter: one,
        sapling: one,
        blossom: one,
        heartwood: one,
        canopy: one,
        nu5: one,
        nu6: one,
        nu6_1: one,
        nu6_2: one,
        nu6_3: one,
        nu7: one,
        nu8: one,
    }
}

pub(super) async fn accounts(
    client: &Client,
    fixture: &RegtestStack,
) -> Result<Vec<serde_json::Value>> {
    request_json(
        client,
        fixture.api_url(),
        "/api/v1/accounts",
        None,
        API_READ_TIMEOUT,
    )
    .await
}

pub(super) fn pq_balance(accounts: &[serde_json::Value], id: u8) -> Result<u64> {
    accounts
        .iter()
        .find(|account| account["id"] == id)
        .and_then(|account| account["pq_transparent_zatoshi"].as_u64())
        .with_context(|| format!("Account {id} omitted its post-quantum balance"))
}

/// Waits until every user account shows its post-quantum address, which the wallet
/// issues once discovery of its Bonsai key completes.
pub(super) async fn pq_addresses(client: &Client, fixture: &RegtestStack) -> Result<Vec<String>> {
    let deadline = Instant::now() + SEND_TIMEOUT;
    loop {
        let addresses: Option<Vec<String>> = accounts(client, fixture)
            .await?
            .iter()
            .map(|account| {
                account["pq_transparent_address"]
                    .as_str()
                    .map(str::to_owned)
            })
            .collect();
        if let Some(addresses) = addresses {
            anyhow::ensure!(
                addresses.len() == 5
                    && addresses
                        .iter()
                        .all(|address| address.starts_with("turegtest1")),
                "accounts show unexpected post-quantum addresses: {addresses:?}"
            );
            return Ok(addresses);
        }
        anyhow::ensure!(
            Instant::now() < deadline,
            "accounts never showed post-quantum addresses"
        );
        tokio::time::sleep(RECOVERY_POLL_INTERVAL).await;
    }
}

/// Waits for the wallet snapshot to show `expected` post-quantum zatoshi for `id`.
pub(super) async fn wait_pq_balance(
    client: &Client,
    fixture: &RegtestStack,
    id: u8,
    expected: impl Fn(u64) -> bool,
) -> Result<Vec<serde_json::Value>> {
    let deadline = Instant::now() + SEND_TIMEOUT;
    loop {
        let accounts = accounts(client, fixture).await?;
        if expected(pq_balance(&accounts, id)?) {
            return Ok(accounts);
        }
        anyhow::ensure!(
            Instant::now() < deadline,
            "Account {id} never reached the expected post-quantum balance: {accounts:?}"
        );
        tokio::time::sleep(RECOVERY_POLL_INTERVAL).await;
    }
}

pub(super) async fn pay(
    client: &Client,
    fixture: &RegtestStack,
    path: &str,
    body: serde_json::Value,
) -> Result<serde_json::Value> {
    let paid: serde_json::Value =
        confirmed_payment(client, fixture.api_url(), path, Some(&body), SEND_TIMEOUT)
            .await
            .with_context(|| format!("paying {body}"))?;
    anyhow::ensure!(
        paid["status"] == "confirmed",
        "payment did not confirm: {paid}"
    );
    Ok(paid)
}

fn send(
    from: u8,
    to: u8,
    source: &str,
    destination: &str,
    amount: u64,
    key: &str,
) -> serde_json::Value {
    json!({
        "from_account": from, "to_account": to,
        "source_pool": source, "destination_pool": destination,
        "amount_zatoshi": amount, "idempotency_key": key,
    })
}

/// The raw transaction's version: 7 for every payment that spends or creates
/// post-quantum coins.
async fn version(client: &Client, fixture: &RegtestStack, txid: &str) -> Result<u32> {
    let raw: String = rpc(
        client,
        fixture.node_url(),
        "getrawtransaction",
        json!([txid, 0]),
    )
    .await?;
    let bytes = hex::decode(raw)?;
    Ok(u32::from_le_bytes(bytes[0..4].try_into()?) & 0x7fff_ffff)
}

pub(super) async fn pq_transparent_payments_round_trip_idempotently_across_a_restart() -> Result<()>
{
    let mut fixture = RegtestStack::new(PathBuf::from(env!("CARGO_BIN_EXE_ths-server")))?;
    let scenario = async {
        fixture.start().await?;
        let client = Client::new();
        let addresses = pq_addresses(&client, &fixture).await?;

        let funded = pay(
            &client,
            &fixture,
            "/api/v1/faucet",
            json!({"account_id": 2, "pool": "pq_transparent", "amount_zatoshi": ZEC,
                "idempotency_key": "pq-faucet-account-2"}),
        )
        .await?;
        anyhow::ensure!(
            funded["source_pool"] == "ironwood" && funded["destination_pool"] == "pq_transparent",
            "the faucet did not pay Ironwood into the post-quantum pool: {funded}"
        );
        wait_pq_balance(&client, &fixture, 2, |balance| balance == ZEC).await?;

        let to_ironwood = pay(
            &client,
            &fixture,
            "/api/v1/send",
            send(
                2,
                3,
                "pq_transparent",
                "ironwood",
                30_000_000,
                "pq-to-ironwood-0001",
            ),
        )
        .await?;
        let to_transparent = pay(
            &client,
            &fixture,
            "/api/v1/send",
            send(
                2,
                4,
                "pq_transparent",
                "transparent",
                20_000_000,
                "pq-to-transparent-01",
            ),
        )
        .await?;
        let from_ironwood = pay(
            &client,
            &fixture,
            "/api/v1/send",
            send(
                1,
                5,
                "ironwood",
                "pq_transparent",
                40_000_000,
                "ironwood-to-pq-0001",
            ),
        )
        .await?;
        let between = pay(
            &client,
            &fixture,
            "/api/v1/send",
            json!({"from_account": 5, "to_address": addresses[1], "source_pool": "pq_transparent",
                "destination_pool": "pq_transparent", "amount_zatoshi": 10_000_000,
                "idempotency_key": "pq-to-pq-address-001"}),
        )
        .await?;
        for paid in [
            &funded,
            &to_ironwood,
            &to_transparent,
            &from_ironwood,
            &between,
        ] {
            let txid = paid["txid"].as_str().context("payment omitted its txid")?;
            anyhow::ensure!(
                version(&client, &fixture, txid).await? == 7,
                "post-quantum payment {txid} is not a v7 transaction"
            );
        }
        anyhow::ensure!(
            between["to_account"] == 2,
            "a pasted post-quantum address was not recorded as its account: {between}"
        );

        let accounts = wait_pq_balance(&client, &fixture, 5, |balance| {
            balance > 29_000_000 && balance < 30_000_000
        })
        .await?;
        let balance = |id: u8, pool: &str| -> Result<u64> {
            accounts
                .iter()
                .find(|account| account["id"] == id)
                .and_then(|account| account[pool].as_u64())
                .with_context(|| format!("Account {id} omitted {pool}"))
        };
        anyhow::ensure!(
            balance(3, "ironwood_zatoshi")? == 30_000_000
                && balance(4, "transparent_zatoshi")? == 20_000_000,
            "post-quantum payments did not reach their pools: {accounts:?}"
        );
        // Account 2 spent 0.5 ZEC and paid two fees, then received 0.1 ZEC.
        let account_2 = pq_balance(&accounts, 2)?;
        anyhow::ensure!(
            account_2 < 60_000_000 && account_2 > 59_000_000,
            "Account 2 holds {account_2} post-quantum zatoshi"
        );

        // Replaying a payment's key returns the same payment and moves nothing.
        let replay: serde_json::Value = request_json(
            &client,
            fixture.api_url(),
            "/api/v1/send",
            Some(&send(
                2,
                3,
                "pq_transparent",
                "ironwood",
                30_000_000,
                "pq-to-ironwood-0001",
            )),
            API_READ_TIMEOUT,
        )
        .await?;
        anyhow::ensure!(
            replay["id"] == to_ironwood["id"] && replay["txid"] == to_ironwood["txid"],
            "a replayed post-quantum send was not the same payment: {replay}"
        );

        fixture.restart_server().await?;
        anyhow::ensure!(
            pq_addresses(&client, &fixture).await? == addresses,
            "post-quantum addresses changed across a restart"
        );
        let after = wait_pq_balance(&client, &fixture, 2, |balance| balance == account_2).await?;
        anyhow::ensure!(
            pq_balance(&after, 5)? == pq_balance(&accounts, 5)?,
            "post-quantum balances changed across a restart: {after:?}"
        );
        fixture.assert_running().await?;
        Ok(())
    }
    .await;
    let cleanup = fixture.shutdown().await;
    preserve_scenario_failure(scenario, cleanup)
}

/// A preparation interrupted after the wallet reserved coins for its signing request,
/// and before the server recorded it, leaves an unsigned saved payment. The next
/// payment from the account must still find those coins.
pub(super) async fn interrupted_pq_preparation_does_not_hold_the_next_payments_coins() -> Result<()>
{
    let mut fixture = RegtestStack::new(PathBuf::from(env!("CARGO_BIN_EXE_ths-server")))?;
    let scenario = async {
        fixture.start().await?;
        let client = Client::new();
        pq_addresses(&client, &fixture).await?;
        pay(
            &client,
            &fixture,
            "/api/v1/faucet",
            json!({"account_id": 2, "pool": "pq_transparent", "amount_zatoshi": ZEC,
                "idempotency_key": "pq-faucet-interrupted"}),
        )
        .await?;
        wait_pq_balance(&client, &fixture, 2, |balance| balance == ZEC).await?;

        fixture.interrupt_server().await?;
        {
            let network = nu8_network();
            let mut db = WalletDb::for_path(
                fixture.data_dir().join("wallet.db"),
                network,
                SystemClock,
                rand10::rand_core::UnwrapErr(rand10::rngs::SysRng),
            )?
            .with_transparent_ledger_mode(
                zcash_client_backend::data_api::transparent_ledger::TransparentLedgerMode::Public,
            );
            let account_2: AccountUuid = Connection::open(fixture.data_dir().join("wallet.db"))?
                .query_row(
                    "SELECT uuid FROM accounts WHERE name = 'Account 2'",
                    [],
                    |row| row.get(0),
                )
                .map(AccountUuid::from_uuid)?;
            let mut lightwalletd = CompactTxStreamerClient::connect(format!(
                "http://127.0.0.1:{}",
                fixture.lightwalletd_port()?
            ))
            .await?;
            let tip = lightwalletd
                .get_latest_block(ChainSpec {})
                .await?
                .into_inner();
            let tip = zcash_client_backend::proto::service::BlockId {
                height: tip.height,
                hash: tip.hash,
            };
            let recipient = Destination::Legacy {
                network: zcash_protocol::consensus::NetworkType::Regtest,
                address: TransparentAddress::PublicKeyHash([42; 20]),
            };
            db.propose_pq_transparent_spend(
                account_2,
                &tip,
                vec![],
                &recipient,
                PaymentAmount::Max,
                zcash_client_backend::data_api::wallet::ConfirmationsPolicy::MIN,
                &FeeRule::standard(),
            )
            .map_err(|error| anyhow::anyhow!("reserving every coin: {error}"))?;
        }
        fixture.restart_server().await?;

        let paid = pay(
            &client,
            &fixture,
            "/api/v1/send",
            send(
                2,
                3,
                "pq_transparent",
                "ironwood",
                50_000_000,
                "pq-after-interruption",
            ),
        )
        .await?;
        let txid = paid["txid"].as_str().context("payment omitted its txid")?;
        anyhow::ensure!(
            version(&client, &fixture, txid).await? == 7,
            "the post-interruption payment is not a v7 transaction"
        );
        fixture.assert_running().await?;
        Ok(())
    }
    .await;
    let cleanup = fixture.shutdown().await;
    preserve_scenario_failure(scenario, cleanup)
}

/// With a block every second, lightwalletd often trails the wallet's tip, and
/// post-quantum discovery waits a pass for it. The published snapshot keeps the
/// last complete post-quantum values meanwhile instead of showing none.
pub(super) async fn interval_mining_never_publishes_an_incomplete_post_quantum_snapshot()
-> Result<()> {
    let mut fixture = RegtestStack::new(PathBuf::from(env!("CARGO_BIN_EXE_ths-server")))?;
    fixture.configure_mining("interval", Some(1));
    let scenario = async {
        fixture.start().await?;
        let client = Client::new();
        let addresses = pq_addresses(&client, &fixture).await?;
        pay(
            &client,
            &fixture,
            "/api/v1/faucet",
            json!({"account_id": 2, "pool": "pq_transparent", "amount_zatoshi": ZEC,
                "idempotency_key": "pq-faucet-interval-mining"}),
        )
        .await?;
        wait_pq_balance(&client, &fixture, 2, |balance| balance == ZEC).await?;
        for _ in 0..120 {
            let accounts = accounts(&client, &fixture).await?;
            let shown: Vec<_> = accounts
                .iter()
                .map(|account| {
                    account["pq_transparent_address"]
                        .as_str()
                        .map(str::to_owned)
                })
                .collect();
            anyhow::ensure!(
                pq_balance(&accounts, 2)? == ZEC
                    && shown == addresses.iter().cloned().map(Some).collect::<Vec<_>>(),
                "a snapshot dropped post-quantum values: {accounts:?}"
            );
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        fixture.assert_running().await?;
        Ok(())
    }
    .await;
    let cleanup = fixture.shutdown().await;
    preserve_scenario_failure(scenario, cleanup)
}
