//! NU8 post-quantum (PQ) transparent payments (ZIPs 273, 274 and 333).
//!
//! The wallet SDK keeps PQ transparent keys, coins and saved payments apart from the
//! ordinary transparent tables, so these payments do not go through `propose_transfer`.
//! Each account holds one Bonsai key, external key 0, and shows its PQ-only `tu`
//! address. A payment is a v3 signing request (PCZT) that this server signs with the
//! instance seed, the wallet stores, and the same journal as every other payment keeps
//! for retries.

use super::*;
use pczt::v3::Pczt;
use tonic::transport::Channel;
use zakura_pq_keys::{
    PqKeyIndex, PqKeyOrigin, PqKeyPolicy, PqKeyScope, PqSignRequest, PqSigner, SeedPqSigner,
};
use zcash_client_backend::pq_transparent::payment::{
    Destination, PaymentAmount, PaymentError as PqPaymentError, QuotedPayment,
};
use zcash_client_sqlite::{
    error::{PqTransparentWalletError, SqliteClientError},
    wallet::pq_transparent::{IssuedReceiver, PqTransparentBalanceStatus, PqTransparentSync},
};
use zcash_primitives::transaction::fees::zip317::FeeRule;
use zcash_protocol::consensus::{NetworkConstants, NetworkUpgrade, Parameters};

const PQ_PAYMENTS_MIGRATION_ID: Uuid = Uuid::from_u128(0x3f0c8a5e_5d2b_4b8e_9a51_7c2f0e6d4b19);

/// Records which saved SDK payment an activity prepared, before the server signs it.
/// A retry after a crash then reuses a signed payment instead of preparing another
/// one that the first one's input holds would starve.
pub(super) struct PqPaymentsMigration;

impl schemerz::Migration<Uuid> for PqPaymentsMigration {
    fn id(&self) -> Uuid {
        PQ_PAYMENTS_MIGRATION_ID
    }

    fn dependencies(&self) -> HashSet<Uuid> {
        migrations::V_0_22_0_RC2.iter().copied().collect()
    }

    fn description(&self) -> &'static str {
        "Associates activities with saved post-quantum transparent payments"
    }
}

impl RusqliteMigration for PqPaymentsMigration {
    type Error = WalletMigrationError;

    fn up(&self, db: &rusqlite::Transaction<'_>) -> Result<(), Self::Error> {
        db.execute_batch(
            "CREATE TABLE ext_ths_pq_payments (
                activity_id TEXT PRIMARY KEY,
                payment_id BLOB NOT NULL
            );",
        )?;
        Ok(())
    }
}

/// One account's PQ transparent view: its issued address and the value of its unspent
/// coins, or `None` until NU8 is active and discovery has completed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PqAccount {
    pub(crate) address: Option<String>,
    pub(crate) balance_zatoshi: u64,
}

/// Whether `destination` is paid through the PQ transparent payment builder: a `tu`
/// address whose only payable receiver is post-quantum.
pub(crate) fn is_pq_destination(destination: &str) -> bool {
    matches!(
        Address::decode(&regtest_network(), destination),
        Some(Address::Unified(unified))
            if unified.has_pq_transparent() && !unified.has_orchard() && !unified.has_sapling()
    )
}

/// The SDK refuses an underfunded post-quantum payment without naming amounts. The
/// treasury shields as many rewards as the deficit needs, so the requirement adds a
/// fee allowance: a Bonsai input alone costs about ten logical actions (ZIP 317
/// revision 3), and shielding more than needed is harmless.
const PQ_FEE_ALLOWANCE_ZATOSHI: u64 = 100_000;

fn is_insufficient(error: &SqliteClientError) -> bool {
    matches!(
        error,
        SqliteClientError::PqTransparent(
            PqTransparentWalletError::InsufficientFunds
                | PqTransparentWalletError::Payment(PqPaymentError::InsufficientFunds)
        )
    )
}

