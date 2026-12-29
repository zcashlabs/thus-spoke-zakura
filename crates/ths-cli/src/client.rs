use crate::{
    intents::IntentJournal,
    runtime::{Endpoints, InstanceName, Runtime, container_running, prefix},
};
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Deserialize, Serialize)]
pub(crate) struct MiningJob {
    pub(crate) id: String,
    pub(crate) requested_blocks: u32,
    pub(crate) completed_blocks: u32,
    pub(crate) state: MiningJobState,
    pub(crate) error: Option<String>,
    pub(crate) progress_uncertain: bool,
    // Older servers may omit this; treat it the same as "not completed yet".
    #[serde(default)]
    pub(crate) hashes: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MiningJobState {
    Mining,
    Syncing,
    Completed,
    Failed,
}

/// `--json` output for `mine`. Keeps the `blocks`/`hashes` fields and meaning
/// from the legacy endpoint's successful output, alongside the job API's
/// richer state so a partial or failed job is not just a bare error string.
#[derive(Debug, Serialize)]
struct MineOutput {
    id: String,
    blocks: u32,
    requested_blocks: u32,
    state: MiningJobState,
    error: Option<String>,
    progress_uncertain: bool,
    hashes: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, Serialize)]
struct FaucetResult {
    address: String,
    amount_zatoshi: u64,
    txid: String,
    block_hash: Option<String>,
    #[serde(default = "confirmed_status")]
    status: String,
    #[serde(default)]
    last_error: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
struct ChainTip {
    height: u64,
    hash: String,
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct ChainChangeResult {
    depth: u32,
    old_tip: ChainTip,
    new_tip: ChainTip,
    removed_hashes: Vec<String>,
    replacement_hashes: Vec<String>,
    retained_txids: Vec<String>,
    failed_transactions: Vec<TransactionFailure>,
}

#[derive(Debug, Deserialize, Serialize)]
struct TransactionFailure {
    txid: String,
    error: String,
}

pub(crate) fn change_chain(
    dashboard: &str,
    client: &reqwest::blocking::Client,
    operation: &str,
    depth: u32,
    keep_txs: bool,
) -> Result<ChainChangeResult> {
    let body = if operation == "reorg" {
        serde_json::json!({"depth": depth, "keep_txs": keep_txs})
    } else {
        serde_json::json!({"depth": depth})
    };
    client
        .post(format!("{dashboard}/api/v1/{operation}"))
        .json(&body)
        .send()
        .map_err(anyhow::Error::from)
        .and_then(decode_response)
        .context("chain operation failed; inspect the current tip before retrying")
}

pub(crate) fn render_chain_change(
    result: &ChainChangeResult,
    name: &InstanceName,
    operation: &str,
    json: bool,
) -> Result<String> {
    if json {
        return Ok(serde_json::to_string_pretty(result)?);
    }
    let action = if operation == "reorg" {
        "Reorganized"
    } else {
        "Rolled back"
    };
    let mut output = format!(
        "{action} {} blocks on {name}.\nNew tip: {} ({})",
        result.depth, result.new_tip.height, result.new_tip.hash
    );
    for failure in &result.failed_transactions {
        output.push_str(&format!(
            "\nNot retained: {}: {}",
            failure.txid, failure.error
        ));
    }
    Ok(output)
}

fn confirmed_status() -> String {
    "confirmed".to_owned()
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct Activity {
    id: String,
    kind: String,
    from_account: Option<u8>,
    to_account: Option<u8>,
    to_address: Option<String>,
    source_pool: String,
    /// Null for a batch whose outputs pay into more than one pool.
    destination_pool: Option<String>,
    amount_zatoshi: u64,
    txid: String,
    block_hash: Option<String>,
    status: String,
    last_error: Option<String>,
    /// Every recipient of a multi-recipient send; empty for a single recipient.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    outputs: Vec<ActivityOutput>,
}

#[derive(Debug, Deserialize, Serialize)]
struct ActivityOutput {
    to_account: Option<u8>,
    to_address: Option<String>,
    destination_pool: String,
    amount_zatoshi: u64,
    memo: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ActivityHistoryEntry {
    kind: String,
    #[serde(default)]
    direction: Option<String>,
    from_account: Option<u8>,
    to_account: Option<u8>,
    #[serde(default)]
    from_accounts: Vec<u8>,
    #[serde(default)]
    to_accounts: Vec<u8>,
    #[serde(default)]
    to_address: Option<String>,
    /// Recipients outside the development accounts. A batch to accounts and
    /// addresses together keeps `to_address` null, so the route needs these.
    #[serde(default)]
    external_addresses: Vec<String>,
    #[serde(default)]
    source_pool: Option<String>,
    #[serde(default)]
    destination_pool: Option<String>,
    #[serde(default)]
    source_pools: Vec<String>,
    #[serde(default)]
    destination_pools: Vec<String>,
    amount_zatoshi: u64,
    txid: String,
    block_hash: Option<String>,
    #[serde(default)]
    mined_height: Option<u32>,
    status: String,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    last_error: Option<String>,
}

/// How long one payment command waits for its accepted payments to settle. The environment keeps
/// processing them after the command stops waiting.
const PAYMENT_WAIT: Duration = Duration::from_secs(30);
const PAYMENT_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// How long `mine` waits for its job to finish. The environment keeps mining
/// after the command stops waiting, the same as a payment.
const MINE_WAIT: Duration = Duration::from_secs(300);
const MINE_POLL_INTERVAL: Duration = Duration::from_millis(200);
/// Caps one request (submitting or polling a job), matching the single-HTTP-
/// attempt budget used for readiness probes elsewhere. A stalled or dropped
/// connection errors out on its own instead of blocking the overall deadline.
const MINE_POLL_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(2);

trait Payment: serde::de::DeserializeOwned + Serialize {
    fn status(&self) -> &str;

    fn settled(&self) -> bool {
        matches!(self.status(), "confirmed" | "failed")
    }
}

impl Payment for Activity {
    fn status(&self) -> &str {
        &self.status
    }
}

impl Payment for FaucetResult {
    fn status(&self) -> &str {
        &self.status
    }
}

/// What one invocation observed about a payment it followed by its retained key.
enum Followed<T> {
    /// `confirmed` or `failed`.
    Settled(T),
    Pending(T),
    /// The environment refused the request (4xx), so it was never accepted.
    Rejected(anyhow::Error),
    /// Neither the submission nor any status read returned the operation; it may still exist.
    Unknown(anyhow::Error),
}

fn remaining(deadline: Instant) -> Option<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|left| !left.is_zero())
}

/// Submits each key once, then reads the status of unsettled ones about once per second until
/// `deadline`. Status reads never resubmit, and every network wait is bounded by the time left.
fn follow_payments<T: Payment>(
    deadline: Instant,
    keys: &[String],
    json: bool,
    mut submit: impl FnMut(&str, Duration) -> reqwest::Result<reqwest::blocking::Response>,
    mut status: impl FnMut(&str, Duration) -> Result<Option<T>>,
) -> Vec<Followed<T>> {
    let mut followed: Vec<_> = keys
        .iter()
        .map(|key| {
            let Some(left) = remaining(deadline) else {
                return Followed::Unknown(anyhow!(
                    "the wait ended before this payment was submitted"
                ));
            };
            match submit(key, left) {
                Ok(response) => {
                    let refused = response.status().is_client_error();
                    match decode_response::<T>(response) {
                        Ok(payment) if payment.settled() => Followed::Settled(payment),
                        Ok(payment) => Followed::Pending(payment),
                        Err(error) if refused => Followed::Rejected(error),
                        Err(error) => Followed::Unknown(error),
                    }
                }
                Err(error) => Followed::Unknown(error.into()),
            }
        })
        .collect();
    let unsettled =
        |entry: &Followed<T>| matches!(entry, Followed::Pending(_) | Followed::Unknown(_));
    // A round runs only when its status reads still have time after the full sleep.
    let round_time = || remaining(deadline).filter(|left| *left > PAYMENT_POLL_INTERVAL);
    if !json
        && followed.iter().any(unsettled)
        && let Some(left) = round_time()
    {
        eprintln!(
            "Waiting up to {} seconds for confirmation. Ctrl+C stops waiting; the environment keeps processing the payment.",
            left.as_secs()
        );
    }
    while followed.iter().any(unsettled) && round_time().is_some() {
        std::thread::sleep(PAYMENT_POLL_INTERVAL);
        for (key, entry) in keys.iter().zip(&mut followed) {
            if !unsettled(entry) {
                continue;
            }
            let Some(left) = remaining(deadline) else {
                break;
            };
            match status(key, left) {
                Ok(Some(payment)) if payment.settled() => *entry = Followed::Settled(payment),
                Ok(Some(payment)) => *entry = Followed::Pending(payment),
                // A pending payment keeps its last observed state; a failed read is not a failure.
                Ok(None) => {
                    if let Followed::Unknown(_) = entry {
                        *entry = Followed::Unknown(anyhow!(
                            "the environment has no record of this payment yet"
                        ));
                    }
                }
                Err(error) => {
                    if let Followed::Unknown(_) = entry {
                        *entry = Followed::Unknown(error);
                    }
                }
            }
        }
    }
    followed
}

/// Reads an account payment by its idempotency key without resubmitting it.
fn activity_status(
    client: &reqwest::blocking::Client,
    dashboard: &str,
    key: &str,
    timeout: Duration,
) -> Result<Option<Activity>> {
    let mut matches: Vec<Activity> = client
        .get(format!("{dashboard}/api/v1/activity"))
        .query(&[("idempotency_key", key)])
        .timeout(timeout)
        .send()
        .map_err(anyhow::Error::from)
        .and_then(decode_response)
        .context("reading payment status")?;
    if matches.len() > 1 {
        bail!(
            "reading payment status: the environment returned {} activities for one idempotency key",
            matches.len()
        );
    }
    Ok(matches.pop())
}

/// Reads an address faucet payment by its idempotency key without resubmitting it.
fn address_faucet_status(
    client: &reqwest::blocking::Client,
    dashboard: &str,
    key: &str,
    timeout: Duration,
) -> Result<Option<FaucetResult>> {
    let response = client
        .get(format!("{dashboard}/api/v1/faucet/address"))
        .query(&[("idempotency_key", key)])
        .timeout(timeout)
        .send()
        .context("reading payment status")?;
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    decode_response(response)
        .map(Some)
        .context("reading payment status")
}

/// Operation JSON for a payment this invocation could not settle, plus the key that resumes it.
pub(crate) fn unresolved_json<T: Serialize>(
    payment: Option<&T>,
    key: &str,
) -> Result<serde_json::Value> {
    let mut value = match payment {
        Some(payment) => serde_json::to_value(payment)?,
        None => serde_json::json!({"status": "unknown"}),
    };
    value["idempotency_key"] = key.into();
    Ok(value)
}

impl Activity {
    fn recipient(&self) -> String {
        if self.outputs.is_empty() {
            recipient(self.to_account, self.to_address.as_deref())
        } else {
            format!("{} recipients", self.outputs.len())
        }
    }

