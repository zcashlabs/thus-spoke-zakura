use super::*;

#[derive(Debug, thiserror::Error)]
pub enum PaymentError {
    #[error(
        "insufficient spendable funds (have {}, need {} including fees)",
        format_zec(*available),
        format_zec(*required)
    )]
    InsufficientFunds { available: u64, required: u64 },
    #[error("faucet treasury remains insufficient after replenishment")]
    TreasuryExhausted,
    #[error("memos can only be sent to the ironwood pool; transparent outputs cannot carry a memo")]
    TransparentMemo,
    #[error("wallet requires reconciliation before constructing a payment")]
    ScanRequired,
    #[error("wallet funds need the chain to reach height {height} before a shielded spend")]
    AnchorPending { height: u64 },
}

/// Spendable balance, fee, and maximum sendable amount for emptying one pool.
#[derive(Serialize)]
pub struct SendQuote {
    pub available_zatoshi: u64,
    pub fee_zatoshi: u64,
    pub max_zatoshi: u64,
    /// Ironwood value mined at the tip. It is not in `max_zatoshi` because it
    /// has no anchor yet, and becomes spendable once the chain reaches
    /// `anchor_height`.
    pub pending_zatoshi: u64,
    pub anchor_height: Option<u64>,
}

fn format_zec(zatoshi: u64) -> String {
    let whole = zatoshi / ZATOSHIS_PER_ZEC;
    let fraction = zatoshi % ZATOSHIS_PER_ZEC;
    if fraction == 0 {
        format!("{whole} ZEC")
    } else {
        format!(
            "{whole}.{} ZEC",
            format!("{fraction:08}").trim_end_matches('0')
        )
    }
}

/// Database capabilities the send proposal paths share; a single bound keeps
/// `propose_send` and `quote` from drifting apart.
pub(super) trait ProposalDb:
    WalletWrite
    + InputSource<Error = <Self as WalletRead>::Error, NoteRef: Copy + Eq + Ord + std::fmt::Display>
    + WalletRead<
        AccountId = <Self as InputSource>::AccountId,
        Error: std::error::Error + Send + Sync + 'static,
    >
{
}

impl<T> ProposalDb for T
where
    T: WalletWrite
        + InputSource<Error = <T as WalletRead>::Error>
        + WalletRead<AccountId = <T as InputSource>::AccountId>,
    <T as InputSource>::NoteRef: Copy + Eq + Ord + std::fmt::Display,
    <T as WalletRead>::Error: std::error::Error + Send + Sync + 'static,
{
}

/// Share of a block one fixed transparent send may fill with inputs (the selector's default).
const TRANSPARENT_BLOCK_SPACE_PERCENT: u32 = 10;

/// The most transparent inputs that share allows at the standard P2PKH input size (1,333). Fixed
/// sends and the Max quote use the same bound, so a fragmented balance never quotes more than a
/// Send can spend.
const MAX_TRANSPARENT_INPUTS: usize = zcash_protocol::constants::MAX_BLOCK_BYTES
    * TRANSPARENT_BLOCK_SPACE_PERCENT as usize
    / 100
    / zcash_primitives::transaction::fees::zip317::P2PKH_STANDARD_INPUT_SIZE;

/// One recipient of a prepared send.
#[derive(Debug, Clone)]
pub struct SendPayment {
    pub destination: String,
    pub amount_zatoshi: u64,
    pub memo: Option<MemoBytes>,
}

impl RealWallet {
    pub(super) fn pending_anchor_height<DbT>(
        db: &DbT,
        account_id: <DbT as InputSource>::AccountId,
        available: u64,
        required: u64,
        only_txid: Option<&str>,
    ) -> Result<Option<u64>>
    where
        DbT: ProposalDb,
    {
        let Some((pending, anchor_height)) = Self::tip_receipts(db, account_id, only_txid)? else {
            return Ok(None);
        };
        let potential = available
            .checked_add(pending)
            .context("available Ironwood balance exceeds the maximum money supply")?;
        Ok((potential >= required).then_some(anchor_height))
    }