fn pq_error(error: SqliteClientError) -> anyhow::Error {
    match error {
        SqliteClientError::PqTransparent(PqTransparentWalletError::Payment(
            PqPaymentError::Dust,
        )) => anyhow::anyhow!(
            "the payment would create an output below its dust threshold (54 zatoshi for \
             transparent and 57 for post-quantum outputs)"
        ),
        SqliteClientError::PqTransparent(
            PqTransparentWalletError::Inactive
            | PqTransparentWalletError::Payment(PqPaymentError::Inactive),
        ) => anyhow::anyhow!("post-quantum transparent payments need NU8 to be active"),
        SqliteClientError::PqTransparent(PqTransparentWalletError::DiscoveryIncomplete) => {
            anyhow::Error::new(PaymentError::ScanRequired)
        }
        error => anyhow::anyhow!("post-quantum transparent payment: {error}"),
    }
}

fn nu8_active_at_target(db: &Db) -> Result<Option<BlockHeight>> {
    let Some(tip) = db.chain_height()? else {
        return Ok(None);
    };
    let target = tip + 1;
    Ok(regtest_network()
        .is_nu_active(NetworkUpgrade::Nu8, target)
        .then_some(target))
}

fn zip32_account(account_index: u8) -> Result<zip32::AccountId> {
    zip32::AccountId::try_from(u32::from(account_index))
        .map_err(|_| anyhow::anyhow!("invalid account index"))
}

/// Signs every PQ input of `pczt` whose key origin names this seed, re-deriving each key
/// from its origin (ZIP 333 path `coin_type / account / 0 / index`).
fn sign_pq_inputs(pczt: &mut Pczt, seed: &SecretVec<u8>, target: BlockHeight) -> Result<()> {
    let network = regtest_network();
    let mut signer = SeedPqSigner::new(seed, &network, target)
        .map_err(|error| anyhow::anyhow!("opening the Bonsai signer: {error}"))?;
    let fingerprint = zip32::fingerprint::SeedFingerprint::from_seed(seed.expose_secret())
        .context("invalid wallet seed")?;
    pczt.sign_bonsai_by_origin(&fingerprint.to_bytes(), |request, origin| {
        let [coin, account, 0, index] = origin.path() else {
            return Err(anyhow::anyhow!(
                "post-quantum input has an unsupported key path"
            ));
        };
        anyhow::ensure!(
            origin.zip_number() == 333 && *coin == network.coin_type(),
            "post-quantum input key is not a ZIP 333 key of this network"
        );
        let origin = PqKeyOrigin {
            network: network.network_type(),
            account: zip32::AccountId::try_from(*account)
                .map_err(|_| anyhow::anyhow!("invalid post-quantum key account"))?,
            policy: PqKeyPolicy::first_slice(),
            scope: PqKeyScope::External,
            index: PqKeyIndex::new(*index)
                .ok_or_else(|| anyhow::anyhow!("invalid post-quantum key index"))?,
        };
        let mut signatures = signer
            .sign(&[PqSignRequest {
                origin,
                message: request.digest().to_vec(),
                ctx: request.signing_context().into(),
            }])
            .map_err(|error| anyhow::anyhow!("Bonsai signing failed: {error}"))?;
        Ok(Some(signatures.remove(0).0))
    })
    .map_err(|error| anyhow::anyhow!("signing post-quantum inputs: {error:?}"))
}

/// Seals the payment's inputs and outputs and proves its Ironwood actions, which a
/// payment into Ironwood has even when it spends no note.
fn finalize_and_prove(pczt: &mut Pczt) -> Result<()> {
    pczt.finalize_io()
        .map_err(|error| anyhow::anyhow!("finalizing the payment: {error:?}"))?;
    pczt.prove(ironwood_proving_key())
        .map_err(|error| anyhow::anyhow!("proving Ironwood actions: {error:?}"))
}