    /// The pool a single-recipient payment lands in, or every pool of a batch.
    fn destination_pools(&self) -> String {
        match &self.destination_pool {
            Some(pool) => pool.clone(),
            None => {
                let mut pools: Vec<_> = self
                    .outputs
                    .iter()
                    .map(|output| output.destination_pool.as_str())
                    .collect();
                pools.sort_unstable();
                pools.dedup();
                pools.join(", ")
            }
        }
    }
}

fn recipient(to_account: Option<u8>, to_address: Option<&str>) -> String {
    match (to_account, to_address) {
        (Some(id), _) => format!("account {id}"),
        (None, Some(address)) => address.to_owned(),
        (None, None) => "an unknown recipient".to_owned(),
    }
}

/// Whether a ZIP-321 URI holds more than one payment. Every payment has
/// exactly one address: the path or `address` for index 0, `address.N` for
/// index N. An index alone does not make a batch, since `zcash:?address.1=…`
/// is a single payment.
pub(crate) fn is_multi_payment_uri(uri: &str) -> bool {
    let (path, query) = uri.split_once('?').unwrap_or((uri, ""));
    let mut indexes = BTreeSet::new();
    if path
        .split_once(':')
        .is_some_and(|(_, address)| !address.is_empty())
    {
        indexes.insert("");
    }
    for parameter in query.split('&') {
        let name = parameter
            .split_once('=')
            .map_or(parameter, |(name, _)| name);
        match name.split_once('.') {
            None if name == "address" => {
                indexes.insert("");
            }
            Some(("address", index)) => {
                indexes.insert(index);
            }
            _ => {}
        }
    }
    indexes.len() > 1
}

fn canonical_batch_amount(value: &str) -> String {
    if value.ends_with('.') {
        return value.to_owned();
    }
    // ZIP-321 allows leading-dot decimals like `.1` as well as `0.1` and `0.10`.
    let normalized = value
        .strip_prefix('.')
        .filter(|fraction| !fraction.is_empty())
        .map(|fraction| format!("0.{fraction}"));
    let candidate = normalized.as_deref().unwrap_or(value);
    match crate::args::parse_zec_zatoshi(candidate) {
        Ok(zatoshi) => zatoshi.to_string(),
        Err(_) => value.to_owned(),
    }
}

fn decode_base64url(input: &str) -> Option<Vec<u8>> {
    let mut bytes = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for byte in input.bytes() {
        let val = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return None,
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    if bits == 6 || buf != 0 {
        return None;
    }
    Some(bytes)
}

fn canonical_batch_memo(value: &str) -> Option<String> {
    let Some(mut bytes) = decode_base64url(value) else {
        return Some(value.to_owned());
    };
    if bytes.len() > 512 {
        return Some(value.to_owned());
    }
    while bytes.last() == Some(&0) {
        bytes.pop();
    }
    // Zcash represents an empty memo as a single 0xf6 byte (zero-padded to 512 bytes),
    // which the server resolves to `None`, the same as omitting `memo`.
    if bytes.is_empty() || bytes == [0xf6] {
        return None;
    }
    match String::from_utf8(bytes) {
        Ok(text) => Some(text),
        Err(_) => Some(value.to_owned()),
    }
}

/// The intent of a batch URI: the payments it contains, not the text that spells them.
///
/// Payment indices and parameter order carry no meaning in ZIP-321, and the server compares the
/// parsed payments, so reordering or renumbering a URI must resume the same payment. Each payment
/// keeps only the fields the server stores — address, amount (in zatoshi), and decoded text memo —
/// and the payments are sorted, so the fingerprint depends on the set of payments alone.
fn canonical_batch_intent(from: u8, source_pool: &str, uri: &str) -> serde_json::Value {
    let uri = uri.trim();
    let (head, query) = uri.split_once('?').unwrap_or((uri, ""));
    // Group by payment index, then drop the index itself so renumbering is invisible.
    let mut groups: BTreeMap<usize, Vec<(&str, String)>> = BTreeMap::new();
    if let Some(address) = head
        .strip_prefix("zcash:")
        .filter(|address| !address.is_empty())
    {
        groups
            .entry(0)
            .or_default()
            .push(("address", address.to_owned()));
    }
    for parameter in query.split('&').filter(|parameter| !parameter.is_empty()) {
        let (name, value) = parameter.split_once('=').unwrap_or((parameter, ""));
        let (base, index) = match name.split_once('.') {
            Some((base, index)) => (base, index.parse().unwrap_or(usize::MAX)),
            None => (name, 0),
        };
        match base {
            "address" => groups
                .entry(index)
                .or_default()
                .push(("address", value.to_owned())),
            "amount" => groups
                .entry(index)
                .or_default()
                .push(("amount", canonical_batch_amount(value))),
            "memo" => {
                if let Some(memo) = canonical_batch_memo(value) {
                    groups.entry(index).or_default().push(("memo", memo));
                }
            }
            _ => {}
        }
    }
    let mut payments: Vec<String> = groups
        .into_values()
        .map(|mut parameters| {
            parameters.sort_unstable();
            parameters
                .into_iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect::<Vec<_>>()
                .join("&")
        })
        .collect();
    payments.sort();
    serde_json::json!({
        "from_account": from,
        "source_pool": source_pool,
        "payments": payments,
    })
}

/// A single-payment ZIP-321 URI as resolved by the server.
#[derive(Deserialize)]
struct PaymentUri {
    address: String,
    destination_pool: String,
    amount_zatoshi: Option<u64>,
    memo: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
struct SendQuote {
    available_zatoshi: u64,
    fee_zatoshi: u64,
    max_zatoshi: u64,
    // Older servers omit these: they never report funds waiting for an anchor.
    #[serde(default)]
    pending_zatoshi: u64,
    #[serde(default)]
    anchor_height: Option<u64>,
}

impl SendQuote {
    /// The height that makes Ironwood received at the tip spendable, when the
    /// quote's maximum leaves that value out.
    fn anchor_wait(&self) -> Option<u64> {
        self.anchor_height.filter(|_| self.pending_zatoshi > 0)
    }
}

/// A Max send mines at most this many anchor blocks before giving up, in case
/// other payments keep landing new receipts at the tip.
const MAX_ANCHOR_BLOCKS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TransferAmount {
    Exact(u64),
    Max,
}

fn send_quote_request(
    client: &reqwest::blocking::Client,
    dashboard: &str,
    from: u8,
    source_pool: &str,
    destination_pool: &str,
) -> reqwest::blocking::RequestBuilder {
    client
        .post(format!("{dashboard}/api/v1/send/quote"))
        .json(&serde_json::json!({
            "from_account": from,
            "source_pool": source_pool,
            "destination_pool": destination_pool,
        }))
}

fn quote_max(
    client: &reqwest::blocking::Client,
    dashboard: &str,
    name: &InstanceName,
    deadline: Instant,
    from: u8,
    source_pool: &str,
    destination_pool: &str,
) -> Result<SendQuote> {
    let timeout = remaining(deadline)
        .ok_or_else(|| anyhow!("maximum transfer quote timed out"))
        .with_context(|| format!("asking environment {name} for the maximum transfer amount"))?;
    send_quote_request(client, dashboard, from, source_pool, destination_pool)
        .timeout(timeout)
        .send()
        .map_err(anyhow::Error::from)
        .and_then(decode_response)
        .with_context(|| format!("asking environment {name} for the maximum transfer amount"))
}

fn max_amount(quote: &SendQuote, from: u8, source_pool: &str) -> Result<u64> {
    if quote.max_zatoshi == 0 {
        bail!(
            "account {from} has no spendable {source_pool} funds remaining after the network fee"
        );
    }
    Ok(quote.max_zatoshi)
}

impl Runtime {
    pub(crate) fn instance_client(
        &self,
        name: &InstanceName,
    ) -> Result<(String, reqwest::blocking::Client)> {
        self.instance_client_with_timeout(name, Duration::from_secs(300))
    }

    pub(crate) fn instance_client_with_timeout(
        &self,
        name: &InstanceName,
        timeout: Duration,
    ) -> Result<(String, reqwest::blocking::Client)> {
        let instance = self.read_instance(name)?;
        if instance.backend == crate::runtime::Backend::Native {
            self.native_validate(name, &instance)?;
        }
        let app_container = format!("{}-app", prefix(name));
        if instance.backend == crate::runtime::Backend::Docker
            && !container_running(&app_container)?
        {
            bail!("environment {name} is not running; start it with `ths --name {name}`");
        }
        let dashboard = instance.endpoints.dashboard;
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok((dashboard, client))
    }

    pub fn explorer(
        &self,
        name: &InstanceName,
        resource: &str,
        id: Option<&str>,
        json: bool,
    ) -> Result<()> {
        let (dashboard, client) = self.instance_client(name)?;
        let value = explorer_data(&dashboard, &client, resource, id)
            .with_context(|| format!("reading explorer {resource} from environment {name}"))?;
        println!("{}", render_explorer(&value, json)?);
        Ok(())
    }

    pub fn mine(&self, name: &InstanceName, blocks: u32, json: bool) -> Result<()> {
        let (dashboard, client) = self.instance_client(name)?;
        self.mine_with(
            name,
            &dashboard,
            &client,
            std::io::stdout().lock(),
            Instant::now() + MINE_WAIT,
            blocks,
            json,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn mine_with(
        &self,
        name: &InstanceName,
        dashboard: &str,
        client: &reqwest::blocking::Client,
        out: impl std::io::Write,
        deadline: Instant,
        blocks: u32,
        json: bool,
    ) -> Result<()> {
        self.mine_for_intent(
            name,
            dashboard,
            client,
            out,
            deadline,
            blocks,
            json,
            &format!("mine:{blocks}"),
        )
    }

    /// Runs a mining job under `intent`'s saved idempotency key, so a command
    /// interrupted mid-job resumes that job instead of mining again.
    #[allow(clippy::too_many_arguments)]
    fn mine_for_intent(
        &self,
        name: &InstanceName,
        dashboard: &str,
        client: &reqwest::blocking::Client,
        mut out: impl std::io::Write,
        deadline: Instant,
        blocks: u32,
        json: bool,
        intent: &str,
    ) -> Result<()> {
        let journal = IntentJournal::open(&self.instance_dir(name), "mining")?;
        let idempotency_key = journal.key_for(intent)?;

        let mut job = submit_mining_job(client, dashboard, blocks, &idempotency_key, deadline)
            .with_context(|| format!("asking environment {name} to mine {blocks} blocks"))?;

        let mut last_printed = None;
        let timed_out = loop {
            if !json {
                let line = mine_status_line(&job, name);
                if last_printed.as_ref() != Some(&line) {
                    writeln!(out, "{line}")?;
                    last_printed = Some(line);
                }
            }
            match job.state {
                MiningJobState::Completed | MiningJobState::Failed => break false,
                MiningJobState::Mining | MiningJobState::Syncing => {}
            }
            let Some(left) = remaining(deadline) else {
                break true;
            };
            std::thread::sleep(MINE_POLL_INTERVAL.min(left));
            // A poll's own failure (a stall, a reset, a dropped connection,
            // anything that is not an actual response from the server) says
            // nothing about whether the job is still running, so it is
            // retried within the deadline rather than failing the command.
            // Only a real response, even an error one, is authoritative and
            // handled by `decode_response`.
            let Some(left) = remaining(deadline) else {
                break true;
            };
            match client
                .get(format!("{dashboard}/api/v1/mining/jobs/{}", job.id))
                .timeout(MINE_POLL_ATTEMPT_TIMEOUT.min(left))
                .send()
            {
                Ok(response) => {
                    job = decode_response(response)
                        .with_context(|| format!("checking mining job {} on {name}", job.id))?;
                }
                Err(_) => continue,
            }
        };

        if timed_out {
            if json {
                let output = unresolved_json(Some(&job), &idempotency_key)?;
                writeln!(out, "{}", serde_json::to_string_pretty(&output)?)?;
            } else {
                writeln!(out, "{}", mine_status_line(&job, name))?;
                writeln!(out, "Run the same command to check it again.")?;
            }
            bail!(
                "mining job {} on {name} is still running; run the same command to check it again",
                job.id
            );
        }

        if json {
            let output = MineOutput {
                id: job.id.clone(),
                blocks: job.completed_blocks,
                requested_blocks: job.requested_blocks,
                state: job.state,
                error: job.error.clone(),
                progress_uncertain: job.progress_uncertain,
                hashes: job.hashes.clone(),
            };
            writeln!(out, "{}", serde_json::to_string_pretty(&output)?)?;
        }

        // The job reached a terminal state: replaying this key would only ever
        // return this same frozen job, so forget it and let a future `mine`
        // with the same block count start a fresh one. Cleared only after the
        // output above is written: if that write fails, the key must still
        // survive so a retry does not start a second job for output we never
        // actually delivered.
        journal.clear(&[(intent, &idempotency_key)])?;

        if job.state == MiningJobState::Failed {
            bail!(job.error.unwrap_or_else(|| "mining failed".to_owned()));
        }
        Ok(())
    }

    pub(crate) fn change_chain(
        &self,
        name: &InstanceName,
        operation: &str,
        depth: u32,
        keep_txs: bool,
        json: bool,
    ) -> Result<()> {
        let (dashboard, client) = self.instance_client(name)?;
        let result = change_chain(&dashboard, &client, operation, depth, keep_txs)?;
        println!("{}", render_chain_change(&result, name, operation, json)?);
        if !result.failed_transactions.is_empty() {
            bail!(
                "chain changed, but {} transaction(s) could not be retained",
                result.failed_transactions.len()
            );
        }
        Ok(())
    }

    pub fn faucet(
        &self,
        name: &InstanceName,
        address: &str,
        amount_zatoshi: u64,
        json: bool,
    ) -> Result<()> {
        let (dashboard, client) = self.instance_client(name)?;
        self.faucet_with(
            name,
            &dashboard,
            &client,
            std::io::stdout().lock(),
            Instant::now() + PAYMENT_WAIT,
            address,
            amount_zatoshi,
            json,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn faucet_with(
        &self,
        name: &InstanceName,
        dashboard: &str,
        client: &reqwest::blocking::Client,
        mut out: impl std::io::Write,
        deadline: Instant,
        address: &str,
        amount_zatoshi: u64,
        json: bool,
    ) -> Result<()> {
        let journal = IntentJournal::open(&self.instance_dir(name), "faucet")?;
        let intent = format!("address:{address}:{amount_zatoshi}");
        let idempotency_key = journal.key_for(&intent)?;
        let followed = follow_payments(
            deadline,
            std::slice::from_ref(&idempotency_key),
            json,
            |key, timeout| {
                client
                    .post(format!("{dashboard}/api/v1/faucet/address"))
                    .json(&serde_json::json!({
                        "address": address,
                        "amount_zatoshi": amount_zatoshi,
                        "idempotency_key": key,
                    }))
                    .timeout(timeout)
                    .send()
            },
            |key, timeout| address_faucet_status(client, dashboard, key, timeout),
        )
        .remove(0);
        let result = match followed {
            Followed::Settled(result) => result,
            Followed::Pending(result) => {
                if json {
                    let output = unresolved_json(Some(&result), &idempotency_key)?;
                    writeln!(out, "{}", serde_json::to_string_pretty(&output)?)?;
                } else {
                    if !result.txid.is_empty() {
                        writeln!(out, "Transaction: {}", result.txid)?;
                    }
                    writeln!(
                        out,
                        "Payment to {} is pending ({}). Idempotency key: {idempotency_key}",
                        result.address, result.status
                    )?;
                    writeln!(out, "Run the same command to check it again.")?;
                }
                bail!("faucet payment is pending; run the same command to check it again")
            }
            Followed::Unknown(error) => {
                if json {
                    let output = unresolved_json::<FaucetResult>(None, &idempotency_key)?;
                    writeln!(out, "{}", serde_json::to_string_pretty(&output)?)?;
                } else {
                    writeln!(
                        out,
                        "Payment to {address} is unknown. Idempotency key: {idempotency_key}"
                    )?;
                    writeln!(out, "Run the same command to check it again.")?;
                }
                return Err(error.context(format!(
                    "could not read the faucet payment status from environment {name}; run the same command to check it again"
                )));
            }
            Followed::Rejected(error) => {
                return Err(error.context(format!("asking environment {name} to fund {address}")));
            }
        };
        if result.status == "confirmed" && result.block_hash.is_none() {
            bail!("faucet reported confirmation without a block hash; retry the same command");
        }
        if json {
            writeln!(out, "{}", serde_json::to_string_pretty(&result)?)?;
        }
        if result.status == "failed" {
            journal.clear(&[(&intent, &idempotency_key)])?;
            bail!(
                "faucet payment to {} failed: {}",
                result.address,
                result.last_error.as_deref().unwrap_or("no reason recorded")
            );
        }
        if !json {
            writeln!(out, "Transaction: {}", result.txid)?;
            writeln!(
                out,
                "Sent {} ZEC to {} on {name}.",
                format_zec(result.amount_zatoshi),
                result.address
            )?;
            if let Some(block_hash) = &result.block_hash {
                writeln!(out, "Confirmed in: {block_hash}")?;
            }
        }
        // Keep the same payment on retry if any result write failed.
        journal.clear(&[(&intent, &idempotency_key)])?;
        Ok(())
    }

    pub fn wallet_faucet(
        &self,
        name: &InstanceName,
        accounts: &[u8],
        amount_zatoshi: u64,
        pool: &str,
        json: bool,
    ) -> Result<()> {
        let (dashboard, client) = self.instance_client(name)?;
        self.wallet_faucet_with(
            name,
            &dashboard,
            &client,
            std::io::stdout().lock(),
            Instant::now() + PAYMENT_WAIT,
            accounts,
            amount_zatoshi,
            pool,
            json,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn wallet_faucet_with(
        &self,
        name: &InstanceName,
        dashboard: &str,
        client: &reqwest::blocking::Client,
        mut out: impl std::io::Write,
        deadline: Instant,
        accounts: &[u8],
        amount_zatoshi: u64,
        pool: &str,
        json: bool,
    ) -> Result<()> {
        let journal = IntentJournal::open(&self.instance_dir(name), "faucet")?;
        let batch = journal.wallet_batch(pool, amount_zatoshi, accounts)?;
        let intents: Vec<_> = accounts.iter().map(|id| format!("{batch}:{id}")).collect();
        // Every component keeps its key until the whole batch settles, so a resumed batch replays
        // completed components by key instead of paying them again.
        let keys = intents
            .iter()
            .map(|intent| journal.key_for(intent))
            .collect::<Result<Vec<_>>>()?;
        let account_for = |key: &str| {
            keys.iter()
                .position(|candidate| candidate == key)
                .map(|index| accounts[index])
                .expect("followed keys belong to this batch")
        };
        let followed = follow_payments(
            deadline,
            &keys,
            json,
            |key, timeout| {
                client
                    .post(format!("{dashboard}/api/v1/faucet"))
                    .json(&serde_json::json!({
                        "account_id": account_for(key),
                        "pool": pool,
                        "amount_zatoshi": amount_zatoshi,
                        "idempotency_key": key,
                    }))
                    .timeout(timeout)
                    .send()
            },
            |key, timeout| activity_status(client, dashboard, key, timeout),
        );
        let mut funded = Vec::new();
        let mut pending = Vec::new();
        let mut failures = Vec::new();
        for ((&account_id, key), outcome) in accounts.iter().zip(&keys).zip(&followed) {
            match outcome {
                Followed::Settled(activity) if activity.status == "confirmed" => {
                    funded.push(activity)
                }
                Followed::Settled(activity) => failures.push(format!(
                    "account {account_id}: payment failed: {}",
                    activity
                        .last_error
                        .as_deref()
                        .unwrap_or("no reason recorded")
                )),
                Followed::Pending(activity) => {
                    pending.push((account_id, unresolved_json(Some(activity), key)?))
                }
                Followed::Unknown(error) => {
                    let mut unknown = unresolved_json::<Activity>(None, key)?;
                    unknown["to_account"] = account_id.into();
                    unknown["error"] = format!("{error:#}").into();
                    pending.push((account_id, unknown));
                }
                Followed::Rejected(error) => {
                    failures.push(format!("account {account_id}: {error:#}"))
                }
            }
        }
        if json {
            let pending: Vec<_> = pending.iter().map(|(_, value)| value).collect();
            writeln!(
                out,
                "{}",
                serde_json::to_string_pretty(
                    &serde_json::json!({"funded": funded, "pending": pending, "failed": failures})
                )?
            )?;
        } else {
            for activity in &funded {
                writeln!(
                    out,
                    "Funded {} with {} ZEC ({} pool) on {name}.",
                    activity.recipient(),
                    format_zec(activity.amount_zatoshi),
                    activity.destination_pools()
                )?;
                writeln!(out, "  Transaction: {}", activity.txid)?;
            }
            for (account_id, unresolved) in &pending {
                eprintln!(
                    "Payment to account {account_id} is {} (idempotency key {}). Run the same command to check it again.",
                    unresolved["status"].as_str().unwrap_or("pending"),
                    unresolved["idempotency_key"].as_str().unwrap_or_default()
                );
            }
            for failure in &failures {
                eprintln!("Failed to fund {failure}");
            }
        }
        // Release the batch together, only after its results were written.
        if followed
            .iter()
            .all(|outcome| matches!(outcome, Followed::Settled(_)))
        {
            let settled: Vec<_> = intents
                .iter()
                .zip(&keys)
                .map(|(intent, key)| (intent.as_str(), key.as_str()))
                .collect();
            journal.clear(&settled)?;
        }
        if failures.is_empty() && pending.is_empty() {
            Ok(())
        } else {
            bail!(
                "{} of {} faucet requests are pending or failed",
                failures.len() + pending.len(),
                accounts.len()
            )
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn wallet_send(
        &self,
        name: &InstanceName,
        from: u8,
        to: u8,
        source_pool: &str,
        destination_pool: &str,
        amount: TransferAmount,
        memo: Option<&str>,
        json: bool,
    ) -> Result<()> {
        let (dashboard, client) = self.instance_client(name)?;
        self.wallet_send_with(
            name,
            &dashboard,
            &client,
            std::io::stdout().lock(),
            Instant::now() + PAYMENT_WAIT,
            from,
            to,
            source_pool,
            destination_pool,
            amount,
            memo,
            json,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn wallet_send_with(
        &self,
        name: &InstanceName,
        dashboard: &str,
        client: &reqwest::blocking::Client,
        out: impl std::io::Write,
        deadline: Instant,
        from: u8,
        to: u8,
        source_pool: &str,
        destination_pool: &str,
        amount: TransferAmount,
        memo: Option<&str>,
        json: bool,
    ) -> Result<()> {
        self.submit_transfer(
            name,
            dashboard,
            client,
            out,
            deadline,
            from,
            amount,
            serde_json::json!({
                "from_account": from,
                "to_account": to,
                "source_pool": source_pool,
                "destination_pool": destination_pool,
                "memo": memo,
            }),
            source_pool,
            destination_pool,
            memo,
            json,
        )
    }

    /// Pays an external Regtest address, like the dashboard's "Other address"
    /// destination. The server validates the address and its pool.
    #[allow(clippy::too_many_arguments)]
    pub fn wallet_send_address(
        &self,
        name: &InstanceName,
        from: u8,
        address: &str,
        source_pool: &str,
        destination_pool: &str,
        amount: TransferAmount,
        memo: Option<&str>,
        json: bool,
    ) -> Result<()> {
        let (dashboard, client) = self.instance_client(name)?;
        self.wallet_send_address_with(
            name,
            &dashboard,
            &client,
            std::io::stdout().lock(),
            Instant::now() + PAYMENT_WAIT,
            from,
            address,
            source_pool,
            destination_pool,
            amount,
            memo,
            json,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn wallet_send_address_with(
        &self,
        name: &InstanceName,
        dashboard: &str,
        client: &reqwest::blocking::Client,
        out: impl std::io::Write,
        deadline: Instant,
        from: u8,
        address: &str,
        source_pool: &str,
        destination_pool: &str,
        amount: TransferAmount,
        memo: Option<&str>,
        json: bool,
    ) -> Result<()> {
        self.submit_transfer(
            name,
            dashboard,
            client,
            out,
            deadline,
            from,
            amount,
            serde_json::json!({
                "from_account": from,
                "to_address": address,
                "source_pool": source_pool,
                "destination_pool": destination_pool,
                "memo": memo,
            }),
            source_pool,
            destination_pool,
            memo,
            json,
        )
    }

    /// Pays a ZIP-321 URI. The server parses it, so the CLI and the dashboard
    /// accept exactly the same URIs.
    pub fn wallet_send_uri(
        &self,
        name: &InstanceName,
        from: u8,
        source_pool: &str,
        uri: &str,
        amount: Option<TransferAmount>,
        json: bool,
    ) -> Result<()> {
        let (dashboard, client) = self.instance_client(name)?;
        self.wallet_send_uri_with(
            name,
            &dashboard,
            &client,
            from,
            source_pool,
            uri,
            amount,
            json,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn wallet_send_uri_with(
        &self,
        name: &InstanceName,
        dashboard: &str,
        client: &reqwest::blocking::Client,
        from: u8,
        source_pool: &str,
        uri: &str,
        amount: Option<TransferAmount>,
        json: bool,
    ) -> Result<()> {
        if is_multi_payment_uri(uri) {
            if amount.is_some() {
                bail!(
                    "--amount and --max apply only to a single-payment URI; each payment in this URI sets its own amount"
                );
            }
            // The server parses and validates every payment, so the whole URI is
            // the request. Its intent is saved from the payments, so a reordered or
            // renumbered URI resumes the payment the server already claimed.
            let body = serde_json::json!({
                "from_account": from,
                "source_pool": source_pool,
                "uri": uri,
            });
            return self.submit_send_uri(
                name,
                dashboard,
                client,
                std::io::stdout().lock(),
                Instant::now() + PAYMENT_WAIT,
                from,
                source_pool,
                uri,
                body,
                json,
            );
        }
        let response = client
            .post(format!("{dashboard}/api/v1/zip321/parse"))
            .json(&serde_json::json!({ "uri": uri }))
            .send()
            .with_context(|| format!("asking environment {name} to read the payment URI"))?;
        let request: PaymentUri = decode_response(response)?;
        let amount = match (request.amount_zatoshi, amount) {
            (Some(amount), None) => TransferAmount::Exact(amount),
            (None, Some(amount)) => amount,
            (Some(_), Some(TransferAmount::Exact(_))) => {
                bail!("the payment URI already sets an amount; omit --amount")
            }
            (Some(_), Some(TransferAmount::Max)) => {
                bail!("the payment URI already sets an amount; omit --max")
            }
            (None, None) => bail!("the payment URI has no amount; pass --amount or --max"),
        };
        self.submit_transfer(
            name,
            dashboard,
            client,
            std::io::stdout().lock(),
            Instant::now() + PAYMENT_WAIT,
            from,
            amount,
            serde_json::json!({
                "from_account": from,
                "to_address": request.address,
                "source_pool": source_pool,
                "destination_pool": request.destination_pool,
                "memo": request.memo,
            }),
            source_pool,
            &request.destination_pool,
            request.memo.as_deref(),
            json,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn submit_transfer(
        &self,
        name: &InstanceName,
        dashboard: &str,
        client: &reqwest::blocking::Client,
        out: impl std::io::Write,
        deadline: Instant,
        from: u8,
        amount: TransferAmount,
        mut body: serde_json::Value,
        source_pool: &str,
        destination_pool: &str,
        memo: Option<&str>,
        json: bool,
    ) -> Result<()> {
        match amount {
            TransferAmount::Exact(amount) => {
                body["amount_zatoshi"] = amount.into();
                self.submit_send(
                    name, dashboard, client, out, deadline, from, body, memo, json,
                )
            }
            TransferAmount::Max => self.submit_max_send(
                name,
                dashboard,
                client,
                out,
                deadline,
                from,
                body,
                source_pool,
                destination_pool,
                memo,
                json,
            ),
        }
    }

    /// Quotes the largest amount `from` can send. Ironwood received at the tip
    /// has no anchor yet, so the quote leaves it out. Sending that quote would
    /// send short, so in auto mode this mines the anchor block, as a
    /// fixed-amount send does, and quotes again. Other modes leave mining to
    /// the user, so the command stops and says which block it needs.
    #[allow(clippy::too_many_arguments)]
    fn resolve_max_amount(
        &self,
        name: &InstanceName,
        dashboard: &str,
        client: &reqwest::blocking::Client,
        deadline: Instant,
        from: u8,
        source_pool: &str,
        destination_pool: &str,
    ) -> Result<u64> {
        // One more quote than anchor blocks: the last block mined still needs a
        // quote to show whether it made the funds spendable.
        for attempt in 0..=MAX_ANCHOR_BLOCKS {
            let quote = quote_max(
                client,
                dashboard,
                name,
                deadline,
                from,
                source_pool,
                destination_pool,
            )?;
            let Some(anchor_height) = quote.anchor_wait() else {
                return max_amount(&quote, from, source_pool);
            };
            if mining_mode(dashboard, client, name, deadline)? != "auto" {
                bail!(
                    "account {from} received {} ZEC in the latest block, which becomes spendable \
                     at block {anchor_height}; mine it with `ths mine 1` or wait for the next \
                     block, then run this command again so --max includes it",
                    format_zec(quote.pending_zatoshi)
                );
            }
            if attempt == MAX_ANCHOR_BLOCKS {
                break;
            }
            self.mine_for_intent(
                name,
                dashboard,
                client,
                std::io::sink(),
                deadline,
                1,
                true,
                &format!("anchor:{anchor_height}"),
            )
            .with_context(|| {
                format!("mining anchor block {anchor_height} for account {from}'s maximum send")
            })?;
        }
        bail!(
            "account {from}'s {source_pool} funds still wait for an anchor block after mining \
             {MAX_ANCHOR_BLOCKS} blocks; run this command again"
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn submit_max_send(
        &self,
        name: &InstanceName,
        dashboard: &str,
        client: &reqwest::blocking::Client,
        out: impl std::io::Write,
        deadline: Instant,
        from: u8,
        mut body: serde_json::Value,
        source_pool: &str,
        destination_pool: &str,
        memo: Option<&str>,
        json: bool,
    ) -> Result<()> {
        let journal = IntentJournal::open(&self.instance_dir(name), "send")?;
        let entries = journal.read()?;
        let saved = entries.keys().find_map(|fingerprint| {
            let value: serde_json::Value = serde_json::from_str(fingerprint).ok()?;
            (value.get("amount_mode")?.as_str()? == "max" && value.get("request")? == &body).then(
                || {
                    value
                        .get("amount_zatoshi")?
                        .as_u64()
                        .map(|amount| (fingerprint.clone(), amount))
                },
            )?
        });
        let (fingerprint, amount_zatoshi) = match saved {
            Some(saved) => saved,
            None => {
                let amount = self.resolve_max_amount(
                    name,
                    dashboard,
                    client,
                    deadline,
                    from,
                    source_pool,
                    destination_pool,
                )?;
                let fingerprint = serde_json::to_string(&serde_json::json!({
                    "amount_mode": "max",
                    "amount_zatoshi": amount,
                    "request": body.clone(),
                }))?;
                (fingerprint, amount)
            }
        };
        body["amount_zatoshi"] = amount_zatoshi.into();
        self.submit_send_with_journal(
            &journal,
            std::slice::from_ref(&fingerprint),
            name,
            dashboard,
            client,
            out,
            deadline,
            from,
            body,
            memo,
            json,
        )
    }

    /// Submits a batch URI under the key saved for the payments it contains, so a reordered or
    /// renumbered URI resumes the payment the server already claimed.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn submit_send_uri(
        &self,
        name: &InstanceName,
        dashboard: &str,
        client: &reqwest::blocking::Client,
        out: impl std::io::Write,
        deadline: Instant,
        from: u8,
        source_pool: &str,
        uri: &str,
        body: serde_json::Value,
        json: bool,
    ) -> Result<()> {
        let journal = IntentJournal::open(&self.instance_dir(name), "send")?;
        let fingerprints = [
            serde_json::to_string(&canonical_batch_intent(from, source_pool, uri))?,
            // A payment still pending from an older launcher was keyed by the raw request body.
            serde_json::to_string(&body)?,
        ];
        self.submit_send_with_journal(
            &journal,
            &fingerprints,
            name,
            dashboard,
            client,
            out,
            deadline,
            from,
            body,
            None,
            json,
        )
    }

    /// Submits `body` under the idempotency key saved for it, so running the same command again
    /// checks the original payment instead of creating another.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn submit_send(
        &self,
        name: &InstanceName,
        dashboard: &str,
        client: &reqwest::blocking::Client,
        out: impl std::io::Write,
        deadline: Instant,
        from: u8,
        body: serde_json::Value,
        memo: Option<&str>,
        json: bool,
    ) -> Result<()> {
        let journal = IntentJournal::open(&self.instance_dir(name), "send")?;
        // serde_json sorts object keys, so the body before its key is added identifies the request
        // exactly: every field distinguishes intents, and an absent memo (`null`) differs from an
        // empty one.
        let fingerprints = [serde_json::to_string(&body)?];
        self.submit_send_with_journal(
            &journal,
            &fingerprints,
            name,
            dashboard,
            client,
            out,
            deadline,
            from,
            body,
            memo,
            json,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn submit_send_with_journal(
        &self,
        journal: &IntentJournal,
        // Candidates from most to least current; a saved payment wins over a new key.
        fingerprints: &[String],
        name: &InstanceName,
        dashboard: &str,
        client: &reqwest::blocking::Client,
        mut out: impl std::io::Write,
        deadline: Instant,
        from: u8,
        mut body: serde_json::Value,
        memo: Option<&str>,
        json: bool,
    ) -> Result<()> {
        let saved = journal.read()?;
        let fingerprint = fingerprints
            .iter()
            .find(|fingerprint| saved.contains_key(*fingerprint))
            .unwrap_or(&fingerprints[0]);
        let resumed = saved.contains_key(fingerprint);
        let idempotency_key = journal.key_for(fingerprint)?;
        if resumed && !json {
            eprintln!("Checking the saved payment with idempotency key {idempotency_key}.");
        }
        body["idempotency_key"] = idempotency_key.as_str().into();
        let followed = follow_payments(
            deadline,
            std::slice::from_ref(&idempotency_key),
            json,
            |_, timeout| {
                client
                    .post(format!("{dashboard}/api/v1/send"))
                    .json(&body)
                    .timeout(timeout)
                    .send()
            },
            |key, timeout| activity_status(client, dashboard, key, timeout),
        )
        .remove(0);
        let activity = match followed {
            Followed::Settled(activity) => activity,
            Followed::Pending(activity) => {
                if json {
                    let output = unresolved_json(Some(&activity), &idempotency_key)?;
                    writeln!(out, "{}", serde_json::to_string_pretty(&output)?)?;
                } else {
                    if !activity.txid.is_empty() {
                        writeln!(out, "Transaction: {}", activity.txid)?;
                    }
                    writeln!(
                        out,
                        "Payment from account {from} to {} is pending ({}). Idempotency key: {idempotency_key}",
                        activity.recipient(),
                        activity.status
                    )?;
                    writeln!(out, "Run the same command to check it again.")?;
                }
                bail!("payment is pending; run the same command to check it again")
            }
            Followed::Unknown(error) => {
                if json {
                    let output = unresolved_json::<Activity>(None, &idempotency_key)?;
                    writeln!(out, "{}", serde_json::to_string_pretty(&output)?)?;
                } else {
                    writeln!(
                        out,
                        "Payment from account {from} is unknown. Idempotency key: {idempotency_key}"
                    )?;
                    writeln!(out, "Run the same command to check it again.")?;
                }
                return Err(error.context(format!(
                    "could not read the payment status from environment {name}; run the same command to check it again"
                )));
            }
            Followed::Rejected(error) => {
                return Err(error.context(format!("asking environment {name} to send")));
            }
        };
        if json {
            writeln!(out, "{}", serde_json::to_string_pretty(&activity)?)?;
        }
        if activity.status == "failed" {
            journal.clear(&[(fingerprint.as_str(), &idempotency_key)])?;
            bail!(
                "payment from account {from} to {} failed: {}",
                activity.recipient(),
                activity
                    .last_error
                    .as_deref()
                    .unwrap_or("no reason recorded")
            );
        }
        if !json && !activity.outputs.is_empty() {
            writeln!(
                out,
                "Sent {} ZEC from account {} ({} pool) to {} on {name}.",
                format_zec(activity.amount_zatoshi),
                from,
                activity.source_pool,
                activity.recipient(),
            )?;
            for output in &activity.outputs {
                write!(
                    out,
                    "  {} ZEC to {} ({} pool)",
                    format_zec(output.amount_zatoshi),
                    recipient(output.to_account, output.to_address.as_deref()),
                    output.destination_pool
                )?;
                match &output.memo {
                    Some(memo) => writeln!(out, ". Memo: {memo}")?,
                    None => writeln!(out)?,
                }
            }
        } else if !json {
            writeln!(
                out,
                "Sent {} ZEC from account {} ({} pool) to {} ({} pool) on {name}.",
                format_zec(activity.amount_zatoshi),
                from,
                activity.source_pool,
                activity.recipient(),
                activity.destination_pools()
            )?;
            if let Some(memo) = memo {
                writeln!(out, "Memo: {memo}")?;
            }
        }
        if !json {
            writeln!(out, "Transaction: {}", activity.txid)?;
            if let Some(block_hash) = &activity.block_hash {
                writeln!(out, "Confirmed in: {block_hash}")?;
            }
        }
        // Keep the same payment on retry if any result write failed.
        journal.clear(&[(fingerprint.as_str(), &idempotency_key)])?;
        Ok(())
    }
}

pub(crate) fn decode_response<T: serde::de::DeserializeOwned>(
    response: reqwest::blocking::Response,
) -> Result<T> {
    let status = response.status();
    if !status.is_success() {
        let detail = response
            .text()
            .unwrap_or_else(|_| "response body was unreadable".to_owned());
        bail!("rejected ({status}): {detail}");
    }
    response.json().context("decoding response")
}

pub(crate) fn explorer_data(
    dashboard: &str,
    client: &reqwest::blocking::Client,
    resource: &str,
    id: Option<&str>,
) -> Result<serde_json::Value> {
    let tip;
    let id = match id {
        Some(id) => id,
        None => {
            let status: serde_json::Value = client
                .get(format!("{dashboard}/api/v1/status"))
                .send()
                .map_err(anyhow::Error::from)
                .and_then(decode_response)?;
            tip = status
                .pointer("/node/bestblockhash")
                .and_then(serde_json::Value::as_str)
                .context("the environment did not report a node tip")?
                .to_owned();
            &tip
        }
    };
    if matches!(id, "." | "..") {
        bail!("invalid explorer identifier: {id:?}");
    }
    let mut url = reqwest::Url::parse(&format!("{dashboard}/api/v1/{resource}"))?;
    url.path_segments_mut()
        .map_err(|_| anyhow!("invalid dashboard URL"))?
        .push(id);
    client
        .get(url)
        .send()
        .map_err(anyhow::Error::from)
        .and_then(decode_response)
}

pub(crate) fn render_explorer(value: &serde_json::Value, json: bool) -> Result<String> {
    if json {
        return Ok(serde_json::to_string_pretty(value)?);
    }
    value
        .as_object()
        .context("expected an explorer object")?
        .iter()
        .map(|(key, value)| Ok(format!("{key}: {}", serde_json::to_string_pretty(value)?)))
        .collect::<Result<Vec<_>>>()
        .map(|lines| lines.join("\n"))
}

/// Only retries a transport-level send failure, where it is unknown whether
/// the server received the request. A decoded HTTP response, even an error
/// one, confirms the server saw this attempt, so it is returned immediately.
/// Bounded by the same overall deadline as polling: a lost response after the
/// server already accepted the request must not submit a second mining
/// operation with a different idempotency key.
fn submit_mining_job(
    client: &reqwest::blocking::Client,
    dashboard: &str,
    blocks: u32,
    idempotency_key: &str,
    deadline: Instant,
) -> Result<MiningJob> {
    let body = serde_json::json!({"blocks": blocks, "idempotency_key": idempotency_key});
    loop {
        let Some(left) = remaining(deadline) else {
            bail!(
                "timed out submitting the mining job; it may have been accepted and could \
                 still be running. Run the same command to check it again."
            );
        };
        if let Ok(response) = client
            .post(format!("{dashboard}/api/v1/mining/jobs"))
            .json(&body)
            .timeout(MINE_POLL_ATTEMPT_TIMEOUT.min(left))
            .send()
        {
            return decode_response(response);
        }
        // An unreachable server fails instantly, so without a pause this
        // would otherwise spin for the whole deadline instead of retrying
        // at a reasonable rate.
        std::thread::sleep(MINE_POLL_INTERVAL.min(left));
    }
}

/// Wording mirrors the dashboard's `MiningStatus` component, so the CLI and
/// the dashboard describe the same job the same way. The tip hash on
/// completion and the job ID on failure restore what the legacy endpoint's
/// text output showed, since the job itself is otherwise a bare count.
pub(crate) fn mine_status_line(job: &MiningJob, name: &InstanceName) -> String {
    let count = format!(
        "{} of {} blocks confirmed on {name}",
        job.completed_blocks, job.requested_blocks
    );
    let progress = if job.progress_uncertain {
        format!("At least {count}; the last mining result is uncertain.")
    } else {
        format!("{count}.")
    };
    let state = match job.state {
        MiningJobState::Mining => "Mining blocks…".to_owned(),
        MiningJobState::Syncing => "Synchronizing wallet…".to_owned(),
        MiningJobState::Completed => match job.hashes.as_ref().and_then(|hashes| hashes.last()) {
            Some(tip) => format!("Mining completed. Wallet synchronized. New tip: {tip}"),
            None => "Mining completed. Wallet synchronized.".to_owned(),
        },
        MiningJobState::Failed => format!("Mining job {} failed.", job.id),
    };
    format!("{progress} {state}")
}

fn format_zec(zatoshi: u64) -> String {
    let whole = zatoshi / 100_000_000;
    let fraction = zatoshi % 100_000_000;
    if fraction == 0 {
        whole.to_string()
    } else {
        format!("{whole}.{fraction:08}")
            .trim_end_matches('0')
            .to_owned()
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn activity_history(
    dashboard: &str,
    client: &reqwest::blocking::Client,
    name: &InstanceName,
    limit: Option<u32>,
    account: Option<u8>,
    kind: Option<&str>,
    status: Option<&str>,
    before: Option<&str>,
) -> Result<Vec<serde_json::Value>> {
    let mut request = client.get(format!("{dashboard}/api/v1/activity"));
    if let Some(limit) = limit {
        request = request.query(&[("limit", limit)]);
    }
    if let Some(account) = account {
        request = request.query(&[("account", account)]);
    }
    if let Some(kind) = kind {
        request = request.query(&[("kind", kind)]);
    }
    if let Some(status) = status {
        request = request.query(&[("status", status)]);
    }
    if let Some(before) = before {
        request = request.query(&[("before", before)]);
    }
    request
        .send()
        .map_err(anyhow::Error::from)
        .and_then(decode_response)
        .with_context(|| format!("asking environment {name} for wallet activity"))
}

fn activity_kind(activity: &ActivityHistoryEntry) -> &'static str {
    if activity.kind == "faucet" {
        "faucet"
    } else if activity.direction.as_deref() == Some("incoming") {
        "receive"
    } else {
        match (
            activity.source_pool.as_deref(),
            activity.destination_pool.as_deref(),
        ) {
            (Some("transparent"), Some("ironwood")) => "shield",
            (Some("ironwood"), Some("transparent")) => "unshield",
            _ => "send",
        }
    }
}

fn activity_pool(primary: Option<&str>, pools: &[String]) -> String {
    primary.map(str::to_owned).unwrap_or_else(|| {
        if pools.is_empty() {
            "unknown pool".to_owned()
        } else {
            pools.join("+")
        }
    })
}

fn activity_account(accounts: &[u8], account: Option<u8>) -> Option<String> {
    match accounts {
        [] => account.map(|account| format!("account {account}")),
        [account] => Some(format!("account {account}")),
        accounts => Some(format!(
            "accounts {}",
            accounts
                .iter()
                .map(u8::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

fn activity_recipient(entry: &ActivityHistoryEntry) -> String {
    let accounts = activity_account(&entry.to_accounts, entry.to_account);
    if entry.external_addresses.is_empty() {
        return accounts
            .or_else(|| entry.to_address.clone())
            .unwrap_or_else(|| "an unknown recipient".to_owned());
    }
    let addresses = entry.external_addresses.join(", ");
    match accounts {
        Some(accounts) => format!("{accounts} and {addresses}"),
        None => addresses,
    }
}

pub(crate) fn activity_lines(activity: &[serde_json::Value]) -> Result<String> {
    if activity.is_empty() {
        return Ok("No wallet activity yet.".to_owned());
    }

    activity
        .iter()
        .map(|value| {
            let entry: ActivityHistoryEntry =
                serde_json::from_value(value.clone()).context("decoding wallet activity entry")?;
            let source_pool = activity_pool(entry.source_pool.as_deref(), &entry.source_pools);
            let destination_pool =
                activity_pool(entry.destination_pool.as_deref(), &entry.destination_pools);
            let source = if entry.kind == "faucet" {
                format!("faucet ({source_pool})")
            } else if entry.direction.as_deref() == Some("incoming")
                && entry.from_accounts.is_empty()
                && entry.from_account.is_none()
            {
                format!("external ({source_pool})")
            } else {
                format!(
                    "{} ({source_pool})",
                    activity_account(&entry.from_accounts, entry.from_account)
                        .unwrap_or_else(|| "unknown account".to_owned())
                )
            };
            let destination = activity_recipient(&entry);
            let mut lines = vec![
                format!(
                    "{}  {}  {} ZEC",
                    activity_kind(&entry),
                    entry.status,
                    format_zec(entry.amount_zatoshi)
                ),
                format!("  Route: {source} -> {destination} ({destination_pool})",),
            ];
            if !entry.txid.trim().is_empty() {
                lines.push(format!("  Transaction: {}", entry.txid));
            }
            if let Some(block_hash) = &entry.block_hash {
                lines.push(format!("  Confirmed in: {block_hash}"));
            }
            if let Some(error) = &entry.last_error {
                lines.push(format!("  Error: {error}"));
            }
            if let Some(created_at) = &entry.created_at {
                lines.push(format!("  Created: {created_at}"));
            } else if let Some(height) = entry.mined_height {
                lines.push(format!("  Mined at height: {height}"));
            }
            Ok(lines.join("\n"))
        })
        .collect::<Result<Vec<_>>>()
        .map(|entries| entries.join("\n\n"))
}

pub(crate) fn wallet_transaction(
    dashboard: &str,
    client: &reqwest::blocking::Client,
    name: &InstanceName,
    txid: &str,
    account: Option<u8>,
) -> Result<serde_json::Value> {
    let mut request = client.get(format!("{dashboard}/api/v1/transactions/{txid}/wallet"));
    if let Some(account) = account {
        request = request.query(&[("account", account)]);
    }
    request
        .send()
        .map_err(anyhow::Error::from)
        .and_then(decode_response)
        .with_context(|| format!("asking environment {name} for wallet transaction {txid}"))
}

#[derive(Deserialize)]
struct WalletTransactionView {
    txid: String,
    status: String,
    mined_height: Option<u64>,
    confirmations: u64,
    fee_zatoshi: Option<u64>,
    details: String,
    outputs: Vec<WalletTransactionOutput>,
    spends: Vec<WalletTransactionSpend>,
}

#[derive(Deserialize)]
struct WalletTransactionOutput {
    pool: String,
    index: u32,
    value_zatoshi: u64,
    from: Option<serde_json::Value>,
    to: Option<serde_json::Value>,
    to_address: Option<String>,
    change: bool,
    memo: Option<WalletTransactionMemo>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum WalletTransactionMemo {
    Text(String),
    Hex(String),
}

#[derive(Deserialize)]
struct WalletTransactionSpend {
    account: u8,
    pool: String,
    value_zatoshi: u64,
}

fn wallet_party(party: Option<&serde_json::Value>, unknown: &str) -> String {
    match party {
        Some(serde_json::Value::Number(account)) => format!("account {account}"),
        Some(serde_json::Value::String(name)) => name.clone(),
        _ => unknown.to_owned(),
    }
}

/// `account` is the `--account` filter the view was read with, if any.
pub(crate) fn wallet_transaction_lines(
    value: &serde_json::Value,
    account: Option<u8>,
) -> Result<String> {
    let view: WalletTransactionView =
        serde_json::from_value(value.clone()).context("decoding wallet transaction")?;
    let mut lines = vec![format!("Transaction: {}", view.txid)];
    lines.push(match view.mined_height {
        Some(height) => format!(
            "  Status: {} at height {height} ({} confirmation{})",
            view.status,
            view.confirmations,
            if view.confirmations == 1 { "" } else { "s" }
        ),
        None => format!("  Status: {}", view.status),
    });
    if view.outputs.is_empty() && view.spends.is_empty() {
        lines.push(match account {
            Some(account) => format!("Account {account} is not involved in this transaction."),
            None => "No local account is involved in this transaction.".to_owned(),
        });
        return Ok(lines.join("\n"));
    }
    lines.push(match view.fee_zatoshi {
        Some(fee) => format!("  Fee: {} ZEC", format_zec(fee)),
        None => "  Fee: not recorded by the wallet".to_owned(),
    });
    lines.push(match view.details.as_str() {
        "complete" => "  Details: complete".to_owned(),
        "pending" => "  Details: pending. The wallet has not fetched the full transaction yet, so memos and change flags may still change.".to_owned(),
        "unavailable" => "  Details: unavailable. The wallet could not fetch the full transaction, so memos and change flags may be missing.".to_owned(),
        other => format!("  Details: {other}"),
    });
    if !view.outputs.is_empty() {
        lines.push("Outputs:".to_owned());
    }
    for output in &view.outputs {
        lines.push(format!(
            "  {} #{}  {} -> {}  {} ZEC{}",
            output.pool,
            output.index,
            wallet_party(output.from.as_ref(), "external"),
            wallet_party(output.to.as_ref(), "external address"),
            format_zec(output.value_zatoshi),
            if output.change { "  (change)" } else { "" }
        ));
        if let Some(address) = &output.to_address {
            lines.push(format!("    To: {address}"));
        }
        match &output.memo {
            Some(WalletTransactionMemo::Text(text)) if text.is_empty() => {
                lines.push("    Memo: (empty text)".to_owned())
            }
            Some(WalletTransactionMemo::Text(text)) => lines.push(format!("    Memo: {text}")),
            Some(WalletTransactionMemo::Hex(hex)) => {
                lines.push(format!("    Memo (not text): 0x{hex}"))
            }
            None => {}
        }
    }
    if !view.spends.is_empty() {
        lines.push("Spent:".to_owned());
    }
    for spend in &view.spends {
        lines.push(format!(
            "  account {}  {}  {} ZEC",
            spend.account,
            spend.pool,
            format_zec(spend.value_zatoshi)
        ));
    }
    Ok(lines.join("\n"))
}

pub(crate) fn render_activity_history(
    activity: &[serde_json::Value],
    json: bool,
) -> Result<String> {
    if json {
        Ok(serde_json::to_string_pretty(activity)?)
    } else {
        activity_lines(activity)
    }
}

impl Runtime {
    #[allow(clippy::too_many_arguments)]
    pub fn wallet_activity(
        &self,
        name: &InstanceName,
        limit: Option<u32>,
        account: Option<u8>,
        kind: Option<&str>,
        status: Option<&str>,
        before: Option<&str>,
        json: bool,
    ) -> Result<()> {
        let (dashboard, client) = self.instance_client(name)?;
        self.wallet_activity_with(
            name,
            &dashboard,
            &client,
            std::io::stdout().lock(),
            limit,
            account,
            kind,
            status,
            before,
            json,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn wallet_activity_with(
        &self,
        name: &InstanceName,
        dashboard: &str,
        client: &reqwest::blocking::Client,
        mut out: impl std::io::Write,
        limit: Option<u32>,
        account: Option<u8>,
        kind: Option<&str>,
        status: Option<&str>,
        before: Option<&str>,
        json: bool,
    ) -> Result<()> {
        let activity = activity_history(
            dashboard, client, name, limit, account, kind, status, before,
        )?;
        writeln!(out, "{}", render_activity_history(&activity, json)?)?;
        Ok(())
    }

    pub fn wallet_transaction(
        &self,
        name: &InstanceName,
        txid: &str,
        account: Option<u8>,
        json: bool,
    ) -> Result<()> {
        let (dashboard, client) = self.instance_client(name)?;
        let view = wallet_transaction(&dashboard, &client, name, txid, account)?;
        if json {
            println!("{}", serde_json::to_string_pretty(&view)?);
        } else {
            println!("{}", wallet_transaction_lines(&view, account)?);
        }
        Ok(())
    }

    pub fn wallet_balances(&self, name: &InstanceName, json: bool) -> Result<()> {
        let (dashboard, client) = self.instance_client(name)?;
        let accounts = account_balances(&dashboard, &client, name)?;
        if json {
            println!("{}", serde_json::to_string_pretty(&accounts)?);
        } else {
            println!("{}", balance_lines(&accounts));
        }
        Ok(())
    }

    pub fn wallet_quote(
        &self,
        name: &InstanceName,
        from: u8,
        source_pool: &str,
        destination_pool: &str,
        json: bool,
    ) -> Result<()> {
        let (dashboard, client) = self.instance_client(name)?;
        self.wallet_quote_with(
            name,
            &dashboard,
            &client,
            std::io::stdout().lock(),
            from,
            source_pool,
            destination_pool,
            json,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn wallet_quote_with(
        &self,
        name: &InstanceName,
        dashboard: &str,
        client: &reqwest::blocking::Client,
        mut out: impl std::io::Write,
        from: u8,
        source_pool: &str,
        destination_pool: &str,
        json: bool,
    ) -> Result<()> {
        require_wallet_ready(dashboard, client, name)?;
        let quote = send_quote(dashboard, client, name, from, source_pool, destination_pool)?;
        let route = RouteQuote {
            from_account: from,
            source_pool,
            destination_pool,
            quote: &quote,
        };
        if json {
            writeln!(out, "{}", serde_json::to_string_pretty(&route)?)?;
        } else {
            writeln!(out, "{}", quote_lines(name, &route))?;
        }
        Ok(())
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct Account {
    pub(crate) id: u8,
    pub(crate) transparent_address: String,
    pub(crate) unified_address: String,
    pub(crate) transparent_zatoshi: u64,
    pub(crate) ironwood_zatoshi: u64,
    /// Absent from servers without NU8 support; `None` until NU8 is active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pq_transparent_address: Option<String>,
    #[serde(default)]
    pub(crate) pq_transparent_zatoshi: u64,
}

#[derive(Debug, Deserialize)]
struct ServerStatus {
    wallet_sync: WalletSyncStatus,
    #[serde(default)]
    mining_mode: Option<String>,
}

#[derive(Debug, Deserialize)]
struct WalletSyncStatus {
    state: String,
    error: Option<String>,
}

/// The instance's mining mode. A server that predates mining modes only mined
/// as part of payments, which is `auto`.
fn mining_mode(
    dashboard: &str,
    client: &reqwest::blocking::Client,
    name: &InstanceName,
    deadline: Instant,
) -> Result<String> {
    let timeout = remaining(deadline)
        .ok_or_else(|| anyhow!("timed out"))
        .with_context(|| format!("checking the mining mode of environment {name}"))?;
    let status: ServerStatus = client
        .get(format!("{dashboard}/api/v1/status"))
        .timeout(timeout)
        .send()
        .map_err(anyhow::Error::from)
        .and_then(decode_response)
        .with_context(|| format!("checking the mining mode of environment {name}"))?;
    Ok(status.mining_mode.unwrap_or_else(|| "auto".to_owned()))
}

fn require_wallet_ready(
    dashboard: &str,
    client: &reqwest::blocking::Client,
    name: &InstanceName,
) -> Result<()> {
    let status: ServerStatus = client
        .get(format!("{dashboard}/api/v1/status"))
        .send()
        .map_err(anyhow::Error::from)
        .and_then(decode_response)
        .with_context(|| format!("checking wallet sync for environment {name}"))?;
    match status.wallet_sync.state.as_str() {
        "ready" => Ok(()),
        "syncing" => bail!("wallet for environment {name} is still syncing; try again later"),
        "error" => bail!(
            "wallet synchronization failed for environment {name}: {}",
            status
                .wallet_sync
                .error
                .as_deref()
                .unwrap_or("no error detail was provided")
        ),
        state => bail!("wallet for environment {name} has unknown sync state `{state}`"),
    }
}

pub(crate) fn account_balances(
    dashboard: &str,
    client: &reqwest::blocking::Client,
    name: &InstanceName,
) -> Result<Vec<Account>> {
    require_wallet_ready(dashboard, client, name)?;
    client
        .get(format!("{dashboard}/api/v1/accounts"))
        .send()
        .map_err(anyhow::Error::from)
        .and_then(decode_response)
        .with_context(|| format!("asking environment {name} for account balances"))
}

pub(crate) fn balance_lines(accounts: &[Account]) -> String {
    accounts
        .iter()
        .map(|account| {
            let mut lines = format!(
                "Account {}\n  Transparent  {} ZEC  {}\n  Ironwood     {} ZEC  {}",
                account.id,
                format_zec(account.transparent_zatoshi),
                account.transparent_address,
                format_zec(account.ironwood_zatoshi),
                account.unified_address
            );
            if let Some(address) = &account.pq_transparent_address {
                lines.push_str(&format!(
                    "\n  PQ (Bonsai)  {} ZEC  {address}",
                    format_zec(account.pq_transparent_zatoshi)
                ));
            }
            lines
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn send_quote(
    dashboard: &str,
    client: &reqwest::blocking::Client,
    name: &InstanceName,
    from: u8,
    source_pool: &str,
    destination_pool: &str,
) -> Result<SendQuote> {
    send_quote_request(client, dashboard, from, source_pool, destination_pool)
        .send()
        .map_err(anyhow::Error::from)
        .and_then(decode_response)
        .with_context(|| {
            format!(
                "asking environment {name} to quote account {from} from {source_pool} to {destination_pool}"
            )
        })
}

#[derive(Serialize)]
struct RouteQuote<'a> {
    from_account: u8,
    source_pool: &'a str,
    destination_pool: &'a str,
    #[serde(flatten)]
    quote: &'a SendQuote,
}

fn quote_lines(name: &InstanceName, route: &RouteQuote) -> String {
    let RouteQuote {
        from_account,
        source_pool,
        destination_pool,
        quote,
    } = route;
    let mut lines = vec![
        format!(
            "Maximum-spend quote for account {from_account} ({source_pool} -> {destination_pool}) on {name}"
        ),
        format!(
            "  Available     {} ZEC",
            format_zec(quote.available_zatoshi)
        ),
        format!("  Fee           {} ZEC", format_zec(quote.fee_zatoshi)),
        format!("  Maximum send  {} ZEC", format_zec(quote.max_zatoshi)),
    ];
    if let Some(anchor_height) = quote.anchor_wait() {
        lines.push(format!(
            "{} ZEC received in the latest block becomes spendable at block {anchor_height}; \
             `--max` includes it once that block is mined.",
            format_zec(quote.pending_zatoshi)
        ));
    } else if quote.max_zatoshi == 0 {
        lines.push(format!(
            "Account {from_account} has nothing spendable in the {source_pool} pool after the fee."
        ));
    }
    lines.push(
        "This is a snapshot of the current wallet, not a reservation. Nothing was sent.".to_owned(),
    );
    lines.join("\n")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RuntimeStatus {
    pub(crate) node_height: Option<u64>,
    pub(crate) lightwalletd_height: Option<u64>,
    pub(crate) wallet_scanned_height: Option<u64>,
    pub(crate) wallet_sync_state: String,
    pub(crate) settled: bool,
    pub(crate) settlement_blocker: Option<String>,
}
pub(crate) fn runtime_status(endpoints: &Endpoints, timeout: Duration) -> Result<RuntimeStatus> {
    let response = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(timeout)
        .build()?
        .get(format!("{}/api/v1/status", endpoints.dashboard))
        .send()
        .context("reading runtime status")?;
    let status = response.status();
    if !status.is_success() {
        bail!("runtime status returned {status}");
    }
    response.json().context("decoding runtime status")
}