    /// Ironwood value mined at the tip, which the current anchor cannot spend,
    /// and the height that makes it spendable. `None` when there is none.
    pub(super) fn tip_receipts<DbT>(
        db: &DbT,
        account_id: <DbT as InputSource>::AccountId,
        only_txid: Option<&str>,
    ) -> Result<Option<(u64, u64)>>
    where
        DbT: ProposalDb,
    {
        let Some((target, anchor)) =
            db.get_target_and_anchor_heights(ConfirmationsPolicy::MIN.trusted())?
        else {
            return Ok(None);
        };
        let tip = BlockHeight::from(target).saturating_sub(1);
        if tip <= anchor {
            return Ok(None);
        }
        // The SDK excludes locked or reserved notes. Only a receipt actually
        // mined at this tip can become spendable after one more anchor block;
        // unmined or orphaned credits must not defer an insufficient send.
        let notes = db.select_unspent_notes(
            account_id,
            &[ShieldedPool::Ironwood],
            target,
            &[],
            LockFilter::Policy(&LockedInputPolicy::Exclude),
        )?;
        let pending = notes
            .ironwood()
            .iter()
            .filter(|note| {
                note.mined_height() == Some(tip)
                    && only_txid.is_none_or(|txid| note.txid().to_string() == txid)
            })
            .try_fold(0_u64, |total, note| {
                total.checked_add(note.note().value().inner())
            })
            .context("pending Ironwood balance exceeds the maximum money supply")?;
        Ok((pending > 0).then_some((pending, u64::from(u32::from(tip)) + 1)))
    }

    pub(crate) async fn startup_anchor_height(&self, funding_txid: &str) -> Result<Option<u64>> {
        let account_id = self.account_ids[0];
        let funding_txid = funding_txid.to_owned();
        self.with_db(move |db| {
            Self::pending_anchor_height(db, account_id, 0, 1, Some(&funding_txid))
        })
        .await
    }

    /// Builds the proposal a send would use, without signing or broadcasting.
    fn propose_send<DbT>(
        db: &mut DbT,
        params: &LocalNetwork,
        account_id: <DbT as InputSource>::AccountId,
        source_pool: &str,
        recipient: &Address,
        amount: Zatoshis,
        memo: Option<MemoBytes>,
    ) -> Result<Proposal<StandardFeeRule, <DbT as InputSource>::NoteRef>>
    where
        DbT: ProposalDb,
    {
        Self::propose_payments(
            db,
            params,
            account_id,
            source_pool,
            vec![(recipient.clone(), amount, memo)],
        )
    }

    /// Builds one proposal that pays every recipient in a single transaction.
    fn propose_payments<DbT>(
        db: &mut DbT,
        params: &LocalNetwork,
        account_id: <DbT as InputSource>::AccountId,
        source_pool: &str,
        payments: Vec<(Address, Zatoshis, Option<MemoBytes>)>,
    ) -> Result<Proposal<StandardFeeRule, <DbT as InputSource>::NoteRef>>
    where
        DbT: ProposalDb,
    {
        let policy = match source_pool {
            "transparent" => SpendPolicy::shielded_pools([])
                .with_transparent(TransparentSpendPolicy::any_account_addr()),
            // The standard address helper permits every shielded pool. A fixed
            // send must restrict inputs to the same source pool as its quote.
            "ironwood" => SpendPolicy::shielded_pools([ShieldedPool::Ironwood]),
            _ => bail!("source pool must be transparent, ironwood or pq_transparent"),
        };
        let request = TransactionRequest::new(
            payments
                .into_iter()
                .map(|(recipient, amount, memo)| {
                    Payment::new(
                        recipient.to_zcash_address(params),
                        Some(amount),
                        memo,
                        None,
                        None,
                        vec![],
                    )
                })
                .collect::<Result<Vec<_>, _>>()?,
        )?;
        let selector = GreedyInputSelector::<DbT>::new()
            .with_shielding_block_space_percent(TRANSPARENT_BLOCK_SPACE_PERCENT);
        let change = SingleOutputChangeStrategy::<DbT>::new(
            StandardFeeRule::Zip317,
            None,
            ShieldedPool::Ironwood,
            DustOutputPolicy::default(),
        );
        match propose_transfer::<_, _, _, _, Infallible>(
            db,
            params,
            account_id,
            &selector,
            &change,
            request,
            ConfirmationsPolicy::MIN,
            &policy,
            None,
            None,
        ) {
            Ok(proposal) => Ok(proposal),
            Err(WalletError::InsufficientFunds {
                available,
                required,
            }) => {
                let (available, required) = (u64::from(available), u64::from(required));
                let available = if source_pool == "transparent" {
                    Self::transparent_spendable(db, account_id)?
                } else {
                    available
                };
                if source_pool == "ironwood"
                    && let Some(height) =
                        Self::pending_anchor_height(db, account_id, available, required, None)?
                {
                    return Err(PaymentError::AnchorPending { height }.into());
                }
                Err(PaymentError::InsufficientFunds {
                    available,
                    required,
                }
                .into())
            }
            Err(WalletError::ScanRequired) => Err(PaymentError::ScanRequired.into()),
            Err(error) => Err(anyhow::anyhow!(
                "proposing {source_pool} transaction: {error}"
            )),
        }
    }