fn ironwood_proving_key() -> &'static orchard::circuit::ProvingKey {
    static KEY: std::sync::OnceLock<orchard::circuit::ProvingKey> = std::sync::OnceLock::new();
    KEY.get_or_init(|| {
        orchard::circuit::ProvingKey::build(orchard::circuit::OrchardCircuitVersion::PostNu6_3)
            .expect("the Ironwood circuit builds")
    })
}

impl RealWallet {
    /// Runs an operation that awaits lightwalletd while it holds the wallet. The SDK's
    /// async wallet calls borrow the SQLite connection across those awaits, which makes
    /// their futures `!Send`, so they run on a blocking thread of the same runtime.
    async fn with_db_async<T, F>(&self, operation: F) -> Result<T>
    where
        T: Send + 'static,
        F: for<'a> FnOnce(
                &'a mut Db,
            )
                -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<T>> + 'a>>
            + Send
            + 'static,
    {
        let mut db = Arc::clone(&self.db).lock_owned().await;
        let runtime = tokio::runtime::Handle::current();
        tokio::task::spawn_blocking(move || runtime.block_on(operation(&mut db)))
            .await
            .context("wallet worker stopped")?
    }

    /// Provisions and discovers every account's PQ transparent key once NU8 is active.
    /// Discovery asks lightwalletd for each key's history, so it runs where the instance
    /// already uses public transparent discovery.
    pub(crate) async fn sync_pq_transparent(&self) -> Result<()> {
        let account_ids = self.account_ids.clone();
        let seed = Arc::clone(&self.seed);
        let lightwalletd = self.lightwalletd.clone();
        self.with_db_async(move |db| {
            Box::pin(async move {
                let Some(target) = nu8_active_at_target(db)? else {
                    return Ok(());
                };
                let mut client = CompactTxStreamerClient::connect(lightwalletd).await?;
                // An index that stays behind leaves discovery to the next synchronization,
                // and the snapshot keeps the post-quantum values it last published.
                for account_id in account_ids {
                    if sync_account_when_indexed(db, &mut client, account_id, &seed, target)
                        .await?
                        .is_none()
                    {
                        tracing::warn!(
                            account = %account_id.expose_uuid(),
                            "post-quantum discovery waits for lightwalletd to index the wallet's tip"
                        );
                        break;
                    }
                }
                Ok(())
            })
        })
        .await
    }

    /// Each account's PQ transparent address and balance, in account order: zero
    /// before NU8, and `None` while discovery is incomplete, when the last
    /// published values still stand.
    pub(crate) async fn pq_accounts(&self) -> Result<Vec<Option<PqAccount>>> {
        let account_ids = self.account_ids.clone();
        self.with_db(move |db| {
            if nu8_active_at_target(db)?.is_none() {
                return Ok(vec![Some(PqAccount::default()); account_ids.len()]);
            }
            account_ids
                .into_iter()
                .map(|account_id| {
                    let PqTransparentBalanceStatus::Complete(balance) = db
                        .pq_transparent_balance(account_id, ConfirmationsPolicy::MIN)
                        .map_err(pq_error)?
                    else {
                        return Ok(None);
                    };
                    let address = match db
                        .issue_pq_transparent_receiver(account_id)
                        .map_err(pq_error)?
                    {
                        IssuedReceiver::Fresh(address) | IssuedReceiver::Reused(address) => {
                            Some(address)
                        }
                        _ => None,
                    };
                    Ok(Some(PqAccount {
                        address,
                        balance_zatoshi: balance.total().into_u64(),
                    }))
                })
                .collect()
        })
        .await
    }

    /// Prepares one payment that spends the account's PQ transparent coins, or pays a PQ
    /// transparent address from its Ironwood notes. The journal for `activity_id` covers
    /// it exactly as it covers an ordinary payment.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn prepare_pq_payment(
        &self,
        activity_id: Option<&str>,
        replacement_txid: Option<&str>,
        from_account: u8,
        source_pool: &str,
        destination: &str,
        amount_zatoshi: u64,
    ) -> Result<PreparedPayment> {
        let (account_index, account_id, params) =
            Self::source_account(&self.account_ids, from_account)?;
        let activity_id = activity_id.map(str::to_owned);
        let replacement_txid = replacement_txid.map(str::to_owned);
        let source_pool = source_pool.to_owned();
        let destination = destination.to_owned();
        let seed = Arc::clone(&self.seed);
        let lightwalletd = self.lightwalletd.clone();
        self.with_db_async(move |db| {
            Box::pin(async move {
                if let Some(activity_id) = &activity_id {
                    let journal = prepared_payment(db, activity_id)?;
                    match journal {
                        Some(prepared) if replacement_txid.as_deref() != Some(&prepared.txid) => {
                            return Ok(prepared);
                        }
                        Some(_) => forget_pq_payment(db, activity_id)?,
                        None => anyhow::ensure!(
                            replacement_txid.is_none(),
                            "replacement authorization has no journal"
                        ),
                    }
                }
                let mut client = CompactTxStreamerClient::connect(lightwalletd).await?;
                let target = nu8_active_at_target(db)?.ok_or_else(|| {
                    anyhow::anyhow!("post-quantum transparent payments need NU8 to be active")
                })?;
                // Holding the wallet for the whole preparation, no other preparation can
                // own an unsigned saved payment now: any is left by an interrupted one.
                cancel_unsigned_pq_payments(db, account_id)?;
                let saved = activity_id
                    .as_deref()
                    .map(|activity_id| saved_pq_payment(db, activity_id, target))
                    .transpose()?
                    .flatten();
                let payment_id = match saved {
                    Some(payment_id) => payment_id,
                    None => {
                        let tip = sync_account(db, &mut client, account_id, &seed, target).await?;
                        let (payment_id, quote) = propose(
                            db,
                            &params,
                            account_id,
                            &source_pool,
                            &destination,
                            target,
                            &tip,
                            PaymentAmount::Exact(
                                Zatoshis::from_u64(amount_zatoshi)
                                    .map_err(|_| anyhow::anyhow!("invalid amount"))?,
                            ),
                        )?;
                        if let Some(activity_id) = &activity_id {
                            remember_pq_payment(db, activity_id, payment_id)?;
                        }
                        let signed = sign(
                            &mut client,
                            &seed,
                            account_index,
                            &source_pool,
                            quote,
                            target,
                        )
                        .await?;
                        db.store_signed_pq_transparent_payment(
                            payment_id,
                            &signed.envelope,
                            &signed.funding,
                        )
                        .map_err(pq_error)?;
                        payment_id
                    }
                };
                let raw = db
                    .pq_transparent_payment_for_broadcast(payment_id, &mut client)
                    .await
                    .map_err(pq_error)?;
                let transaction = Transaction::read(&raw[..], BranchId::Nu8)
                    .context("reading the signed post-quantum payment")?;
                let prepared = Self::serialize_transaction(transaction.txid(), &transaction)?;
                if let Some(activity_id) = &activity_id {
                    journal_prepared(db, activity_id, &prepared)?;
                }
                Ok(prepared)
            })
        })
        .await
    }

    /// The exact fee and maximum of emptying the source into `destination`, from a
    /// proposal the wallet cancels at once.
    pub(crate) async fn pq_quote(
        &self,
        from_account: u8,
        source_pool: &str,
        destination: &str,
    ) -> Result<SendQuote> {
        let (_, account_id, params) = Self::source_account(&self.account_ids, from_account)?;
        let source_pool = source_pool.to_owned();
        let destination = destination.to_owned();
        let seed = Arc::clone(&self.seed);
        let lightwalletd = self.lightwalletd.clone();
        self.with_db_async(move |db| {
            Box::pin(async move {
                let target = nu8_active_at_target(db)?.ok_or_else(|| {
                    anyhow::anyhow!("post-quantum transparent payments need NU8 to be active")
                })?;
                let mut client = CompactTxStreamerClient::connect(lightwalletd).await?;
                let tip = sync_account(db, &mut client, account_id, &seed, target).await?;
                let available = match db
                    .pq_transparent_balance(account_id, ConfirmationsPolicy::MIN)
                    .map_err(pq_error)?
                {
                    PqTransparentBalanceStatus::Complete(balance)
                        if source_pool == "pq_transparent" =>
                    {
                        balance.spendable_value.into_u64()
                    }
                    _ => 0,
                };
                let quote = propose(
                    db,
                    &params,
                    account_id,
                    &source_pool,
                    &destination,
                    target,
                    &tip,
                    PaymentAmount::Max,
                );
                let mut quote = match quote {
                    Ok((payment_id, quote)) => {
                        db.cancel_pq_transparent_payment(payment_id)
                            .map_err(pq_error)?;
                        let fee = quote.fee.into_u64();
                        let max = quote.recipient_value.into_u64();
                        SendQuote {
                            available_zatoshi: if source_pool == "pq_transparent" {
                                available
                            } else {
                                max + fee
                            },
                            fee_zatoshi: fee,
                            max_zatoshi: max,
                            pending_zatoshi: 0,
                            anchor_height: None,
                        }
                    }
                    Err(error) => {
                        let available_zatoshi = match error.downcast_ref() {
                            Some(PaymentError::InsufficientFunds { available, .. }) => *available,
                            Some(PaymentError::AnchorPending { .. }) => available,
                            _ => return Err(error),
                        };
                        SendQuote {
                            available_zatoshi,
                            fee_zatoshi: 0,
                            max_zatoshi: 0,
                            pending_zatoshi: 0,
                            anchor_height: None,
                        }
                    }
                };
                // As in an ordinary quote, Ironwood mined at the tip is reported apart, so
                // a caller can mine its anchor block and quote again.
                if source_pool == "ironwood"
                    && let Some((pending, height)) = Self::tip_receipts(db, account_id, None)?
                {
                    quote.pending_zatoshi = pending;
                    quote.anchor_height = Some(height);
                }
                Ok(quote)
            })
        })
        .await
    }
}

/// How long a payment waits for lightwalletd to index the wallet's tip, which it
/// reaches a poll after Zakura does.
const INDEX_CATCH_UP: Duration = Duration::from_secs(10);

/// Finishes discovery of one account's PQ transparent keys at the wallet's tip,
/// provisioning key 0 from the seed when the wallet asks for it. Returns `None` while
/// lightwalletd has not indexed that tip yet.
async fn try_sync_account(
    db: &mut Db,
    client: &mut CompactTxStreamerClient<Channel>,
    account_id: AccountUuid,
    seed: &SecretVec<u8>,
    target: BlockHeight,
) -> Result<Option<zcash_client_backend::proto::service::BlockId>> {
    loop {
        let sync = match db
            .sync_pq_transparent_account(client, account_id, ConfirmationsPolicy::MIN)
            .await
        {
            Ok(sync) => sync,
            Err(status) if status.code() == tonic::Code::Unavailable => return Ok(None),
            Err(status) => {
                return Err(anyhow::Error::from(status).context("discovering post-quantum coins"));
            }
        };
        match sync {
            PqTransparentSync::Provision(range) => {
                let mut signer = SeedPqSigner::new(seed, &regtest_network(), target)
                    .map_err(|error| anyhow::anyhow!("opening the Bonsai signer: {error}"))?;
                db.provision_pq_transparent_keys(account_id, &mut signer, range)
                    .map_err(pq_error)?;
            }
            PqTransparentSync::Complete(balance) => return Ok(Some(balance.tip)),
        }
    }
}