    fn send_input(
        account_ids: &[AccountUuid],
        from_account: u8,
        destination: &str,
    ) -> Result<(u8, AccountUuid, LocalNetwork, Address)> {
        let (account_index, account_id, params) = Self::source_account(account_ids, from_account)?;
        let recipient =
            Address::decode(&params, destination).context("invalid destination address")?;
        Ok((account_index, account_id, params, recipient))
    }

    pub(super) fn source_account(
        account_ids: &[AccountUuid],
        from_account: u8,
    ) -> Result<(u8, AccountUuid, LocalNetwork)> {
        let account_index = from_account
            .checked_sub(1)
            .context("invalid source account")?;
        let account_id = *account_ids
            .get(account_index as usize)
            .context("source account does not exist")?;
        Ok((account_index, account_id, regtest_network()))
    }

    pub(super) fn serialize_transaction(
        txid: TxId,
        transaction: &Transaction,
    ) -> Result<PreparedPayment> {
        let mut raw_transaction = vec![];
        transaction.write(&mut raw_transaction)?;
        Ok(PreparedPayment {
            txid: txid.to_string(),
            raw_transaction,
            expiry_height: u64::from(u32::from(transaction.expiry_height())),
        })
    }

    fn build_and_serialize<DbT, N>(
        db: &mut DbT,
        params: &LocalNetwork,
        usk: UnifiedSpendingKey,
        proposal: &Proposal<StandardFeeRule, N>,
        build_label: &str,
        missing_transaction: &'static str,
    ) -> Result<PreparedPayment>
    where
        DbT: WalletWrite + WalletCommitmentTrees,
        <DbT as WalletRead>::Error: std::error::Error + Send + Sync + 'static,
        <DbT as WalletCommitmentTrees>::Error: std::fmt::Display,
        N: std::fmt::Display,
    {
        let prover = LocalTxProver::bundled();
        let txids = create_proposed_transactions::<_, _, Infallible, _, Infallible, _>(
            db,
            params,
            &prover,
            &prover,
            &SpendingKeys::from_unified_spending_key(usk),
            OvkPolicy::Sender,
            proposal,
            None,
        )
        .map_err(|error| anyhow::anyhow!("building {build_label}: {error}"))?;
        let txid = *txids.first();
        let transaction = db.get_transaction(txid)?.context(missing_transaction)?;
        Self::serialize_transaction(txid, &transaction)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn prepare<T, F>(
        &self,
        activity_id: Option<&str>,
        replacement_txid: Option<&str>,
        seed_hex: &str,
        from_account: u8,
        source_pool: &str,
        destination: &str,
        amount: u64,
        memo: Option<MemoBytes>,
        record: F,
    ) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(PreparedPayment) -> Result<T> + Send + 'static,
    {
        self.prepare_payments(
            activity_id,
            replacement_txid,
            seed_hex,
            from_account,
            source_pool,
            vec![SendPayment {
                destination: destination.to_owned(),
                amount_zatoshi: amount,
                memo,
            }],
            record,
        )
        .await
    }

    /// Prepares one transaction that pays every recipient. A journal entry for
    /// `activity_id` covers the whole transaction, as it does for one recipient.
    #[allow(clippy::too_many_arguments)]
    pub async fn prepare_payments<T, F>(
        &self,
        activity_id: Option<&str>,
        replacement_txid: Option<&str>,
        seed_hex: &str,
        from_account: u8,
        source_pool: &str,
        payments: Vec<SendPayment>,
        record: F,
    ) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(PreparedPayment) -> Result<T> + Send + 'static,
    {
        if source_pool == "pq_transparent"
            || payments
                .iter()
                .any(|payment| pq::is_pq_destination(&payment.destination))
        {
            let [payment] = &payments[..] else {
                bail!("a post-quantum transparent payment pays exactly one recipient");
            };
            if payment.memo.is_some() {
                return Err(PaymentError::TransparentMemo.into());
            }
            let prepared = self
                .prepare_pq_payment(
                    activity_id,
                    replacement_txid,
                    from_account,
                    source_pool,
                    &payment.destination,
                    payment.amount_zatoshi,
                )
                .await?;
            return record(prepared);
        }
        let activity_id = activity_id.map(str::to_owned);
        let replacement_txid = replacement_txid.map(str::to_owned);
        let seed_hex = seed_hex.to_owned();
        let source_pool = source_pool.to_owned();
        let account_ids = self.account_ids.clone();
        self.with_db(move |db| {
            let prepared = Self::prepare_in(
                db,
                &account_ids,
                activity_id.as_deref(),
                replacement_txid.as_deref(),
                &seed_hex,
                from_account,
                &source_pool,
                payments,
            )?;
            record(prepared)
        })
        .await
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_in(
        db: &mut Db,
        account_ids: &[AccountUuid],
        activity_id: Option<&str>,
        replacement_txid: Option<&str>,
        seed_hex: &str,
        from_account: u8,
        source_pool: &str,
        payments: Vec<SendPayment>,
    ) -> Result<PreparedPayment> {
        let journal = activity_id
            .map(|id| prepared_payment(db, id))
            .transpose()?
            .flatten();
        if let Some(prepared) = journal {
            if replacement_txid != Some(prepared.txid.as_str()) {
                return Ok(prepared);
            }
        } else {
            anyhow::ensure!(
                replacement_txid.is_none(),
                "replacement authorization has no journal"
            );
        }
        let (account_index, account_id, params) = Self::source_account(account_ids, from_account)?;
        let payments = payments
            .into_iter()
            .map(|payment| {
                let recipient = Address::decode(&params, &payment.destination)
                    .context("invalid destination address")?;
                if payment.memo.is_some()
                    && matches!(recipient, Address::Transparent(_) | Address::Tex(_))
                {
                    return Err(PaymentError::TransparentMemo.into());
                }
                let amount = Zatoshis::from_u64(payment.amount_zatoshi)
                    .map_err(|_| anyhow::anyhow!("invalid amount"))?;
                Ok((recipient, amount, payment.memo))
            })
            .collect::<Result<Vec<_>>>()?;
        let proposal =
            Self::propose_payments(&mut *db, &params, account_id, source_pool, payments)?;
        let seed = hex::decode(seed_hex)?;
        let usk = UnifiedSpendingKey::from_seed(
            &params,
            &seed,
            zip32::AccountId::try_from(u32::from(account_index))
                .map_err(|_| anyhow::anyhow!("invalid account index"))?,
        )
        .map_err(|e| anyhow::anyhow!("deriving spending key: {e:?}"))?;
        db.transactionally_with_extension::<_, _, anyhow::Error>(|wallet, ext| {
            let prepared = Self::build_and_serialize(
                wallet,
                &params,
                usk,
                &proposal,
                "transaction",
                "built transaction was not stored",
            )?;
            if let Some(activity_id) = activity_id {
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
            }
            Ok(prepared)
        })
    }

    /// Returns the exact fee and maximum spendable amount for emptying a pool.
    pub async fn send_quote(
        &self,
        from_account: u8,
        source_pool: &str,
        destination: &str,
    ) -> Result<SendQuote> {
        if source_pool == "pq_transparent" || pq::is_pq_destination(destination) {
            return self.pq_quote(from_account, source_pool, destination).await;
        }
        let (_, account_id, params, recipient) =
            Self::send_input(&self.account_ids, from_account, destination)?;
        let source_pool = source_pool.to_owned();
        self.with_db(move |db| Self::quote(db, &params, account_id, &source_pool, &recipient))
            .await
    }

    fn transparent_spendable<DbT>(
        db: &mut DbT,
        account_id: <DbT as InputSource>::AccountId,
    ) -> Result<u64>
    where
        DbT: ProposalDb,
    {
        let (target_height, _) = db
            .get_target_and_anchor_heights(ConfirmationsPolicy::MIN.trusted())?
            .ok_or_else(|| anyhow::Error::new(PaymentError::ScanRequired))?;
        db.select_spendable_transparent_outputs(
            account_id,
            target_height,
            ConfirmationsPolicy::MIN,
            CoinbaseFilter::NonCoinbaseOnly,
            None,
            TargetValue::AllFunds(MaxSpendMode::MaxSpendable),
            MAX_TRANSPARENT_INPUTS,
            &StandardFeeRule::Zip317,
            LockFilter::Policy(&LockedInputPolicy::Exclude),
        )?
        .into_iter()
        .try_fold(0u64, |total, utxo| {
            total.checked_add(u64::from(utxo.value()))
        })
        .context("transparent balance exceeds the maximum money supply")
    }

    fn quote<DbT>(
        db: &mut DbT,
        params: &LocalNetwork,
        account_id: <DbT as InputSource>::AccountId,
        source_pool: &str,
        recipient: &Address,
    ) -> Result<SendQuote>
    where
        DbT: ProposalDb,
    {
        if source_pool == "ironwood" {
            let quote = match propose_send_max_transfer::<_, _, _, Infallible>(
                db,
                params,
                account_id,
                &[ShieldedPool::Ironwood],
                &StandardFeeRule::Zip317,
                recipient.to_zcash_address(params),
                None,
                MaxSpendMode::MaxSpendable,
                ConfirmationsPolicy::MIN,
                &LockedInputPolicy::Exclude,
                None,
            ) {
                Ok(proposal) => {
                    let fee = proposal
                        .steps()
                        .iter()
                        .try_fold(0u64, |total, step| {
                            total.checked_add(u64::from(step.balance().fee_required()))
                        })
                        .context("transaction fee exceeds the maximum money supply")?;
                    let max = u64::from(
                        proposal
                            .steps()
                            .first()
                            .transaction_request()
                            .payments()
                            .values()
                            .next()
                            .and_then(|payment| payment.amount())
                            .unwrap_or(Zatoshis::ZERO),
                    );
                    SendQuote {
                        available_zatoshi: max + fee,
                        fee_zatoshi: fee,
                        max_zatoshi: max,
                        pending_zatoshi: 0,
                        anchor_height: None,
                    }
                }
                Err(WalletError::InsufficientFunds {
                    available,
                    required,
                }) => SendQuote {
                    available_zatoshi: u64::from(available),
                    fee_zatoshi: u64::from(required).saturating_sub(1),
                    max_zatoshi: 0,
                    pending_zatoshi: 0,
                    anchor_height: None,
                },
                Err(WalletError::ScanRequired) => {
                    return Err(anyhow::Error::new(PaymentError::ScanRequired));
                }
                Err(error) => return Err(anyhow::anyhow!("proposing max spend: {error}")),
            };
            // The send-max proposal only sees notes the current anchor can
            // spend. Report a tip receipt separately, so a caller can wait for
            // or mine the anchor block and quote again instead of sending short.
            let (pending_zatoshi, anchor_height) = match Self::tip_receipts(db, account_id, None)? {
                Some((pending, height)) => (pending, Some(height)),
                None => (0, None),
            };
            Ok(SendQuote {
                pending_zatoshi,
                anchor_height,
                ..quote
            })
        } else if source_pool == "transparent" {
            let spendable = Self::transparent_spendable(db, account_id)?;
            // There is no send-max proposal for transparent inputs, but the
            // failed proposal still reports the fee for spending them all.
            let probe_amount = spendable.max(1);
            let probe = Self::propose_send(
                db,
                params,
                account_id,
                source_pool,
                recipient,
                Zatoshis::from_u64(probe_amount).map_err(|_| anyhow::anyhow!("invalid amount"))?,
                None,
            );
            match probe {
                Err(error) => match error.downcast_ref() {
                    Some(PaymentError::InsufficientFunds { required, .. }) => {
                        let fee = required.saturating_sub(probe_amount);
                        Ok(SendQuote {
                            available_zatoshi: spendable,
                            fee_zatoshi: fee,
                            max_zatoshi: spendable.saturating_sub(fee),
                            pending_zatoshi: 0,
                            anchor_height: None,
                        })
                    }
                    _ => Err(error),
                },
                Ok(_) => bail!("a send of the entire balance proposed cleanly"),
            }
        } else {
            bail!("source pool must be transparent, ironwood or pq_transparent")
        }
    }
}

#[cfg(test)]
#[path = "../../tests/unit/wallet/payments/tests.rs"]
mod tests;

impl RealWallet {
    pub(crate) async fn prepare_shield_coinbase(
        &self,
        seed_hex: &str,
        treasury_account: u8,
        from: &str,
        to: &str,
        minimum_net: u64,
        replacement_txid: Option<&str>,
    ) -> Result<PreparedPayment> {
        if treasury_account != crate::db::TREASURY_ACCOUNT_ID {
            bail!("coinbase shielding requires the treasury account");
        }
        let replacement_txid = replacement_txid.map(str::to_owned);
        let seed_hex = seed_hex.to_owned();
        let from = from.to_owned();
        let to = to.to_owned();
        let prepared = self
            .with_db(move |db| {
                if let Some(prepared) = prepared_payment(db, TREASURY_SHIELDING_JOURNAL_ID)? {
                    if replacement_txid.as_deref() != Some(prepared.txid.as_str()) {
                        return Ok(prepared);
                    }
                } else {
                    anyhow::ensure!(
                        replacement_txid.is_none(),
                        "shielding replacement authorization has no journal"
                    );
                }
                let params = regtest_network();
                let from =
                    match Address::decode(&params, &from).context("invalid treasury address")? {
                        Address::Transparent(address) => address,
                        _ => bail!("treasury address is not transparent"),
                    };
                let to = Address::decode(&params, &to)
                    .context("invalid shielding address")?
                    .to_zcash_address(&params);
                let threshold = Zatoshis::from_u64(minimum_net)
                    .map_err(|_| anyhow::anyhow!("invalid shielding threshold"))?;
                // Existing wallets may already hold thousands of rewards. Grow the SDK's
                // input cap only until its fee-aware proposal covers this payment.
                let mut limit = Some(1);
                let proposal = loop {
                    match propose_shielding_coinbase::<_, _, _, _, Infallible>(
                        &mut *db,
                        &params,
                        &GreedyInputSelector::new(),
                        &StandardFeeRule::Zip317,
                        threshold,
                        &[from],
                        to.clone(),
                        None,
                        limit,
                        None,
                    ) {
                        Ok(proposal) => break proposal,
                        Err(WalletError::InsufficientFunds { .. }) if limit.is_some() => {
                            limit = limit.filter(|value| *value < 2048).map(|value| value * 2);
                        }
                        Err(WalletError::InsufficientFunds { .. } | WalletError::ScanRequired) => {
                            return Err(anyhow::Error::new(PaymentError::TreasuryExhausted));
                        }
                        Err(error) => {
                            return Err(anyhow::anyhow!("proposing coinbase shielding: {error}"));
                        }
                    }
                };
                let seed = hex::decode(seed_hex)?;
                let account_index = treasury_account
                    .checked_sub(1)
                    .context("invalid treasury account")?;
                let usk = UnifiedSpendingKey::from_seed(
                    &params,
                    &seed,
                    zip32::AccountId::try_from(u32::from(account_index))
                        .map_err(|_| anyhow::anyhow!("invalid treasury account"))?,
                )
                .map_err(|e| anyhow::anyhow!("deriving treasury key: {e:?}"))?;
                db.transactionally_with_extension::<_, _, anyhow::Error>(|wallet, ext| {
                    let prepared = Self::build_and_serialize(
                        wallet,
                        &params,
                        usk,
                        &proposal,
                        "shielding transaction",
                        "shielding transaction was not stored",
                    )?;
                    ext.execute(
                        "INSERT INTO ext_tsz_prepared_payments(activity_id,txid,raw_transaction,expiry_height)
                         VALUES(?1,?2,?3,?4)
                         ON CONFLICT(activity_id) DO UPDATE SET
                           txid=excluded.txid,
                           raw_transaction=excluded.raw_transaction,
                           expiry_height=excluded.expiry_height",
                        rusqlite::params![
                            TREASURY_SHIELDING_JOURNAL_ID,
                            prepared.txid,
                            prepared.raw_transaction,
                            prepared.expiry_height
                        ],
                    )?;
                    Ok(prepared)
                })
            })
            .await?;
        Ok(prepared)
    }
}