/// [`try_sync_account`], waiting up to [`INDEX_CATCH_UP`] for lightwalletd to index
/// the wallet's tip. Returns `None` if it still has not.
async fn sync_account_when_indexed(
    db: &mut Db,
    client: &mut CompactTxStreamerClient<Channel>,
    account_id: AccountUuid,
    seed: &SecretVec<u8>,
    target: BlockHeight,
) -> Result<Option<zcash_client_backend::proto::service::BlockId>> {
    let deadline = tokio::time::Instant::now() + INDEX_CATCH_UP;
    loop {
        if let Some(tip) = try_sync_account(db, client, account_id, seed, target).await? {
            return Ok(Some(tip));
        }
        if tokio::time::Instant::now() >= deadline {
            return Ok(None);
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Discovery for a payment, which needs it at the current tip.
async fn sync_account(
    db: &mut Db,
    client: &mut CompactTxStreamerClient<Channel>,
    account_id: AccountUuid,
    seed: &SecretVec<u8>,
    target: BlockHeight,
) -> Result<zcash_client_backend::proto::service::BlockId> {
    sync_account_when_indexed(db, client, account_id, seed, target)
        .await?
        .context("lightwalletd has not indexed the wallet's tip; retry once it catches up")
}

#[allow(clippy::too_many_arguments)]
fn propose(
    db: &mut Db,
    params: &LocalNetwork,
    account_id: AccountUuid,
    source_pool: &str,
    destination: &str,
    target: BlockHeight,
    tip: &zcash_client_backend::proto::service::BlockId,
    amount: PaymentAmount,
) -> Result<(Uuid, QuotedPayment)> {
    let rule = FeeRule::standard();
    let underfunded = |db: &mut Db, error: SqliteClientError| -> anyhow::Error {
        if !is_insufficient(&error) {
            return pq_error(error);
        }
        match insufficient_funds(db, account_id, source_pool, amount) {
            Ok(error) => error,
            Err(error) => error,
        }
    };
    match source_pool {
        "ironwood" => {
            let recipient = Destination::from_payment_address(params, target, destination)
                .map_err(|error| anyhow::anyhow!("invalid destination address: {error:?}"))?
                .filter(|recipient| matches!(recipient, Destination::PqTransparent(_)))
                .context("an Ironwood payment through this path must pay a post-quantum address")?;
            db.propose_ironwood_payment(
                account_id,
                tip,
                &recipient,
                amount,
                ConfirmationsPolicy::MIN,
                &rule,
            )
            .map_err(|error| underfunded(db, error))
        }
        "pq_transparent" => {
            let recipient = match Destination::from_payment_address(params, target, destination)
                .map_err(|error| anyhow::anyhow!("invalid destination address: {error:?}"))?
            {
                Some(recipient) => recipient,
                None => {
                    let decoded = Address::decode(params, destination)
                        .context("invalid destination address")?;
                    let Address::Unified(unified) = &decoded else {
                        bail!("invalid destination address");
                    };
                    let address = *unified
                        .orchard()
                        .context("a shielded destination needs an Ironwood receiver")?;
                    Destination::Ironwood {
                        network: params.network_type(),
                        address,
                        ovk: None,
                        user_address: Some(decoded.to_zcash_address(params)),
                    }
                }
            };
            db.propose_pq_transparent_spend(
                account_id,
                tip,
                vec![],
                &recipient,
                amount,
                ConfirmationsPolicy::MIN,
                &rule,
            )
            .map_err(|error| underfunded(db, error))
        }
        _ => bail!("post-quantum transparent payments spend the ironwood or pq_transparent pool"),
    }
}

/// Names the deficit of an underfunded payment, or, for Ironwood mined at the tip that
/// one more block would make spendable, the height the payment waits for, exactly as
/// an ordinary Ironwood payment reports it.
fn insufficient_funds(
    db: &mut Db,
    account_id: AccountUuid,
    source_pool: &str,
    amount: PaymentAmount,
) -> Result<anyhow::Error> {
    let requested = match amount {
        PaymentAmount::Exact(value) => value.into_u64(),
        PaymentAmount::Max => 0,
    };
    let required = requested.saturating_add(PQ_FEE_ALLOWANCE_ZATOSHI);
    let available = if source_pool == "pq_transparent" {
        match db
            .pq_transparent_balance(account_id, ConfirmationsPolicy::MIN)
            .map_err(pq_error)?
        {
            PqTransparentBalanceStatus::Complete(balance) => balance.spendable_value.into_u64(),
            _ => 0,
        }
    } else {
        let available = db
            .get_wallet_summary(ConfirmationsPolicy::MIN)?
            .and_then(|summary| {
                summary
                    .account_balances()
                    .get(&account_id)
                    .map(|balance| balance.ironwood_balance().spendable_value().into_u64())
            })
            .unwrap_or(0);
        if let Some(height) =
            RealWallet::pending_anchor_height(db, account_id, available, required, None)?
        {
            return Ok(PaymentError::AnchorPending { height }.into());
        }
        available
    };
    Ok(PaymentError::InsufficientFunds {
        available,
        required: required.max(available.saturating_add(1)),
    }
    .into())
}

struct SignedPayment {
    envelope: Vec<u8>,
    funding: Vec<Transaction>,
}

/// Proves and signs the Ironwood spends, or signs the PQ inputs after reading the
/// transactions that created them.
async fn sign(
    client: &mut CompactTxStreamerClient<Channel>,
    seed: &SecretVec<u8>,
    account_index: u8,
    source_pool: &str,
    quote: QuotedPayment,
    target: BlockHeight,
) -> Result<SignedPayment> {
    let mut pczt = quote.pczt;
    let mut funding = Vec::new();
    if source_pool == "pq_transparent" {
        let mut txids: Vec<_> = pczt
            .pq_transparent()
            .inputs()
            .iter()
            .map(|input| *input.prevout_txid())
            .collect();
        txids.sort();
        txids.dedup();
        for txid in txids {
            let raw = client
                .get_transaction(zcash_client_backend::proto::service::TxFilter {
                    block: None,
                    index: 0,
                    hash: txid.as_ref().to_vec(),
                })
                .await
                .context("reading a post-quantum coin's funding transaction")?
                .into_inner();
            let height = u32::try_from(raw.height)
                .ok()
                .filter(|height| *height > 0)
                .context("a post-quantum coin's funding transaction is not mined")?;
            funding.push(
                Transaction::read(
                    &raw.data[..],
                    BranchId::for_height(&regtest_network(), height.into()),
                )
                .context("parsing a post-quantum coin's funding transaction")?,
            );
        }
        pczt.verify_spent_coins(&funding)
            .map_err(|error| anyhow::anyhow!("checking post-quantum coins: {error:?}"))?;
        let seed = SecretVec::new(seed.expose_secret().clone());
        pczt = tokio::task::spawn_blocking(move || {
            finalize_and_prove(&mut pczt)?;
            sign_pq_inputs(&mut pczt, &seed, target)?;
            Ok::<_, anyhow::Error>(pczt)
        })
        .await
        .context("Bonsai signer stopped")??;
    } else {
        let seed = seed.expose_secret().clone();
        pczt = tokio::task::spawn_blocking(move || {
            let usk = UnifiedSpendingKey::from_seed(
                &regtest_network(),
                &seed,
                zip32_account(account_index)?,
            )
            .map_err(|error| anyhow::anyhow!("deriving spending key: {error:?}"))?;
            finalize_and_prove(&mut pczt)?;
            let ask = orchard::keys::SpendAuthorizingKey::from(usk.orchard());
            pczt.sign_ironwood(&ask)
                .map_err(|error| anyhow::anyhow!("signing Ironwood spends: {error:?}"))?;
            Ok::<_, anyhow::Error>(pczt)
        })
        .await
        .context("Ironwood prover stopped")??;
    }
    Ok(SignedPayment {
        envelope: pczt.serialize(),
        funding,
    })
}

/// Cancels the account's unsigned saved payments. Only an interrupted preparation
/// leaves one, and each holds its inputs until it would expire.
fn cancel_unsigned_pq_payments(db: &mut Db, account_id: AccountUuid) -> Result<()> {
    let unsigned = db.transactionally_with_extension::<_, _, anyhow::Error>(|_, ext| {
        let ids: Option<String> = ext.query_row(
            "SELECT group_concat(hex(p.id), ',') FROM pq_transparent_proposals p
             JOIN accounts a ON a.id = p.account_id
             WHERE a.uuid = ?1 AND p.signed_tx IS NULL",
            [account_id.expose_uuid()],
            |row| row.get(0),
        )?;
        ids.iter()
            .flat_map(|ids| ids.split(','))
            .map(|id| Uuid::from_slice(&hex::decode(id)?).context("invalid saved payment id"))
            .collect::<Result<Vec<_>>>()
    })?;
    for id in unsigned {
        db.cancel_pq_transparent_payment(id).map_err(pq_error)?;
    }
    Ok(())
}

/// The signed payment an interrupted attempt saved for `activity_id`. An expired one was
/// never journaled, so never broadcast, and the wallet refuses it: prepare another.
fn saved_pq_payment(db: &mut Db, activity_id: &str, target: BlockHeight) -> Result<Option<Uuid>> {
    db.transactionally_with_extension::<_, _, anyhow::Error>(|_, ext| {
        let saved: Option<Vec<u8>> = ext
            .query_row(
                "SELECT m.payment_id FROM ext_ths_pq_payments m
                 JOIN pq_transparent_proposals p ON p.id = m.payment_id
                 WHERE m.activity_id = ?1 AND p.signed_tx IS NOT NULL
                   AND (p.expiry_height = 0 OR p.expiry_height >= ?2)",
                rusqlite::params![activity_id, u32::from(target)],
                |row| row.get(0),
            )
            .optional()?;
        saved
            .map(|id| Uuid::from_slice(&id).context("invalid saved payment id"))
            .transpose()
    })
}

fn remember_pq_payment(db: &mut Db, activity_id: &str, payment_id: Uuid) -> Result<()> {
    db.transactionally_with_extension::<_, _, anyhow::Error>(|_, ext| {
        ext.execute(
            "INSERT INTO ext_ths_pq_payments(activity_id, payment_id) VALUES(?1, ?2)
             ON CONFLICT(activity_id) DO UPDATE SET payment_id = excluded.payment_id",
            rusqlite::params![activity_id, payment_id.as_bytes().to_vec()],
        )?;
        Ok(())
    })
}

fn forget_pq_payment(db: &mut Db, activity_id: &str) -> Result<()> {
    db.transactionally_with_extension::<_, _, anyhow::Error>(|_, ext| {
        ext.execute(
            "DELETE FROM ext_ths_pq_payments WHERE activity_id = ?1",
            [activity_id],
        )?;
        Ok(())
    })
}

fn journal_prepared(db: &mut Db, activity_id: &str, prepared: &PreparedPayment) -> Result<()> {
    db.transactionally_with_extension::<_, _, anyhow::Error>(|_, ext| {
        ext.execute(
            "INSERT INTO ext_tsz_prepared_payments(activity_id,txid,raw_transaction,expiry_height)
             VALUES(?1,?2,?3,?4)
             ON CONFLICT(activity_id) DO UPDATE SET
               txid=excluded.txid,
               raw_transaction=excluded.raw_transaction,
               expiry_height=excluded.expiry_height",
            rusqlite::params![
                activity_id,
                prepared.txid,
                prepared.raw_transaction,
                prepared.expiry_height
            ],
        )?;
        Ok(())
    })
}

#[cfg(test)]
#[path = "../../tests/unit/wallet/pq/tests.rs"]
mod tests;
