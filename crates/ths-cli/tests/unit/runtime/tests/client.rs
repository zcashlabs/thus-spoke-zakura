use super::*;

#[test]
fn explorer_reads_detail_routes_and_preserves_every_field() {
    let body = serde_json::json!({
        "txid": "transaction", "hash": "block", "height": 100, "confirmations": 2,
        "vin": [{"txid": "previous", "vout": 0, "valueZat": 100_000,
            "scriptPubKey": {"addresses": ["tmInput"]}}],
        "vout": [{"n": 0, "valueZat": 90_000, "scriptPubKey": {"addresses": ["tmOutput"]}}],
        "ironwood": {"actions": [{"nullifier": "nf"}]}, "finalironwoodroot": "root",
        "future_server_field": {"large_integer": u64::MAX, "optional": null}
    });
    for (resource, id) in [
        ("transactions", "transaction"),
        ("blocks", "0"),
        ("blocks", "block"),
    ] {
        let (url, requests) = serve(vec![("200 OK", body.to_string())]);
        let value =
            explorer_data(&url, &reqwest::blocking::Client::new(), resource, Some(id)).unwrap();
        assert_eq!(value, body);
        assert_eq!(
            requests.recv().unwrap().0,
            format!("GET /api/v1/{resource}/{id} HTTP/1.1")
        );
        assert!(requests.try_recv().is_err());
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&render_explorer(&value, true).unwrap())
                .unwrap(),
            body
        );
        let human = render_explorer(&value, false).unwrap();
        for (key, field) in body.as_object().unwrap() {
            assert!(
                human.contains(&format!(
                    "{key}: {}",
                    serde_json::to_string_pretty(field).unwrap()
                )),
                "{human}"
            );
        }
    }
}

#[test]
fn explorer_block_without_id_looks_up_the_node_tip_by_hash() {
    let (url, requests) = serve(vec![
        (
            "200 OK",
            r#"{"node":{"blocks":100,"bestblockhash":"tip"},"wallet_sync":{"state":"syncing"}}"#,
        ),
        (
            "200 OK",
            r#"{"hash":"tip","height":100,"finalironwoodroot":"root"}"#,
        ),
    ]);
    let value = explorer_data(&url, &reqwest::blocking::Client::new(), "blocks", None).unwrap();
    assert_eq!(value["hash"], "tip");
    assert_eq!(value["finalironwoodroot"], "root");
    assert_eq!(requests.recv().unwrap().0, "GET /api/v1/status HTTP/1.1");
    assert_eq!(
        requests.recv().unwrap().0,
        "GET /api/v1/blocks/tip HTTP/1.1"
    );
}

#[test]
fn explorer_preserves_server_not_found_messages_and_other_failures() {
    for (resource, message) in [
        (
            "transactions",
            "No transaction with that ID on this chain. It may not have been mined yet.",
        ),
        ("blocks", "No block at that height or hash on this chain."),
    ] {
        let body = serde_json::json!({"error":{"message":message,"status":404}}).to_string();
        let (url, requests) = serve(vec![("404 Not Found", body.clone())]);
        let error = explorer_data(
            &url,
            &reqwest::blocking::Client::new(),
            resource,
            Some("unknown"),
        )
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("rejected (404 Not Found): {body}")
        );
        assert_eq!(requests.try_iter().count(), 1);
    }
    for (status, body, expected) in [
        (
            "500 Internal Server Error",
            "node unavailable",
            "rejected (500 Internal Server Error): node unavailable",
        ),
        ("200 OK", "not JSON", "decoding response"),
        ("drop", "", "error sending request"),
    ] {
        let (url, _requests) = serve(vec![(status, body)]);
        let error = explorer_data(
            &url,
            &reqwest::blocking::Client::new(),
            "transactions",
            Some("txid"),
        )
        .unwrap_err();
        assert!(error.to_string().contains(expected), "{error:#}");
    }
}

#[test]
fn chain_changes_forward_the_command_and_report_retention_failures_in_both_outputs() {
    let response = serde_json::json!({
        "depth":3,"old_tip":{"height":108,"hash":"old-tip"},
        "new_tip":{"height":108,"hash":"new-tip"},
        "removed_hashes":["a","b","c"],"replacement_hashes":["d","e","f"],
        "retained_txids":["kept"],"failed_transactions":[{"txid":"dropped","error":"invalid anchor"}]
    });
    for (operation, keep_txs, body) in [
        (
            "reorg",
            true,
            serde_json::json!({"depth":3,"keep_txs":true}),
        ),
        (
            "reorg",
            false,
            serde_json::json!({"depth":3,"keep_txs":false}),
        ),
        ("rollback", false, serde_json::json!({"depth":3})),
    ] {
        let (url, requests) = serve(vec![("200 OK", response.to_string())]);
        let result = change_chain(
            &url,
            &reqwest::blocking::Client::new(),
            operation,
            3,
            keep_txs,
        )
        .unwrap();
        let (request_line, request_body) = requests.recv().unwrap();
        assert_eq!(request_line, format!("POST /api/v1/{operation} HTTP/1.1"));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&request_body).unwrap(),
            body
        );
        let json = render_chain_change(&result, &name("alpha"), operation, true).unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&json).unwrap(),
            response
        );
        let text = render_chain_change(&result, &name("alpha"), operation, false).unwrap();
        assert!(text.contains("3 blocks on alpha"));
        assert!(text.contains("New tip: 108 (new-tip)"));
        assert!(text.contains("Not retained: dropped: invalid anchor"));
        assert!(text.starts_with(if operation == "reorg" {
            "Reorganized"
        } else {
            "Rolled back"
        }));
    }
}

#[test]
fn explorer_tip_lookup_fails_without_fetching_another_block() {
    for (status, body, expected) in [
        (
            "200 OK",
            r#"{"node":null}"#,
            "the environment did not report a node tip",
        ),
        (
            "200 OK",
            r#"{"node":{}}"#,
            "the environment did not report a node tip",
        ),
        (
            "503 Service Unavailable",
            "still starting",
            "rejected (503 Service Unavailable): still starting",
        ),
    ] {
        let (url, requests) = serve(vec![(status, body)]);
        let error =
            explorer_data(&url, &reqwest::blocking::Client::new(), "blocks", None).unwrap_err();
        assert_eq!(error.to_string(), expected);
        assert_eq!(requests.recv().unwrap().0, "GET /api/v1/status HTTP/1.1");
        assert!(requests.try_recv().is_err());
    }
}

#[test]
fn chain_changes_do_not_retry_rejected_or_lost_responses() {
    for status in ["409 Conflict", "drop"] {
        let (url, requests) = serve(vec![(status, "busy")]);
        let error =
            change_chain(&url, &reqwest::blocking::Client::new(), "reorg", 3, false).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("inspect the current tip before retrying")
        );
        assert_eq!(requests.recv().unwrap().0, "POST /api/v1/reorg HTTP/1.1");
        assert!(requests.try_recv().is_err());
    }
}

#[test]
fn explorer_rejects_dot_only_ids_without_a_request() {
    for resource in ["blocks", "transactions"] {
        for id in [".", ".."] {
            let (url, requests) = serve(vec![("200 OK", r#"{"blocks":[],"next_before":null}"#)]);
            let error = explorer_data(&url, &reqwest::blocking::Client::new(), resource, Some(id))
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                format!("invalid explorer identifier: {id:?}")
            );
            assert!(requests.try_recv().is_err());
        }
    }
}

#[test]
fn explorer_encodes_ids_as_a_single_path_segment() {
    let (url, requests) = serve(vec![("404 Not Found", "missing")]);
    assert!(
        explorer_data(
            &url,
            &reqwest::blocking::Client::new(),
            "transactions",
            Some("a/b?c#d")
        )
        .is_err()
    );
    assert_eq!(
        requests.recv().unwrap().0,
        "GET /api/v1/transactions/a%2Fb%3Fc%23d HTTP/1.1"
    );
}

/// Mining journals do real file locking, so tests need an isolated root
/// instead of sharing one.
fn runtime_with_instance_dir(instance: &InstanceName) -> (tempfile::TempDir, Runtime) {
    let dir = tempfile::tempdir().unwrap();
    let runtime = Runtime {
        root: dir.path().to_path_buf(),
    };
    fs::create_dir_all(runtime.instance_dir(instance)).unwrap();
    (dir, runtime)
}

#[test]
fn mine_polls_until_completion_and_reports_the_confirmed_count() {
    let (url, requests) = serve(vec![
        (
            "202 Accepted",
            r#"{"id":"job-1","requested_blocks":3,"completed_blocks":0,"state":"mining","error":null,"progress_uncertain":false}"#,
        ),
        (
            "200 OK",
            r#"{"id":"job-1","requested_blocks":3,"completed_blocks":1,"state":"mining","error":null,"progress_uncertain":false}"#,
        ),
        (
            "200 OK",
            r#"{"id":"job-1","requested_blocks":3,"completed_blocks":3,"state":"completed","error":null,"progress_uncertain":false,"hashes":["a","b","c"]}"#,
        ),
    ]);
    let client = reqwest::blocking::Client::new();
    let alpha = name("alpha");
    let (_dir, runtime) = runtime_with_instance_dir(&alpha);

    let mut out = Vec::new();
    runtime
        .mine_with(
            &alpha,
            &url,
            &client,
            &mut out,
            Instant::now() + Duration::from_secs(5),
            3,
            false,
        )
        .unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("New tip: c"), "{text}");

    // The POST carries a JSON body; the two GET polls that follow carry none.
    let mut requests = requests.try_iter();
    let post: serde_json::Value = serde_json::from_str(&requests.next().unwrap().1).unwrap();
    assert_eq!(post["blocks"], 3);
    assert!(post["idempotency_key"].is_string());
    assert_eq!(requests.count(), 2, "expected exactly two GET polls");

    // A completed job's key is forgotten, so mining the same count again
    // starts a fresh job rather than replaying this frozen one.
    assert!(
        IntentJournal::open(&runtime.instance_dir(&alpha), "mining")
            .unwrap()
            .read()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn mine_reports_partial_progress_alongside_the_servers_error() {
    let (url, _requests) = serve(vec![
        (
            "202 Accepted",
            r#"{"id":"job-1","requested_blocks":5,"completed_blocks":0,"state":"mining","error":null,"progress_uncertain":false}"#,
        ),
        (
            "200 OK",
            r#"{"id":"job-1","requested_blocks":5,"completed_blocks":2,"state":"failed","error":"generate failed","progress_uncertain":true}"#,
        ),
    ]);
    let client = reqwest::blocking::Client::new();
    let alpha = name("alpha");
    let (_dir, runtime) = runtime_with_instance_dir(&alpha);

    let mut out = Vec::new();
    let error = runtime
        .mine_with(
            &alpha,
            &url,
            &client,
            &mut out,
            Instant::now() + Duration::from_secs(5),
            5,
            true,
        )
        .unwrap_err();
    assert_eq!(error.to_string(), "generate failed");

    let output = json_stdout(&out);
    assert_eq!(output["id"], "job-1");
    assert_eq!(output["blocks"], 2);
    assert_eq!(output["requested_blocks"], 5);
    assert_eq!(output["state"], "failed");
    assert_eq!(output["progress_uncertain"], true);
    assert_eq!(output["error"], "generate failed");

    // A terminal job, failed or not, is forgotten the same way.
    assert!(
        IntentJournal::open(&runtime.instance_dir(&alpha), "mining")
            .unwrap()
            .read()
            .unwrap()
            .is_empty()
    );
}

/// Always fails to write, as a broken pipe or a full disk would.
struct FailingWriter;

impl std::io::Write for FailingWriter {
    fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
        Err(std::io::Error::other("the pipe is closed"))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn mine_keeps_the_journal_key_when_writing_the_json_result_fails() {
    let (url, _requests) = serve(vec![(
        "202 Accepted",
        r#"{"id":"job-1","requested_blocks":1,"completed_blocks":1,"state":"completed","error":null,"progress_uncertain":false,"hashes":["tip"]}"#,
    )]);
    let client = reqwest::blocking::Client::new();
    let alpha = name("alpha");
    let (_dir, runtime) = runtime_with_instance_dir(&alpha);

    runtime
        .mine_with(
            &alpha,
            &url,
            &client,
            FailingWriter,
            Instant::now() + Duration::from_secs(5),
            1,
            true,
        )
        .unwrap_err();

    // The job completed, but its result was never actually delivered, so the
    // key must survive: clearing it here would let a retry start a second
    // job for output the caller never received.
    let saved = IntentJournal::open(&runtime.instance_dir(&alpha), "mining")
        .unwrap()
        .read()
        .unwrap();
    assert_eq!(saved.len(), 1);
    assert!(saved.contains_key("mine:1"));
}

#[test]
fn submission_retries_pause_between_attempts_instead_of_busy_looping() {
    // Each attempt fails instantly (a dropped connection, not a stall), so
    // without a pause between attempts this would retry as fast as the
    // network allows instead of at a reasonable rate.
    let (url, requests) = serve(vec![("drop", ""); 20]);
    let client = reqwest::blocking::Client::new();
    let alpha = name("alpha");
    let (_dir, runtime) = runtime_with_instance_dir(&alpha);

    let mut out = Vec::new();
    let error = runtime
        .mine_with(
            &alpha,
            &url,
            &client,
            &mut out,
            Instant::now() + Duration::from_millis(900),
            1,
            false,
        )
        .unwrap_err();
    let full_error = format!("{error:#}");
    assert!(
        full_error.contains("may have been accepted"),
        "{full_error}"
    );

    let attempts = requests.try_iter().count();
    assert!(
        attempts <= 6,
        "expected a handful of paused attempts within ~900ms, got {attempts}"
    );
}

#[test]
fn mine_status_line_reports_progress_for_every_state() {
    let mining = MiningJob {
        id: "job-1".into(),
        requested_blocks: 5,
        completed_blocks: 2,
        state: MiningJobState::Mining,
        error: None,
        progress_uncertain: false,
        hashes: None,
    };
    assert_eq!(
        mine_status_line(&mining, &name("alpha")),
        "2 of 5 blocks confirmed on alpha. Mining blocks…"
    );

    let syncing = MiningJob {
        state: MiningJobState::Syncing,
        completed_blocks: 5,
        ..mining.clone()
    };
    assert_eq!(
        mine_status_line(&syncing, &name("alpha")),
        "5 of 5 blocks confirmed on alpha. Synchronizing wallet…"
    );

    let completed_without_hashes = MiningJob {
        state: MiningJobState::Completed,
        ..syncing.clone()
    };
    assert_eq!(
        mine_status_line(&completed_without_hashes, &name("alpha")),
        "5 of 5 blocks confirmed on alpha. Mining completed. Wallet synchronized."
    );

    let completed = MiningJob {
        hashes: Some(vec!["aaa".into(), "the-tip".into()]),
        ..completed_without_hashes
    };
    assert_eq!(
        mine_status_line(&completed, &name("alpha")),
        "5 of 5 blocks confirmed on alpha. Mining completed. Wallet synchronized. New tip: the-tip"
    );

    let uncertain_failure = MiningJob {
        state: MiningJobState::Failed,
        completed_blocks: 1,
        progress_uncertain: true,
        ..mining
    };
    assert_eq!(
        mine_status_line(&uncertain_failure, &name("alpha")),
        "At least 1 of 5 blocks confirmed on alpha; the last mining result is uncertain. Mining job job-1 failed."
    );
}

#[test]
fn a_dropped_poll_connection_is_retried_within_the_deadline() {
    // Distinct from a stalled poll: the connection is reset immediately, not
    // held open past the attempt timeout. The job may still be running on
    // the server, so a disconnected poll must not be treated as the job
    // itself having failed.
    let (url, requests) = serve(vec![
        (
            "202 Accepted",
            r#"{"id":"job-1","requested_blocks":1,"completed_blocks":0,"state":"mining","error":null,"progress_uncertain":false}"#.to_owned(),
        ),
        ("drop", String::new()),
        (
            "200 OK",
            r#"{"id":"job-1","requested_blocks":1,"completed_blocks":1,"state":"completed","error":null,"progress_uncertain":false,"hashes":["tip"]}"#.to_owned(),
        ),
    ]);
    let client = reqwest::blocking::Client::new();
    let alpha = name("alpha");
    let (_dir, runtime) = runtime_with_instance_dir(&alpha);

    let started = Instant::now();
    let mut out = Vec::new();
    runtime
        .mine_with(
            &alpha,
            &url,
            &client,
            &mut out,
            Instant::now() + Duration::from_secs(10),
            1,
            false,
        )
        .unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "a dropped poll connection should be retried almost immediately: {:?}",
        started.elapsed()
    );
    assert_eq!(requests.try_iter().count(), 3);
}

#[test]
fn a_stalled_poll_times_out_within_the_deadline_instead_of_hanging() {
    // The server holds the connection open without answering. A single
    // stalled request must not itself consume the whole deadline: the
    // per-attempt timeout bounds it well below that.
    let (url, _requests) = serve(vec![
        (
            "202 Accepted",
            r#"{"id":"job-1","requested_blocks":1,"completed_blocks":0,"state":"mining","error":null,"progress_uncertain":false}"#.to_owned(),
        ),
        ("hang", String::new()),
    ]);
    let client = reqwest::blocking::Client::new();
    let alpha = name("alpha");
    let (_dir, runtime) = runtime_with_instance_dir(&alpha);

    let started = Instant::now();
    let mut out = Vec::new();
    let error = runtime
        .mine_with(
            &alpha,
            &url,
            &client,
            &mut out,
            Instant::now() + Duration::from_millis(500),
            1,
            false,
        )
        .unwrap_err();
    assert!(error.to_string().contains("job-1"), "{error}");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "a stalled poll must not block anywhere close to the overall deadline: {:?}",
        started.elapsed()
    );

    // Still running, not a terminal state: the key survives so a retry picks
    // the same job back up instead of starting a second one.
    let saved = IntentJournal::open(&runtime.instance_dir(&alpha), "mining")
        .unwrap()
        .read()
        .unwrap();
    assert_eq!(saved.len(), 1);
    assert!(saved.contains_key("mine:1"));
}

#[test]
fn an_unresolved_submission_key_survives_for_the_next_invocation() {
    // The initial POST fails outright (no response at all), the failure mode
    // a same-process retry cannot paper over once its own deadline is spent.
    // The next `ths mine` with the same block count must still find and
    // reuse the saved key rather than minting a new one.
    let unreachable = "http://127.0.0.1:1";
    let client = reqwest::blocking::Client::new();
    let alpha = name("alpha");
    let (_dir, runtime) = runtime_with_instance_dir(&alpha);

    let mut out = Vec::new();
    runtime
        .mine_with(
            &alpha,
            unreachable,
            &client,
            &mut out,
            Instant::now() + Duration::from_millis(300),
            5,
            false,
        )
        .unwrap_err();

    let journal = IntentJournal::open(&runtime.instance_dir(&alpha), "mining").unwrap();
    let first_attempt_key = journal.read().unwrap().get("mine:5").unwrap().clone();
    drop(journal);

    let (url, requests) = serve(vec![(
        "202 Accepted",
        r#"{"id":"job-1","requested_blocks":5,"completed_blocks":5,"state":"completed","error":null,"progress_uncertain":false,"hashes":["a"]}"#,
    )]);
    let mut out = Vec::new();
    runtime
        .mine_with(
            &alpha,
            &url,
            &client,
            &mut out,
            Instant::now() + Duration::from_secs(5),
            5,
            false,
        )
        .unwrap();

    let post: serde_json::Value =
        serde_json::from_str(&requests.try_iter().next().unwrap().1).unwrap();
    assert_eq!(post["idempotency_key"], first_attempt_key);
}

#[test]
fn activity_output_distinguishes_routes_and_hides_the_treasury() {
    let activity: Vec<serde_json::Value> = serde_json::from_str(
        r#"[
            {"id":"f","kind":"faucet","from_account":6,"to_account":1,"to_address":null,"source_pool":"ironwood","destination_pool":"ironwood","amount_zatoshi":125000000,"txid":"faucet-tx","block_hash":"faucet-block","status":"confirmed","created_at":"2026-10-12 10:30:00","last_error":null},
            {"id":"s","kind":"send","from_account":1,"to_account":2,"to_address":null,"source_pool":"transparent","destination_pool":"ironwood","amount_zatoshi":50000000,"txid":"shield-tx","block_hash":null,"status":"broadcast","created_at":"2026-10-12 10:31:00","last_error":null},
            {"id":"u","kind":"send","from_account":2,"to_account":3,"to_address":null,"source_pool":"ironwood","destination_pool":"transparent","amount_zatoshi":25000000,"txid":"unshield-tx","block_hash":null,"status":"preparing","created_at":"2026-10-12 10:32:00","last_error":"wallet is still syncing"},
            {"id":"e","kind":"send","from_account":4,"to_account":null,"to_address":"uregtest1external","source_pool":"ironwood","destination_pool":"ironwood","amount_zatoshi":10000000,"txid":"","block_hash":null,"status":"preparing","created_at":"2026-10-12 10:33:00","last_error":null}
        ]"#,
    )
    .unwrap();

    let output = activity_lines(&activity).unwrap();
    for expected in [
        "faucet  confirmed  1.25 ZEC",
        "faucet (ironwood) -> account 1 (ironwood)",
        "shield  broadcast  0.5 ZEC",
        "unshield  preparing  0.25 ZEC",
        "account 4 (ironwood) -> uregtest1external (ironwood)",
        "Transaction: faucet-tx",
        "Confirmed in: faucet-block",
        "Error: wallet is still syncing",
        "Created: 2026-10-12 10:30:00",
    ] {
        assert!(
            output.contains(expected),
            "missing `{expected}` from {output}"
        );
    }
    assert!(!output.contains("account 6"));
    assert!(!output.contains("Transaction: \n"));
}

#[test]
fn activity_output_names_external_recipients_of_a_batch() {
    let activity: Vec<serde_json::Value> = serde_json::from_str(
        r#"[
            {"id":"m","kind":"send","direction":"outgoing","from_accounts":[1],"to_accounts":[2,3],"to_address":null,"external_addresses":["tmexternal"],"source_pool":"ironwood","destination_pool":null,"destination_pools":["ironwood","transparent"],"amount_zatoshi":35000000,"txid":"mixed-tx","block_hash":null,"status":"broadcast","last_error":null},
            {"id":"x","kind":"send","direction":"outgoing","from_accounts":[1],"to_accounts":[],"to_address":null,"external_addresses":["tmfirst","tmsecond"],"source_pool":"ironwood","destination_pool":"transparent","amount_zatoshi":20000000,"txid":"external-tx","block_hash":null,"status":"broadcast","last_error":null}
        ]"#,
    )
    .unwrap();

    let output = activity_lines(&activity).unwrap();
    for expected in [
        "account 1 (ironwood) -> accounts 2, 3 and tmexternal (ironwood+transparent)",
        "account 1 (ironwood) -> tmfirst, tmsecond (transparent)",
    ] {
        assert!(
            output.contains(expected),
            "missing `{expected}` from {output}"
        );
    }
}

#[test]
fn activity_output_handles_empty_history_and_preserves_json_fields() {
    assert_eq!(activity_lines(&[]).unwrap(), "No wallet activity yet.");

    let activity = vec![serde_json::json!({
        "id": "a",
        "kind": "send",
        "from_account": 1,
        "to_account": null,
        "to_address": "uregtest1external",
        "source_pool": "ironwood",
        "destination_pool": "ironwood",
        "amount_zatoshi": 10,
        "txid": "",
        "block_hash": null,
        "status": "preparing",
        "created_at": "2026-10-12 10:30:00",
        "last_error": "wallet is still syncing",
        "future_server_field": {"kept": true},
    })];

    let output = render_activity_history(&activity, true).unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&output).unwrap(),
        serde_json::Value::Array(activity)
    );
}

#[test]
fn activity_output_renders_external_incoming_transactions() {
    let activity = vec![serde_json::json!({
        "id": "wallet:incoming:2",
        "kind": "transaction",
        "direction": "incoming",
        "from_account": null,
        "to_account": 2,
        "to_address": null,
        "source_pool": null,
        "destination_pool": "ironwood",
        "source_pools": [],
        "destination_pools": ["ironwood"],
        "amount_zatoshi": 100_000_000,
        "txid": "incoming",
        "block_hash": "block",
        "mined_height": 121,
        "status": "confirmed",
        "created_at": null,
        "last_error": null,
    })];

    let output = activity_lines(&activity).unwrap();
    assert!(output.contains("receive  confirmed  1 ZEC"), "{output}");
    assert!(
        output.contains("Route: external (unknown pool) -> account 2 (ironwood)"),
        "{output}"
    );
    assert!(output.contains("Mined at height: 121"), "{output}");
}

#[test]
fn activity_output_preserves_multi_account_routes() {
    let activity = vec![serde_json::json!({
        "id": "wallet:multi-account",
        "kind": "transaction",
        "direction": "incoming",
        "from_account": null,
        "to_account": null,
        "from_accounts": [],
        "to_accounts": [2, 3],
        "to_address": null,
        "source_pool": null,
        "destination_pool": "ironwood",
        "amount_zatoshi": 300_000_000,
        "txid": "multi-account",
        "block_hash": "block",
        "status": "confirmed",
        "created_at": null,
        "last_error": null,
    })];

    let output = activity_lines(&activity).unwrap();
    assert!(
        output.contains("Route: external (unknown pool) -> accounts 2, 3 (ironwood)"),
        "{output}"
    );
}

#[test]
fn activity_history_forwards_only_explicit_limits() {
    for (limit, expected_request) in [
        (None, "GET /api/v1/activity HTTP/1.1"),
        (Some(20), "GET /api/v1/activity?limit=20 HTTP/1.1"),
    ] {
        let (url, requests) = serve(vec![("200 OK", "[]")]);
        let activity = activity_history(
            &url,
            &reqwest::blocking::Client::new(),
            &name("alpha"),
            limit,
            None,
            None,
            None,
            None,
        )
        .unwrap();

        assert!(activity.is_empty());
        assert_eq!(requests.recv().unwrap().0, expected_request);
    }
}

#[test]
fn activity_history_forwards_filters_and_fetches_older_pages() {
    let entry = |id: &str| {
        serde_json::json!({
            "id": id,
            "kind": "send",
            "from_account": 2,
            "to_account": 3,
            "status": "confirmed",
            "amount_zatoshi": 100,
            "txid": id,
        })
        .to_string()
    };
    let (url, requests) = serve(vec![
        ("200 OK", format!("[{}]", entry("page-one"))),
        ("200 OK", format!("[{}]", entry("page-zero"))),
    ]);
    let client = reqwest::blocking::Client::new();

    let first = activity_history(
        &url,
        &client,
        &name("alpha"),
        Some(1),
        Some(2),
        Some("send"),
        Some("confirmed"),
        None,
    )
    .unwrap();
    let before = first[0]["id"].as_str().unwrap();
    let older = activity_history(
        &url,
        &client,
        &name("alpha"),
        Some(1),
        Some(2),
        Some("send"),
        Some("confirmed"),
        Some(before),
    )
    .unwrap();

    assert_eq!(older[0]["id"], "page-zero");
    assert_ne!(older[0]["id"], first[0]["id"]);
    assert_eq!(
        requests.recv().unwrap().0,
        "GET /api/v1/activity?limit=1&account=2&kind=send&status=confirmed HTTP/1.1"
    );
    assert_eq!(
        requests.recv().unwrap().0,
        format!(
            "GET /api/v1/activity?limit=1&account=2&kind=send&status=confirmed&before={before} HTTP/1.1"
        )
    );
}

#[test]
fn activity_history_reports_a_stale_cursor_from_the_server() {
    let (url, _requests) = serve(vec![(
        "409 Conflict",
        r#"{"error":{"message":"activity cursor is stale; reload from the first page","status":409}}"#,
    )]);

    let error = activity_history(
        &url,
        &reqwest::blocking::Client::new(),
        &name("alpha"),
        None,
        None,
        None,
        None,
        Some("wallet:send:old"),
    )
    .unwrap_err();

    assert!(format!("{error:#}").contains("409"), "{error:#}");
    assert!(
        format!("{error:#}").contains("activity cursor is stale"),
        "{error:#}"
    );
}

#[test]
fn wallet_faucet_keeps_funding_after_a_failed_account_and_keeps_its_keys() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = Runtime {
        root: dir.path().to_path_buf(),
    };
    let alpha = name("alpha");
    fs::create_dir_all(runtime.instance_dir(&alpha)).unwrap();
    let pending = r#"{"id":"a","kind":"faucet","from_account":null,"to_account":2,"source_pool":"ironwood","destination_pool":"ironwood","amount_zatoshi":100,"txid":"t","block_hash":null,"status":"broadcast"}"#;
    let funded = r#"{"id":"b","kind":"faucet","from_account":null,"to_account":3,"source_pool":"ironwood","destination_pool":"ironwood","amount_zatoshi":100,"txid":"u","block_hash":"b","status":"confirmed"}"#;
    let (url, requests) = serve(vec![
        ("422 Unprocessable Entity", "no funds"),
        ("200 OK", pending),
        ("200 OK", funded),
    ]);

    let mut out = Vec::new();
    let error = runtime
        .wallet_faucet_with(
            &alpha,
            &url,
            &reqwest::blocking::Client::new(),
            &mut out,
            Instant::now() + Duration::from_millis(500),
            &[1, 2, 3],
            100,
            "ironwood",
            true,
        )
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "2 of 3 faucet requests are pending or failed"
    );
    let output = json_stdout(&out);
    assert_eq!(output["funded"][0]["to_account"], 3);
    assert_eq!(output["pending"][0]["to_account"], 2);
    assert!(
        output["pending"][0]["idempotency_key"].is_string(),
        "{output}"
    );
    assert_eq!(output["failed"].as_array().unwrap().len(), 1);

    let requests: Vec<serde_json::Value> = requests
        .try_iter()
        .map(|(_, body)| serde_json::from_str(&body).unwrap())
        .collect();
    assert_eq!(requests.len(), 3);
    let journal = IntentJournal::open(&runtime.instance_dir(&alpha), "faucet").unwrap();
    for (account, request) in (1..=3).zip(&requests) {
        assert_eq!(request["account_id"], account);
        // the unfinished batch keeps every key, so a retry submits the same ones.
        assert_eq!(
            request["idempotency_key"],
            journal
                .key_for(&format!("wallet:ironwood:100:1,2,3:{account}"))
                .unwrap()
        );
    }
}

#[test]
fn balances_print_each_account_without_viewing_keys() {
    let accounts: Vec<Account> = serde_json::from_str(
        r#"[{"id":1,"name":"Account 1","unified_address":"uregtest1a","transparent_address":"tm1a","unified_full_viewing_key":"uviewregtest1a","transparent_zatoshi":50000000,"ironwood_zatoshi":500000000},
            {"id":2,"name":"Account 2","unified_address":"uregtest1b","transparent_address":"tm1b","unified_full_viewing_key":"uviewregtest1b","transparent_zatoshi":0,"ironwood_zatoshi":1,"pq_transparent_address":"turegtest1b","pq_transparent_zatoshi":20000000}]"#,
    )
    .unwrap();
    // Before NU8 an account has no post-quantum address, and no line for it.
    assert_eq!(
        balance_lines(&accounts),
        "Account 1\n  Transparent  0.5 ZEC  tm1a\n  Ironwood     5 ZEC  uregtest1a\n\
         Account 2\n  Transparent  0 ZEC  tm1b\n  Ironwood     0.00000001 ZEC  uregtest1b\n\
         \x20 PQ (Bonsai)  0.2 ZEC  turegtest1b"
    );
    assert_eq!(
        serde_json::to_value(&accounts).unwrap()[0],
        serde_json::json!({
            "id": 1,
            "transparent_address": "tm1a",
            "unified_address": "uregtest1a",
            "transparent_zatoshi": 50_000_000,
            "ironwood_zatoshi": 500_000_000,
            "pq_transparent_zatoshi": 0,
        })
    );
}

#[test]
fn balances_require_a_ready_wallet_before_reading_accounts() {
    let (url, requests) = serve(vec![
        (
            "200 OK",
            r#"{"wallet_sync":{"state":"ready","error":null}}"#,
        ),
        (
            "200 OK",
            r#"[{"id":1,"unified_address":"uregtest1a","transparent_address":"tm1a","transparent_zatoshi":50000000,"ironwood_zatoshi":500000000}]"#,
        ),
    ]);

    let accounts =
        account_balances(&url, &reqwest::blocking::Client::new(), &name("alpha")).unwrap();

    assert_eq!(accounts.len(), 1);
    assert_eq!(requests.try_iter().count(), 2);
}

#[test]
fn balances_reject_syncing_and_failed_wallets_before_reading_accounts() {
    for (status, expected) in [
        (
            r#"{"wallet_sync":{"state":"syncing","error":null}}"#,
            "wallet for environment alpha is still syncing; try again later",
        ),
        (
            r#"{"wallet_sync":{"state":"error","error":"lightwalletd is unavailable"}}"#,
            "wallet synchronization failed for environment alpha: lightwalletd is unavailable",
        ),
    ] {
        let (url, requests) = serve(vec![("200 OK", status)]);

        let error =
            account_balances(&url, &reqwest::blocking::Client::new(), &name("alpha")).unwrap_err();

        assert_eq!(error.to_string(), expected);
        assert_eq!(requests.try_iter().count(), 1);
    }
}

const READY: &str = r#"{"wallet_sync":{"state":"ready","error":null}}"#;

fn quote_with(
    runtime: &Runtime,
    instance: &InstanceName,
    url: &str,
    source_pool: &str,
    destination_pool: &str,
    json: bool,
) -> (Result<()>, String) {
    let mut out = Vec::new();
    let result = runtime.wallet_quote_with(
        instance,
        url,
        &reqwest::blocking::Client::new(),
        &mut out,
        2,
        source_pool,
        destination_pool,
        json,
    );
    (result, String::from_utf8(out).unwrap())
}

#[test]
fn quote_prints_the_route_and_server_fields_without_submitting_a_payment() {
    let (_dir, runtime, _) = payment_runtime();
    let demo = name("demo");
    fs::create_dir_all(runtime.instance_dir(&demo)).unwrap();
    const QUOTE: &str =
        r#"{"available_zatoshi":500000000,"fee_zatoshi":15000,"max_zatoshi":499985000}"#;

    let (url, requests) = serve(vec![("200 OK", READY), ("200 OK", QUOTE)]);
    let (result, out) = quote_with(&runtime, &demo, &url, "ironwood", "transparent", true);
    result.unwrap();
    assert_eq!(
        json_stdout(out.as_bytes()),
        serde_json::json!({
            "from_account": 2,
            "source_pool": "ironwood",
            "destination_pool": "transparent",
            "available_zatoshi": 500_000_000,
            "fee_zatoshi": 15_000,
            "max_zatoshi": 499_985_000,
            "pending_zatoshi": 0,
            "anchor_height": null,
        })
    );
    let requests: Vec<_> = requests.try_iter().collect();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].0, "GET /api/v1/status HTTP/1.1");
    assert_eq!(requests[1].0, "POST /api/v1/send/quote HTTP/1.1");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&requests[1].1).unwrap(),
        serde_json::json!({
            "from_account": 2,
            "source_pool": "ironwood",
            "destination_pool": "transparent",
        })
    );
    assert_eq!(
        fs::read_dir(runtime.instance_dir(&demo)).unwrap().count(),
        0
    );

    let (url, _requests) = serve(vec![("200 OK", READY), ("200 OK", QUOTE)]);
    let (result, out) = quote_with(&runtime, &demo, &url, "ironwood", "transparent", false);
    result.unwrap();
    assert_eq!(
        out,
        "Maximum-spend quote for account 2 (ironwood -> transparent) on demo\n  \
         Available     5 ZEC\n  \
         Fee           0.00015 ZEC\n  \
         Maximum send  4.99985 ZEC\n\
         This is a snapshot of the current wallet, not a reservation. Nothing was sent.\n"
    );
}

#[test]
fn quote_of_an_empty_pool_is_informational_and_succeeds() {
    let (_dir, runtime, alpha) = payment_runtime();
    const EMPTY: &str = r#"{"available_zatoshi":0,"fee_zatoshi":10000,"max_zatoshi":0}"#;

    let (url, _requests) = serve(vec![("200 OK", READY), ("200 OK", EMPTY)]);
    let (result, out) = quote_with(&runtime, &alpha, &url, "transparent", "ironwood", true);
    result.unwrap();
    assert_eq!(json_stdout(out.as_bytes())["max_zatoshi"], 0);
    assert_eq!(json_stdout(out.as_bytes())["available_zatoshi"], 0);

    let (url, _requests) = serve(vec![("200 OK", READY), ("200 OK", EMPTY)]);
    let (result, out) = quote_with(&runtime, &alpha, &url, "transparent", "ironwood", false);
    result.unwrap();
    for expected in [
        "  Available     0 ZEC\n",
        "  Fee           0.0001 ZEC\n",
        "  Maximum send  0 ZEC\n",
        "Account 2 has nothing spendable in the transparent pool after the fee.\n",
    ] {
        assert!(out.contains(expected), "missing `{expected}` from {out}");
    }
}

#[test]
fn quote_refuses_a_stale_wallet_and_reports_server_failures() {
    let (_dir, runtime, alpha) = payment_runtime();

    let (url, requests) = serve(vec![(
        "200 OK",
        r#"{"wallet_sync":{"state":"syncing","error":null}}"#,
    )]);
    let (result, out) = quote_with(&runtime, &alpha, &url, "ironwood", "ironwood", true);
    assert_eq!(
        result.unwrap_err().to_string(),
        "wallet for environment alpha is still syncing; try again later"
    );
    assert!(out.is_empty());
    assert_eq!(requests.try_iter().count(), 1);

    for (status, body, expected) in [
        (
            "400 Bad Request",
            r#"{"error":{"message":"source_pool must be transparent, ironwood or pq_transparent","status":400}}"#,
            "rejected (400 Bad Request)",
        ),
        (
            "500 Internal Server Error",
            r#"{"error":{"message":"proposing max spend: failed","status":500}}"#,
            "rejected (500 Internal Server Error)",
        ),
        ("200 OK", r#"{"max_zatoshi":1}"#, "decoding response"),
    ] {
        let (url, requests) = serve(vec![("200 OK", READY), (status, body)]);
        let (result, out) = quote_with(&runtime, &alpha, &url, "ironwood", "ironwood", true);
        let error = format!("{:#}", result.unwrap_err());
        assert!(
            error.starts_with(
                "asking environment alpha to quote account 2 from ironwood to ironwood: "
            ),
            "{error}"
        );
        assert!(error.contains(expected), "{error}");
        assert!(out.is_empty(), "{out}");
        assert_eq!(requests.try_iter().count(), 2);
    }
}

#[test]
fn uri_sends_resolve_the_amount_before_submission() {
    const WITH_AMOUNT: &str = r#"{"address":"uregtest1external","destination_pool":"ironwood","amount_zatoshi":123,"memo":"hi"}"#;
    const NO_AMOUNT: &str = r#"{"address":"uregtest1external","destination_pool":"ironwood","amount_zatoshi":null,"memo":"hi"}"#;
    const CONFIRMED: &str = r#"{"id":"uri-send","kind":"send","from_account":1,"to_account":null,"to_address":"uregtest1external","source_pool":"transparent","destination_pool":"ironwood","amount_zatoshi":123,"txid":"uri-txid","block_hash":"block","status":"confirmed","last_error":null}"#;
    let dir = tempfile::tempdir().unwrap();
    let runtime = Runtime {
        root: dir.path().to_path_buf(),
    };
    let alpha = name("alpha");
    fs::create_dir_all(runtime.instance_dir(&alpha)).unwrap();
    for (parsed, amount, valid) in [
        (WITH_AMOUNT, Some(TransferAmount::Exact(123)), false),
        (NO_AMOUNT, None, false),
        (WITH_AMOUNT, None, true),
        (NO_AMOUNT, Some(TransferAmount::Exact(123)), true),
    ] {
        let mut responses = vec![("200 OK", parsed)];
        if valid {
            responses.push(("200 OK", CONFIRMED));
        }
        let (url, requests) = serve(responses);
        let result = runtime.wallet_send_uri_with(
            &alpha,
            &url,
            &reqwest::blocking::Client::new(),
            1,
            "transparent",
            "zcash:uregtest1external",
            amount,
            true,
        );
        assert_eq!(result.is_ok(), valid, "{result:?}");
        let bodies: Vec<serde_json::Value> = requests
            .try_iter()
            .map(|(_, body)| serde_json::from_str(&body).unwrap())
            .collect();
        assert_eq!(bodies.len(), if valid { 2 } else { 1 });
        assert_eq!(
            bodies[0],
            serde_json::json!({"uri":"zcash:uregtest1external"})
        );
        if valid {
            assert_eq!(bodies[1]["to_address"], "uregtest1external");
            assert_eq!(bodies[1]["source_pool"], "transparent");
            assert_eq!(bodies[1]["destination_pool"], "ironwood");
            assert_eq!(bodies[1]["amount_zatoshi"], 123);
            assert_eq!(bodies[1]["memo"], "hi");
            assert!(bodies[1].get("to_account").is_none());
        }
    }
    for (status, response) in [
        ("400 Bad Request", "invalid URI"),
        ("200 OK", "not json"),
        ("200 OK", r#"{"address":"missing other fields"}"#),
    ] {
        let (url, requests) = serve(vec![(status, response)]);
        assert!(
            runtime
                .wallet_send_uri_with(
                    &alpha,
                    &url,
                    &reqwest::blocking::Client::new(),
                    1,
                    "transparent",
                    "invalid",
                    None,
                    true
                )
                .is_err()
        );
        assert_eq!(requests.try_iter().count(), 1);
    }
}

#[test]
fn max_send_quotes_then_submits_the_quoted_amount() {
    let (_dir, runtime, alpha) = payment_runtime();
    let confirmed = r#"{"id":"max-send","kind":"send","from_account":1,"to_account":2,"to_address":null,"source_pool":"ironwood","destination_pool":"transparent","amount_zatoshi":490,"txid":"max-txid","block_hash":"block","status":"confirmed","last_error":null}"#;
    let (url, requests) = serve(vec![
        (
            "200 OK",
            r#"{"available_zatoshi":500,"fee_zatoshi":10,"max_zatoshi":490}"#,
        ),
        ("200 OK", confirmed),
    ]);
    let mut out = Vec::new();

    runtime
        .wallet_send_with(
            &alpha,
            &url,
            &reqwest::blocking::Client::new(),
            &mut out,
            Instant::now() + Duration::from_secs(5),
            1,
            2,
            "ironwood",
            "transparent",
            TransferAmount::Max,
            None,
            true,
        )
        .unwrap();

    let requests: Vec<_> = requests.try_iter().collect();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].0.starts_with("POST /api/v1/send/quote "));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&requests[0].1).unwrap(),
        serde_json::json!({
            "from_account": 1,
            "source_pool": "ironwood",
            "destination_pool": "transparent",
        })
    );
    assert!(requests[1].0.starts_with("POST /api/v1/send "));
    let submitted: serde_json::Value = serde_json::from_str(&requests[1].1).unwrap();
    assert_eq!(submitted["amount_zatoshi"], 490);
    assert_eq!(json_stdout(&out)["amount_zatoshi"], 490);
}

const AUTO_STATUS: &str = r#"{"wallet_sync":{"state":"ready","error":null},"mining_mode":"auto"}"#;
const ANCHOR_JOB: &str = r#"{"id":"anchor-job","requested_blocks":1,"completed_blocks":1,"state":"completed","error":null,"progress_uncertain":false,"hashes":["anchor"]}"#;

#[test]
fn max_send_mines_the_anchor_block_in_auto_mode_and_sends_everything() {
    let (_dir, runtime, alpha) = payment_runtime();
    let confirmed = r#"{"id":"max-send","kind":"send","from_account":4,"to_account":5,"to_address":null,"source_pool":"ironwood","destination_pool":"ironwood","amount_zatoshi":149990000,"txid":"max-txid","block_hash":"block","status":"confirmed","last_error":null}"#;
    let (url, requests) = serve(vec![
        // 0.5 ZEC is spendable now; the 1 ZEC note mined at the tip is not.
        (
            "200 OK",
            r#"{"available_zatoshi":50000000,"fee_zatoshi":10000,"max_zatoshi":49990000,"pending_zatoshi":100000000,"anchor_height":108}"#,
        ),
        ("200 OK", AUTO_STATUS),
        ("201 Created", ANCHOR_JOB),
        (
            "200 OK",
            r#"{"available_zatoshi":150000000,"fee_zatoshi":10000,"max_zatoshi":149990000,"pending_zatoshi":0,"anchor_height":null}"#,
        ),
        ("200 OK", confirmed),
    ]);
    let mut out = Vec::new();

    runtime
        .wallet_send_with(
            &alpha,
            &url,
            &reqwest::blocking::Client::new(),
            &mut out,
            Instant::now() + Duration::from_secs(5),
            4,
            5,
            "ironwood",
            "ironwood",
            TransferAmount::Max,
            None,
            true,
        )
        .unwrap();

    let requests: Vec<_> = requests.try_iter().collect();
    let lines: Vec<_> = requests.iter().map(|request| request.0.as_str()).collect();
    assert_eq!(lines.len(), 5, "{lines:?}");
    assert!(lines[0].starts_with("POST /api/v1/send/quote "));
    assert!(lines[1].starts_with("GET /api/v1/status "));
    assert!(lines[2].starts_with("POST /api/v1/mining/jobs "));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&requests[2].1).unwrap()["blocks"],
        1
    );
    assert!(lines[3].starts_with("POST /api/v1/send/quote "));
    assert!(lines[4].starts_with("POST /api/v1/send "));
    let submitted: serde_json::Value = serde_json::from_str(&requests[4].1).unwrap();
    assert_eq!(submitted["amount_zatoshi"], 149_990_000);
    assert_eq!(json_stdout(&out)["amount_zatoshi"], 149_990_000);
}

const ANCHOR_WAIT_QUOTE: &str = r#"{"available_zatoshi":0,"fee_zatoshi":10000,"max_zatoshi":0,"pending_zatoshi":10000000,"anchor_height":108}"#;

/// Responses for `blocks` anchor rounds in which the quote still waits.
fn anchor_rounds(blocks: usize) -> Vec<(&'static str, &'static str)> {
    (0..blocks)
        .flat_map(|_| {
            [
                ("200 OK", ANCHOR_WAIT_QUOTE),
                ("200 OK", AUTO_STATUS),
                ("201 Created", ANCHOR_JOB),
            ]
        })
        .collect()
}

fn send_max_from_one(
    runtime: &Runtime,
    alpha: &InstanceName,
    url: &str,
    out: &mut Vec<u8>,
) -> Result<()> {
    runtime.wallet_send_with(
        alpha,
        url,
        &reqwest::blocking::Client::new(),
        out,
        Instant::now() + Duration::from_secs(5),
        1,
        3,
        "ironwood",
        "ironwood",
        TransferAmount::Max,
        None,
        true,
    )
}

#[test]
fn max_send_quotes_again_after_its_last_anchor_block() {
    let (_dir, runtime, alpha) = payment_runtime();
    let confirmed = r#"{"id":"max-send","kind":"send","from_account":1,"to_account":3,"to_address":null,"source_pool":"ironwood","destination_pool":"ironwood","amount_zatoshi":9990000,"txid":"max-txid","block_hash":"block","status":"confirmed","last_error":null}"#;
    let mut responses = anchor_rounds(3);
    responses.push((
        "200 OK",
        r#"{"available_zatoshi":10000000,"fee_zatoshi":10000,"max_zatoshi":9990000,"pending_zatoshi":0,"anchor_height":null}"#,
    ));
    responses.push(("200 OK", confirmed));
    let (url, requests) = serve(responses);
    let mut out = Vec::new();

    send_max_from_one(&runtime, &alpha, &url, &mut out).unwrap();

    let lines: Vec<_> = requests.try_iter().map(|request| request.0).collect();
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.starts_with("POST /api/v1/mining/jobs "))
            .count(),
        3,
        "{lines:?}"
    );
    assert!(
        lines[9].starts_with("POST /api/v1/send/quote "),
        "{lines:?}"
    );
    assert!(lines[10].starts_with("POST /api/v1/send "), "{lines:?}");
    assert_eq!(json_stdout(&out)["amount_zatoshi"], 9_990_000);
}

#[test]
fn max_send_stops_without_a_fourth_anchor_block_or_a_short_send() {
    let (_dir, runtime, alpha) = payment_runtime();
    let mut responses = anchor_rounds(3);
    responses.push(("200 OK", ANCHOR_WAIT_QUOTE));
    responses.push(("200 OK", AUTO_STATUS));
    let (url, requests) = serve(responses);

    let error = send_max_from_one(&runtime, &alpha, &url, &mut Vec::new()).unwrap_err();

    assert!(
        format!("{error:#}").contains("after mining 3 blocks"),
        "{error:#}"
    );
    let lines: Vec<_> = requests.try_iter().map(|request| request.0).collect();
    assert_eq!(lines.len(), 11, "{lines:?}");
    assert!(
        !lines
            .iter()
            .any(|line| line.starts_with("POST /api/v1/send "))
    );
}

#[test]
fn max_send_explains_an_anchor_wait_instead_of_sending_short_outside_auto_mode() {
    for mode in ["manual", "interval", "mempool"] {
        let (_dir, runtime, alpha) = payment_runtime();
        let (url, requests) = serve(vec![
            (
                "200 OK",
                r#"{"available_zatoshi":0,"fee_zatoshi":10000,"max_zatoshi":0,"pending_zatoshi":10000000,"anchor_height":108}"#
                    .to_owned(),
            ),
            (
                "200 OK",
                format!(r#"{{"wallet_sync":{{"state":"ready","error":null}},"mining_mode":"{mode}"}}"#),
            ),
        ]);

        let error = runtime
            .wallet_send_with(
                &alpha,
                &url,
                &reqwest::blocking::Client::new(),
                Vec::new(),
                Instant::now() + Duration::from_secs(5),
                1,
                3,
                "ironwood",
                "ironwood",
                TransferAmount::Max,
                None,
                true,
            )
            .unwrap_err();

        let message = format!("{error:#}");
        assert!(message.contains("0.1 ZEC"), "{mode}: {message}");
        assert!(message.contains("block 108"), "{mode}: {message}");
        assert!(message.contains("ths mine 1"), "{mode}: {message}");
        // No mining job and no send: the command must not pay a partial Max.
        assert_eq!(requests.try_iter().count(), 2, "{mode}");
    }
}

#[test]
fn quote_reports_funds_waiting_for_the_anchor_block() {
    let (_dir, runtime, alpha) = payment_runtime();
    const WAITING: &str = r#"{"available_zatoshi":50000000,"fee_zatoshi":10000,"max_zatoshi":49990000,"pending_zatoshi":100000000,"anchor_height":108}"#;

    let (url, _requests) = serve(vec![("200 OK", READY), ("200 OK", WAITING)]);
    let (result, out) = quote_with(&runtime, &alpha, &url, "ironwood", "ironwood", false);
    result.unwrap();
    assert!(
        out.contains(
            "  Maximum send  0.4999 ZEC\n\
             1 ZEC received in the latest block becomes spendable at block 108; \
             `--max` includes it once that block is mined.\n"
        ),
        "{out}"
    );

    let (url, _requests) = serve(vec![("200 OK", READY), ("200 OK", WAITING)]);
    let (result, out) = quote_with(&runtime, &alpha, &url, "ironwood", "ironwood", true);
    result.unwrap();
    let output = json_stdout(out.as_bytes());
    assert_eq!(output["pending_zatoshi"], 100_000_000);
    assert_eq!(output["anchor_height"], 108);
}

#[test]
fn pending_max_send_reuses_its_quote_and_idempotency_key() {
    let (_dir, runtime, alpha) = payment_runtime();
    let pending = r#"{"id":"max-send","kind":"send","from_account":1,"to_account":2,"to_address":null,"source_pool":"ironwood","destination_pool":"ironwood","amount_zatoshi":490,"txid":"max-txid","block_hash":null,"status":"broadcast","last_error":null}"#;
    let (url, requests) = serve(vec![
        (
            "200 OK",
            r#"{"available_zatoshi":500,"fee_zatoshi":10,"max_zatoshi":490}"#,
        ),
        ("200 OK", pending),
    ]);
    let mut out = Vec::new();

    runtime
        .wallet_send_with(
            &alpha,
            &url,
            &reqwest::blocking::Client::new(),
            &mut out,
            Instant::now() + Duration::from_millis(500),
            1,
            2,
            "ironwood",
            "ironwood",
            TransferAmount::Max,
            None,
            true,
        )
        .unwrap_err();
    let first: Vec<_> = requests.try_iter().collect();
    assert_eq!(first.len(), 2);
    let original_key = sent_key(&first[1]);

    let confirmed = r#"{"id":"max-send","kind":"send","from_account":1,"to_account":2,"to_address":null,"source_pool":"ironwood","destination_pool":"ironwood","amount_zatoshi":490,"txid":"max-txid","block_hash":"block","status":"confirmed","last_error":null}"#;
    let (url, requests) = serve(vec![("200 OK", confirmed)]);
    out.clear();
    runtime
        .wallet_send_with(
            &alpha,
            &url,
            &reqwest::blocking::Client::new(),
            &mut out,
            Instant::now() + Duration::from_secs(5),
            1,
            2,
            "ironwood",
            "ironwood",
            TransferAmount::Max,
            None,
            true,
        )
        .unwrap();

    let retried: Vec<_> = requests.try_iter().collect();
    assert_eq!(retried.len(), 1, "a retry must not request a new quote");
    assert!(retried[0].0.starts_with("POST /api/v1/send "));
    assert_eq!(sent_key(&retried[0]), original_key);
    let body: serde_json::Value = serde_json::from_str(&retried[0].1).unwrap();
    assert_eq!(body["amount_zatoshi"], 490);
}

#[test]
fn zero_max_does_not_submit_a_payment() {
    let (_dir, runtime, alpha) = payment_runtime();
    let (url, requests) = serve(vec![(
        "200 OK",
        r#"{"available_zatoshi":10,"fee_zatoshi":10,"max_zatoshi":0}"#,
    )]);
    let mut out = Vec::new();

    let error = runtime
        .wallet_send_with(
            &alpha,
            &url,
            &reqwest::blocking::Client::new(),
            &mut out,
            Instant::now() + Duration::from_secs(5),
            1,
            2,
            "ironwood",
            "ironwood",
            TransferAmount::Max,
            None,
            true,
        )
        .unwrap_err();

    assert_eq!(
        error.to_string(),
        "account 1 has no spendable ironwood funds remaining after the network fee"
    );
    let requests: Vec<_> = requests.try_iter().collect();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].0.starts_with("POST /api/v1/send/quote "));
    assert!(out.is_empty());
}

#[test]
fn max_quote_errors_are_reported_without_submitting() {
    let (_dir, runtime, alpha) = payment_runtime();
    let (url, requests) = serve(vec![("503 Service Unavailable", "wallet is syncing")]);
    let mut out = Vec::new();

    let error = runtime
        .wallet_send_with(
            &alpha,
            &url,
            &reqwest::blocking::Client::new(),
            &mut out,
            Instant::now() + Duration::from_secs(5),
            1,
            2,
            "ironwood",
            "ironwood",
            TransferAmount::Max,
            None,
            true,
        )
        .unwrap_err();

    assert!(
        format!("{error:#}").contains(
            "asking environment alpha for the maximum transfer amount: rejected (503 Service Unavailable): wallet is syncing"
        ),
        "{error:#}"
    );
    assert_eq!(requests.try_iter().count(), 1);
    assert!(out.is_empty());
}

#[test]
fn delayed_max_quote_respects_the_payment_deadline_without_saving_an_intent() {
    let (_dir, runtime, alpha) = payment_runtime();
    let (url, requests) = serve(vec![
        (
            "delay",
            r#"{"available_zatoshi":500,"fee_zatoshi":10,"max_zatoshi":490}"#.to_owned(),
        ),
        ("200 OK", activity_json("confirmed", "txid", None)),
    ]);
    let mut out = Vec::new();

    let error = runtime
        .wallet_send_with(
            &alpha,
            &url,
            &reqwest::blocking::Client::new(),
            &mut out,
            Instant::now() + Duration::from_millis(50),
            1,
            2,
            "ironwood",
            "ironwood",
            TransferAmount::Max,
            None,
            true,
        )
        .unwrap_err();

    let error = format!("{error:#}");
    assert!(error.contains("maximum transfer amount"), "{error}");
    assert!(error.contains("timed out"), "{error}");
    let requests: Vec<_> = requests.try_iter().collect();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].0.starts_with("POST /api/v1/send/quote "));
    let journal = IntentJournal::open(&runtime.instance_dir(&alpha), "send").unwrap();
    assert!(journal.read().unwrap().is_empty());
    assert!(out.is_empty());
}

#[test]
fn expired_max_deadline_does_not_quote_submit_or_save_an_intent() {
    let (_dir, runtime, alpha) = payment_runtime();
    let (url, requests) = serve(vec![(
        "200 OK",
        r#"{"available_zatoshi":500,"fee_zatoshi":10,"max_zatoshi":490}"#,
    )]);
    let mut out = Vec::new();

    let error = runtime
        .wallet_send_with(
            &alpha,
            &url,
            &reqwest::blocking::Client::new(),
            &mut out,
            Instant::now() - Duration::from_millis(1),
            1,
            2,
            "ironwood",
            "ironwood",
            TransferAmount::Max,
            None,
            true,
        )
        .unwrap_err();

    let error = format!("{error:#}");
    assert!(error.contains("maximum transfer amount"), "{error}");
    assert!(error.contains("quote timed out"), "{error}");
    assert!(requests.try_recv().is_err());
    let journal = IntentJournal::open(&runtime.instance_dir(&alpha), "send").unwrap();
    assert!(journal.read().unwrap().is_empty());
    assert!(out.is_empty());
}

#[test]
fn uri_max_uses_the_parsed_destination_pool_for_the_quote() {
    const PARSED: &str = r#"{"address":"uregtest1external","destination_pool":"ironwood","amount_zatoshi":null,"memo":"hi"}"#;
    const CONFIRMED: &str = r#"{"id":"uri-max","kind":"send","from_account":1,"to_account":null,"to_address":"uregtest1external","source_pool":"transparent","destination_pool":"ironwood","amount_zatoshi":123,"txid":"uri-txid","block_hash":"block","status":"confirmed","last_error":null}"#;
    let (_dir, runtime, alpha) = payment_runtime();
    let (url, requests) = serve(vec![
        ("200 OK", PARSED),
        (
            "200 OK",
            r#"{"available_zatoshi":133,"fee_zatoshi":10,"max_zatoshi":123}"#,
        ),
        ("200 OK", CONFIRMED),
    ]);

    runtime
        .wallet_send_uri_with(
            &alpha,
            &url,
            &reqwest::blocking::Client::new(),
            1,
            "transparent",
            "zcash:uregtest1external",
            Some(TransferAmount::Max),
            true,
        )
        .unwrap();

    let requests: Vec<_> = requests.try_iter().collect();
    assert_eq!(requests.len(), 3);
    assert!(requests[1].0.starts_with("POST /api/v1/send/quote "));
    let quote: serde_json::Value = serde_json::from_str(&requests[1].1).unwrap();
    assert_eq!(quote["source_pool"], "transparent");
    assert_eq!(quote["destination_pool"], "ironwood");
    let submitted: serde_json::Value = serde_json::from_str(&requests[2].1).unwrap();
    assert_eq!(submitted["amount_zatoshi"], 123);
}

#[test]
fn uri_amount_rejects_max_before_quoting_or_submitting() {
    const PARSED: &str = r#"{"address":"uregtest1external","destination_pool":"ironwood","amount_zatoshi":123,"memo":null}"#;
    let (_dir, runtime, alpha) = payment_runtime();
    let (url, requests) = serve(vec![("200 OK", PARSED)]);

    let error = runtime
        .wallet_send_uri_with(
            &alpha,
            &url,
            &reqwest::blocking::Client::new(),
            1,
            "ironwood",
            "zcash:uregtest1external?amount=0.00000123",
            Some(TransferAmount::Max),
            true,
        )
        .unwrap_err();

    assert_eq!(
        error.to_string(),
        "the payment URI already sets an amount; omit --max"
    );
    assert_eq!(requests.try_iter().count(), 1);
}

fn json_stdout(out: &[u8]) -> serde_json::Value {
    if out.is_empty() {
        return serde_json::Value::Null;
    }
    serde_json::from_slice(out).unwrap_or_else(|error| {
        panic!(
            "JSON stdout is not one JSON value ({error}): {}",
            String::from_utf8_lossy(out)
        )
    })
}

fn activity_json(status: &str, txid: &str, last_error: Option<&str>) -> String {
    let block_hash = (status == "confirmed").then_some("block");
    serde_json::json!({
        "id": "op", "kind": "send", "from_account": 1, "to_account": 2,
        "source_pool": "ironwood", "destination_pool": "ironwood", "amount_zatoshi": 100,
        "txid": txid, "block_hash": block_hash, "status": status, "last_error": last_error,
    })
    .to_string()
}

fn send_intent(memo: Option<&str>) -> serde_json::Value {
    serde_json::json!({
        "from_account": 1, "to_account": 2, "source_pool": "ironwood",
        "destination_pool": "ironwood", "amount_zatoshi": 100, "memo": memo,
    })
}

fn payment_runtime() -> (tempfile::TempDir, Runtime, InstanceName) {
    let dir = tempfile::tempdir().unwrap();
    let runtime = Runtime {
        root: dir.path().to_path_buf(),
    };
    let alpha = name("alpha");
    fs::create_dir_all(runtime.instance_dir(&alpha)).unwrap();
    (dir, runtime, alpha)
}

fn send_with(
    runtime: &Runtime,
    alpha: &InstanceName,
    url: &str,
    wait: Duration,
    intent: &serde_json::Value,
) -> (Result<()>, serde_json::Value) {
    let mut out = Vec::new();
    let result = runtime.submit_send(
        alpha,
        url,
        &reqwest::blocking::Client::new(),
        &mut out,
        Instant::now() + wait,
        1,
        intent.clone(),
        intent["memo"].as_str(),
        true,
    );
    (result, json_stdout(&out))
}

fn saved_send_key(
    runtime: &Runtime,
    alpha: &InstanceName,
    intent: &serde_json::Value,
) -> Option<String> {
    let journal = IntentJournal::open(&runtime.instance_dir(alpha), "send").unwrap();
    journal
        .read()
        .unwrap()
        .get(&serde_json::to_string(intent).unwrap())
        .cloned()
}

fn sent_key(request: &(String, String)) -> String {
    let body: serde_json::Value = serde_json::from_str(&request.1).unwrap();
    body["idempotency_key"].as_str().unwrap().to_owned()
}

#[test]
fn send_fingerprints_distinguish_every_field_including_an_empty_memo() {
    let base = serde_json::to_string(&send_intent(None)).unwrap();
    let with = |field: &str, value: serde_json::Value| {
        let mut body = send_intent(None);
        body[field] = value;
        body
    };
    let mut to_address = send_intent(None);
    to_address.as_object_mut().unwrap().remove("to_account");
    to_address["to_address"] = "tmRegtestRecipient".into();
    let variants = [
        with("from_account", 3.into()),
        with("to_account", 3.into()),
        with("source_pool", "transparent".into()),
        with("destination_pool", "transparent".into()),
        with("amount_zatoshi", 101.into()),
        send_intent(Some("")),
        send_intent(Some("hi")),
        to_address,
    ];
    let mut fingerprints = std::collections::BTreeSet::from([base.clone()]);
    for variant in &variants {
        assert!(fingerprints.insert(serde_json::to_string(variant).unwrap()));
    }
    // serde_json sorts object keys, so building the same request in another field order keeps
    // its identity.
    let reordered = serde_json::json!({
        "memo": null, "amount_zatoshi": 100, "destination_pool": "ironwood",
        "source_pool": "ironwood", "to_account": 2, "from_account": 1,
    });
    assert_eq!(serde_json::to_string(&reordered).unwrap(), base);
}

#[test]
fn send_journal_failure_prevents_submission() {
    let (_dir, runtime, alpha) = payment_runtime();
    fs::create_dir(runtime.instance_dir(&alpha).join("send-intents.json")).unwrap();
    let (url, requests) = serve(vec![("200 OK", activity_json("confirmed", "t", None))]);

    let (result, output) = send_with(
        &runtime,
        &alpha,
        &url,
        Duration::from_secs(1),
        &send_intent(None),
    );
    let error = result.unwrap_err();

    assert!(
        format!("{error:#}").contains("reading saved send intents"),
        "{error:#}"
    );
    assert!(
        requests.try_recv().is_err(),
        "submitted without a retained key"
    );
    assert_eq!(output, serde_json::Value::Null);
}

#[test]
fn send_key_survives_an_interrupted_process_and_resumes_the_same_payment() {
    let (_dir, runtime, alpha) = payment_runtime();
    let intent = send_intent(Some(""));
    let (url, requests) = serve(vec![("hang", String::new())]);
    let mut interrupted = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "runtime::tests::send_interruption_probe"])
        .env("THS_SEND_PROBE_ROOT", &runtime.root)
        .env("THS_SEND_PROBE_URL", &url)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let submitted = requests.recv_timeout(Duration::from_secs(10)).unwrap();
    interrupted.kill().unwrap();
    let interrupted = interrupted.wait_with_output().unwrap();
    assert!(!interrupted.status.success(), "probe was not interrupted");
    let probe_output = String::from_utf8(interrupted.stdout).unwrap();
    assert!(
        probe_output.contains("running 1 test"),
        "expected one selected interruption probe: {probe_output}"
    );
    let key = sent_key(&submitted);
    assert_eq!(saved_send_key(&runtime, &alpha, &intent), Some(key.clone()));

    let (url, requests) = serve(vec![("200 OK", activity_json("confirmed", "t", None))]);
    let (result, output) = send_with(&runtime, &alpha, &url, Duration::from_secs(5), &intent);
    result.unwrap();
    assert_eq!(output["status"], "confirmed");
    assert!(output.get("idempotency_key").is_none(), "{output}");
    assert_eq!(sent_key(&requests.recv().unwrap()), key);
    assert_eq!(saved_send_key(&runtime, &alpha, &intent), None);

    // A deliberate identical payment after observed confirmation gets a new identity.
    let (url, requests) = serve(vec![("200 OK", activity_json("confirmed", "u", None))]);
    send_with(&runtime, &alpha, &url, Duration::from_secs(5), &intent)
        .0
        .unwrap();
    assert_ne!(sent_key(&requests.recv().unwrap()), key);
}

#[test]
fn lost_send_response_follows_the_key_through_a_replaced_transaction() {
    let (_dir, runtime, alpha) = payment_runtime();
    let intent = send_intent(None);
    let (url, requests) = serve(vec![
        ("drop", String::new()),
        (
            "200 OK",
            format!("[{}]", activity_json("broadcast", "first", None)),
        ),
        (
            "200 OK",
            format!("[{}]", activity_json("confirmed", "replacement", None)),
        ),
    ]);

    let (result, output) = send_with(&runtime, &alpha, &url, Duration::from_secs(10), &intent);
    result.unwrap();
    assert_eq!(output["txid"], "replacement");

    let requests: Vec<_> = requests.try_iter().collect();
    let key = sent_key(&requests[0]);
    assert!(requests[0].0.starts_with("POST /api/v1/send "));
    for (line, _) in &requests[1..] {
        assert!(
            line.starts_with(&format!("GET /api/v1/activity?idempotency_key={key} ")),
            "{line}"
        );
    }
    assert_eq!(requests.len(), 3, "status reads must not resubmit");
    assert_eq!(saved_send_key(&runtime, &alpha, &intent), None);
}

#[test]
fn unavailable_status_keeps_the_key_and_is_not_a_failure() {
    let (_dir, runtime, alpha) = payment_runtime();
    let intent = send_intent(None);
    let (url, requests) = serve(vec![
        ("drop", String::new()),
        ("503 Service Unavailable", "node down".to_owned()),
    ]);

    let (result, output) = send_with(&runtime, &alpha, &url, Duration::from_millis(1500), &intent);

    let error = format!("{:#}", result.unwrap_err());
    assert!(error.contains("run the same command"), "{error}");
    assert!(!error.contains("failed:"), "{error}");
    let key = sent_key(&requests.recv().unwrap());
    assert_eq!(
        output,
        serde_json::json!({"status": "unknown", "idempotency_key": key})
    );
    assert_eq!(saved_send_key(&runtime, &alpha, &intent), Some(key));
}

#[test]
fn pending_send_keeps_its_key_after_the_wait() {
    let (_dir, runtime, alpha) = payment_runtime();
    let intent = send_intent(None);
    let (url, requests) = serve(vec![
        ("200 OK", activity_json("preparing", "", None)),
        (
            "200 OK",
            format!("[{}]", activity_json("broadcast", "t", None)),
        ),
    ]);

    let (result, output) = send_with(&runtime, &alpha, &url, Duration::from_millis(1200), &intent);

    assert_eq!(
        result.unwrap_err().to_string(),
        "payment is pending; run the same command to check it again"
    );
    let key = sent_key(&requests.recv().unwrap());
    assert_eq!(output["id"], "op");
    assert_eq!(output["status"], "broadcast");
    assert_eq!(output["idempotency_key"], key.as_str());
    assert_eq!(saved_send_key(&runtime, &alpha, &intent), Some(key));
}

#[test]
fn resumed_send_reports_a_stored_failure_and_clears_only_its_key() {
    let (_dir, runtime, alpha) = payment_runtime();
    let intent = send_intent(None);
    let journal = IntentJournal::open(&runtime.instance_dir(&alpha), "send").unwrap();
    let key = journal
        .key_for(&serde_json::to_string(&intent).unwrap())
        .unwrap();
    let other = journal.key_for("other").unwrap();
    drop(journal);
    let (url, requests) = serve(vec![(
        "200 OK",
        activity_json("failed", "t", Some("insufficient funds")),
    )]);

    let (result, output) = send_with(&runtime, &alpha, &url, Duration::from_secs(5), &intent);

    assert_eq!(
        result.unwrap_err().to_string(),
        "payment from account 1 to account 2 failed: insufficient funds"
    );
    assert_eq!(output["status"], "failed");
    assert_eq!(output["last_error"], "insufficient funds");
    assert_eq!(sent_key(&requests.recv().unwrap()), key);
    assert!(
        requests.try_recv().is_err(),
        "a resumed send must not create a payment"
    );
    assert_eq!(saved_send_key(&runtime, &alpha, &intent), None);
    let journal = IntentJournal::open(&runtime.instance_dir(&alpha), "send").unwrap();
    assert_eq!(journal.key_for("other").unwrap(), other);
}

#[test]
fn refused_send_is_not_polled_and_keeps_its_key() {
    let (_dir, runtime, alpha) = payment_runtime();
    let intent = send_intent(None);
    let (url, requests) = serve(vec![("400 Bad Request", "invalid memo".to_owned())]);

    let (result, output) = send_with(&runtime, &alpha, &url, Duration::from_secs(5), &intent);

    let error = result.unwrap_err();
    assert!(format!("{error:#}").contains("rejected (400 Bad Request): invalid memo"));
    assert_eq!(output, serde_json::Value::Null);
    let key = sent_key(&requests.recv().unwrap());
    assert!(requests.try_recv().is_err());
    assert_eq!(saved_send_key(&runtime, &alpha, &intent), Some(key));
}

#[test]
fn unresolved_json_adds_the_key_to_the_operation_fields() {
    let activity: Activity = serde_json::from_str(&activity_json("broadcast", "t", None)).unwrap();
    let pending = unresolved_json(Some(&activity), "key-1").unwrap();
    assert_eq!(pending["id"], "op");
    assert_eq!(pending["status"], "broadcast");
    assert_eq!(pending["txid"], "t");
    assert_eq!(pending["idempotency_key"], "key-1");
    let unknown = unresolved_json::<Activity>(None, "key-2").unwrap();
    assert_eq!(
        unknown,
        serde_json::json!({"status": "unknown", "idempotency_key": "key-2"})
    );
}

#[test]
fn address_faucet_reads_status_by_key_and_keeps_it_while_absent() {
    let (_dir, runtime, alpha) = payment_runtime();
    let intent = "address:utest:100";
    let pending = r#"{"address":"utest","amount_zatoshi":100,"txid":"","block_hash":null,"status":"preparing","last_error":null}"#;
    let (url, requests) = serve(vec![
        ("200 OK", pending),
        ("404 Not Found", "unknown idempotency key"),
    ]);

    let mut out = Vec::new();
    let error = runtime
        .faucet_with(
            &alpha,
            &url,
            &reqwest::blocking::Client::new(),
            &mut out,
            Instant::now() + Duration::from_millis(1200),
            "utest",
            100,
            true,
        )
        .unwrap_err();

    assert!(error.to_string().contains("pending"), "{error}");
    let key = sent_key(&requests.recv().unwrap());
    let output = json_stdout(&out);
    assert_eq!(output["address"], "utest");
    assert_eq!(output["status"], "preparing");
    assert_eq!(output["idempotency_key"], key.as_str());
    let (status_line, _) = requests.recv().unwrap();
    assert!(
        status_line.starts_with(&format!(
            "GET /api/v1/faucet/address?idempotency_key={key} "
        )),
        "{status_line}"
    );
    let journal = IntentJournal::open(&runtime.instance_dir(&alpha), "faucet").unwrap();
    assert_eq!(journal.key_for(intent).unwrap(), key);
}

#[test]
fn resumed_wallet_faucet_replays_completed_components_and_clears_once_all_settle() {
    let (_dir, runtime, alpha) = payment_runtime();
    let journal = IntentJournal::open(&runtime.instance_dir(&alpha), "faucet").unwrap();
    let batch = journal.wallet_batch("ironwood", 100, &[1, 2]).unwrap();
    let first = journal.key_for(&format!("{batch}:1")).unwrap();
    let second = journal.key_for(&format!("{batch}:2")).unwrap();
    drop(journal);
    let (url, requests) = serve(vec![
        ("200 OK", activity_json("confirmed", "t", None)),
        ("200 OK", activity_json("broadcast", "u", None)),
        (
            "200 OK",
            format!("[{}]", activity_json("failed", "u", Some("expired"))),
        ),
    ]);

    let mut out = Vec::new();
    let error = runtime
        .wallet_faucet_with(
            &alpha,
            &url,
            &reqwest::blocking::Client::new(),
            &mut out,
            Instant::now() + Duration::from_secs(5),
            &[1, 2],
            100,
            "ironwood",
            true,
        )
        .unwrap_err();

    assert_eq!(
        error.to_string(),
        "1 of 2 faucet requests are pending or failed"
    );
    let output = json_stdout(&out);
    assert_eq!(output["funded"].as_array().unwrap().len(), 1);
    assert_eq!(output["pending"], serde_json::json!([]));
    assert_eq!(
        output["failed"],
        serde_json::json!(["account 2: payment failed: expired"])
    );
    let requests: Vec<_> = requests.try_iter().collect();
    assert_eq!(sent_key(&requests[0]), first);
    assert_eq!(sent_key(&requests[1]), second);
    assert!(requests[2].0.contains(&format!("idempotency_key={second}")));
    // Every component settled, so the whole batch is released for a new explicit invocation.
    let journal = IntentJournal::open(&runtime.instance_dir(&alpha), "faucet").unwrap();
    assert!(journal.read().unwrap().is_empty());
}

pub(super) fn send_interruption_probe() {
    let (Some(root), Some(url)) = (
        std::env::var_os("THS_SEND_PROBE_ROOT"),
        std::env::var("THS_SEND_PROBE_URL").ok(),
    ) else {
        return;
    };
    let runtime = Runtime { root: root.into() };
    let finished = send_with(
        &runtime,
        &name("alpha"),
        &url,
        Duration::from_secs(30),
        &send_intent(Some("")),
    );
    panic!("the interrupted send finished before it was killed: {finished:?}");
}

/// Fails either before any output or after a prefix was already delivered.
struct PaymentResultWriter {
    remaining: usize,
    written: Vec<u8>,
}

impl PaymentResultWriter {
    fn new(remaining: usize) -> Self {
        Self {
            remaining,
            written: Vec::new(),
        }
    }
}

impl std::io::Write for PaymentResultWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.remaining == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "payment result pipe closed",
            ));
        }
        let count = self.remaining.min(bytes.len());
        self.written.extend_from_slice(&bytes[..count]);
        self.remaining -= count;
        Ok(count)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn assert_payment_output_error(error: anyhow::Error) {
    assert_eq!(
        error.downcast_ref::<std::io::Error>().unwrap().kind(),
        std::io::ErrorKind::BrokenPipe
    );
}

#[test]
fn send_retains_identity_when_reporting_a_terminal_result_fails() {
    for (json, status) in [(true, "confirmed"), (false, "confirmed"), (true, "failed")] {
        for prefix in [0, 32] {
            let (_dir, runtime, alpha) = payment_runtime();
            let intent = send_intent(Some("memo"));
            let journal = IntentJournal::open(&runtime.instance_dir(&alpha), "send").unwrap();
            let unrelated = journal.key_for("unrelated").unwrap();
            drop(journal);
            let response = activity_json(status, "original-tx", Some("stored failure"));
            let (url, requests) = serve(vec![("200 OK", response); 3]);
            let client = reqwest::blocking::Client::new();
            let mut failed_output = PaymentResultWriter::new(prefix);
            let error = runtime
                .submit_send(
                    &alpha,
                    &url,
                    &client,
                    &mut failed_output,
                    Instant::now() + Duration::from_secs(5),
                    1,
                    intent.clone(),
                    Some("memo"),
                    json,
                )
                .unwrap_err();
            assert_payment_output_error(error);
            assert_eq!(!failed_output.written.is_empty(), prefix != 0);
            let original_key = sent_key(&requests.recv().unwrap());
            assert_eq!(
                saved_send_key(&runtime, &alpha, &intent),
                Some(original_key.clone())
            );

            // A new command invocation reopens the journal and recovers this exact payment.
            for retry in [true, false] {
                let mut out = Vec::new();
                let result = runtime.submit_send(
                    &alpha,
                    &url,
                    &client,
                    &mut out,
                    Instant::now() + Duration::from_secs(5),
                    1,
                    intent.clone(),
                    Some("memo"),
                    json,
                );
                assert_eq!(result.is_err(), status == "failed");
                if json {
                    assert_eq!(json_stdout(&out)["txid"], "original-tx");
                } else {
                    assert!(
                        String::from_utf8(out)
                            .unwrap()
                            .contains("Transaction: original-tx")
                    );
                }
                assert_eq!(sent_key(&requests.recv().unwrap()) == original_key, retry);
                assert_eq!(saved_send_key(&runtime, &alpha, &intent), None);
            }
            let journal = IntentJournal::open(&runtime.instance_dir(&alpha), "send").unwrap();
            assert_eq!(journal.read().unwrap().get("unrelated"), Some(&unrelated));
        }
    }
}

fn address_result_json(status: &str) -> String {
    serde_json::json!({
        "address": "utest", "amount_zatoshi": 100, "txid": "original-address-tx",
        "block_hash": (status == "confirmed").then_some("block"),
        "status": status, "last_error": "stored failure",
    })
    .to_string()
}

#[test]
fn address_faucet_retains_identity_when_reporting_a_terminal_result_fails() {
    for (json, status) in [(true, "confirmed"), (false, "confirmed"), (true, "failed")] {
        for prefix in [0, 32] {
            let (_dir, runtime, alpha) = payment_runtime();
            let response = address_result_json(status);
            let (url, requests) = serve(vec![("200 OK", response); 3]);
            let client = reqwest::blocking::Client::new();
            let mut failed_output = PaymentResultWriter::new(prefix);
            let error = runtime
                .faucet_with(
                    &alpha,
                    &url,
                    &client,
                    &mut failed_output,
                    Instant::now() + Duration::from_secs(5),
                    "utest",
                    100,
                    json,
                )
                .unwrap_err();
            assert_payment_output_error(error);
            assert_eq!(!failed_output.written.is_empty(), prefix != 0);
            let original_key = sent_key(&requests.recv().unwrap());
            let saved = || {
                IntentJournal::open(&runtime.instance_dir(&alpha), "faucet")
                    .unwrap()
                    .read()
                    .unwrap()
            };
            assert_eq!(saved().get("address:utest:100"), Some(&original_key));
            for retry in [true, false] {
                let mut out = Vec::new();
                let result = runtime.faucet_with(
                    &alpha,
                    &url,
                    &client,
                    &mut out,
                    Instant::now() + Duration::from_secs(5),
                    "utest",
                    100,
                    json,
                );
                assert_eq!(result.is_err(), status == "failed");
                if json {
                    assert_eq!(json_stdout(&out)["txid"], "original-address-tx");
                } else {
                    assert!(
                        String::from_utf8(out)
                            .unwrap()
                            .contains("Transaction: original-address-tx")
                    );
                }
                assert_eq!(sent_key(&requests.recv().unwrap()) == original_key, retry);
                assert!(saved().is_empty());
            }
        }
    }
}

#[test]
fn wallet_faucet_retains_every_identity_when_reporting_terminal_results_fails() {
    for json in [true, false] {
        for prefix in [0, 32] {
            for second_status in ["confirmed", "failed"] {
                let (_dir, runtime, alpha) = payment_runtime();
                let faucet_result = |account: u8, status: &str, txid: &str| {
                    let mut result: serde_json::Value =
                        serde_json::from_str(&activity_json(status, txid, Some("stored failure")))
                            .unwrap();
                    result["id"] = format!("faucet-{account}").into();
                    result["kind"] = "faucet".into();
                    result["from_account"] = serde_json::Value::Null;
                    result["to_account"] = account.into();
                    result.to_string()
                };
                let confirmed = faucet_result(1u8, "confirmed", "first-tx");
                let second = faucet_result(2u8, second_status, "second-tx");
                let (url, requests) = serve(vec![
                    ("200 OK", confirmed.clone()),
                    ("200 OK", second.clone()),
                    ("200 OK", confirmed.clone()),
                    ("200 OK", second.clone()),
                    ("200 OK", confirmed),
                    ("200 OK", second),
                ]);
                let client = reqwest::blocking::Client::new();
                let mut failed_output = PaymentResultWriter::new(prefix);
                let error = runtime
                    .wallet_faucet_with(
                        &alpha,
                        &url,
                        &client,
                        &mut failed_output,
                        Instant::now() + Duration::from_secs(5),
                        &[1, 2],
                        100,
                        "ironwood",
                        json,
                    )
                    .unwrap_err();
                assert_payment_output_error(error);
                assert_eq!(!failed_output.written.is_empty(), prefix != 0);
                let originals = [
                    sent_key(&requests.recv().unwrap()),
                    sent_key(&requests.recv().unwrap()),
                ];
                let saved = || {
                    IntentJournal::open(&runtime.instance_dir(&alpha), "faucet")
                        .unwrap()
                        .read()
                        .unwrap()
                };
                let entries = saved();
                assert_eq!(entries.len(), 2);
                for (index, key) in originals.iter().enumerate() {
                    assert_eq!(
                        entries.get(&format!("wallet:ironwood:100:1,2:{}", index + 1)),
                        Some(key)
                    );
                }
                for retry in [true, false] {
                    let mut out = Vec::new();
                    let result = runtime.wallet_faucet_with(
                        &alpha,
                        &url,
                        &client,
                        &mut out,
                        Instant::now() + Duration::from_secs(5),
                        &[1, 2],
                        100,
                        "ironwood",
                        json,
                    );
                    assert_eq!(result.is_err(), second_status == "failed");
                    assert!(!out.is_empty());
                    for key in &originals {
                        assert_eq!(sent_key(&requests.recv().unwrap()) == *key, retry);
                    }
                    assert!(saved().is_empty());
                }
            }
        }
    }
}

#[test]
fn wallet_faucet_keeps_unfinished_batch_keys_after_an_output_error() {
    let (_dir, runtime, alpha) = payment_runtime();
    let (url, requests) = serve(vec![
        ("200 OK", activity_json("confirmed", "first-tx", None)),
        ("200 OK", activity_json("broadcast", "second-tx", None)),
    ]);
    let error = runtime
        .wallet_faucet_with(
            &alpha,
            &url,
            &reqwest::blocking::Client::new(),
            FailingWriter,
            Instant::now() + Duration::from_millis(500),
            &[1, 2],
            100,
            "ironwood",
            true,
        )
        .unwrap_err();
    assert!(error.downcast_ref::<std::io::Error>().is_some());
    let saved = IntentJournal::open(&runtime.instance_dir(&alpha), "faucet")
        .unwrap()
        .read()
        .unwrap();
    assert_eq!(saved.len(), 2);
    for account in 1..=2 {
        assert_eq!(
            saved[&format!("wallet:ironwood:100:1,2:{account}")],
            sent_key(&requests.recv().unwrap())
        );
    }
}

#[test]
fn terminal_payment_failures_still_release_keys_in_text_mode() {
    let (_dir, runtime, alpha) = payment_runtime();
    let intent = send_intent(None);
    let (url, _requests) = serve(vec![(
        "200 OK",
        activity_json("failed", "failed-tx", Some("stored failure")),
    )]);
    let error = runtime
        .submit_send(
            &alpha,
            &url,
            &reqwest::blocking::Client::new(),
            FailingWriter,
            Instant::now() + Duration::from_secs(5),
            1,
            intent.clone(),
            None,
            false,
        )
        .unwrap_err();
    assert!(error.to_string().contains("stored failure"));
    assert_eq!(saved_send_key(&runtime, &alpha, &intent), None);

    let (url, _requests) = serve(vec![("200 OK", address_result_json("failed"))]);
    let error = runtime
        .faucet_with(
            &alpha,
            &url,
            &reqwest::blocking::Client::new(),
            FailingWriter,
            Instant::now() + Duration::from_secs(5),
            "utest",
            100,
            false,
        )
        .unwrap_err();
    assert!(error.to_string().contains("stored failure"));
    assert!(
        IntentJournal::open(&runtime.instance_dir(&alpha), "faucet")
            .unwrap()
            .read()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn max_send_retains_its_resolved_amount_after_a_result_write_error() {
    let (_dir, runtime, alpha) = payment_runtime();
    let confirmed = r#"{"id":"max-send","kind":"send","from_account":1,"to_account":2,"source_pool":"ironwood","destination_pool":"ironwood","amount_zatoshi":490,"txid":"max-txid","block_hash":"block","status":"confirmed"}"#;
    let (url, requests) = serve(vec![
        (
            "200 OK",
            r#"{"available_zatoshi":500,"fee_zatoshi":10,"max_zatoshi":490}"#,
        ),
        ("200 OK", confirmed),
        ("200 OK", confirmed),
    ]);
    let client = reqwest::blocking::Client::new();
    let error = runtime
        .wallet_send_with(
            &alpha,
            &url,
            &client,
            PaymentResultWriter::new(0),
            Instant::now() + Duration::from_secs(5),
            1,
            2,
            "ironwood",
            "ironwood",
            TransferAmount::Max,
            None,
            true,
        )
        .unwrap_err();
    assert_payment_output_error(error);
    assert!(
        requests
            .recv()
            .unwrap()
            .0
            .starts_with("POST /api/v1/send/quote ")
    );
    let original_key = sent_key(&requests.recv().unwrap());
    let saved = IntentJournal::open(&runtime.instance_dir(&alpha), "send")
        .unwrap()
        .read()
        .unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved.values().next(), Some(&original_key));
    let fingerprint: serde_json::Value =
        serde_json::from_str(saved.keys().next().unwrap()).unwrap();
    assert_eq!(fingerprint["amount_zatoshi"], 490);
    let mut out = Vec::new();
    runtime
        .wallet_send_with(
            &alpha,
            &url,
            &client,
            &mut out,
            Instant::now() + Duration::from_secs(5),
            1,
            2,
            "ironwood",
            "ironwood",
            TransferAmount::Max,
            None,
            true,
        )
        .unwrap();
    let retry = requests.recv().unwrap();
    assert!(retry.0.starts_with("POST /api/v1/send "));
    assert_eq!(sent_key(&retry), original_key);
    let body: serde_json::Value = serde_json::from_str(&retry.1).unwrap();
    assert_eq!(body["amount_zatoshi"], 490);
    assert_eq!(json_stdout(&out)["txid"], "max-txid");
    assert!(
        requests.try_recv().is_err(),
        "a retry must not request another quote"
    );
    assert!(
        IntentJournal::open(&runtime.instance_dir(&alpha), "send")
            .unwrap()
            .read()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn address_send_submits_the_address_and_its_pool() {
    let (_dir, runtime, alpha) = payment_runtime();
    let confirmed = r#"{"id":"address-send","kind":"send","from_account":2,"to_account":null,"to_address":"tmXzrDnkD3c38xn8CRzSqg8azgK24iuvzFZ","source_pool":"ironwood","destination_pool":"transparent","amount_zatoshi":10000000,"txid":"address-txid","block_hash":"block","status":"confirmed","last_error":null}"#;
    let (url, requests) = serve(vec![("200 OK", confirmed)]);
    let mut out = Vec::new();

    runtime
        .wallet_send_address_with(
            &alpha,
            &url,
            &reqwest::blocking::Client::new(),
            &mut out,
            Instant::now() + Duration::from_secs(5),
            2,
            "tmXzrDnkD3c38xn8CRzSqg8azgK24iuvzFZ",
            "ironwood",
            "transparent",
            TransferAmount::Exact(10_000_000),
            None,
            true,
        )
        .unwrap();

    let requests: Vec<_> = requests.try_iter().collect();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].0.starts_with("POST /api/v1/send "));
    let body: serde_json::Value = serde_json::from_str(&requests[0].1).unwrap();
    assert_eq!(body["to_address"], "tmXzrDnkD3c38xn8CRzSqg8azgK24iuvzFZ");
    assert_eq!(body["source_pool"], "ironwood");
    assert_eq!(body["destination_pool"], "transparent");
    assert_eq!(body["amount_zatoshi"], 10_000_000);
    assert!(body.get("to_account").is_none());
    assert_eq!(
        json_stdout(&out)["to_address"],
        "tmXzrDnkD3c38xn8CRzSqg8azgK24iuvzFZ"
    );
}

const BATCH_URI: &str = "zcash:?address=uregtest1a&amount=0.1&address.1=tmB&amount.1=0.2";
/// The same two payments, written in the other order.
const SWAPPED_BATCH_URI: &str = "zcash:?address=tmB&amount=0.2&address.1=uregtest1a&amount.1=0.1";
/// The same two payments, renumbered from index 1.
const RENUMBERED_BATCH_URI: &str =
    "zcash:?address.1=uregtest1a&amount.1=0.1&address.2=tmB&amount.2=0.2";
/// The same recipients and amounts, with the amounts paid to the other address.
const CHANGED_BATCH_URI: &str = "zcash:?address=tmB&amount=0.1&address.1=uregtest1a&amount.1=0.2";
const CONFIRMED_BATCH: &str = r#"{"id":"batch-send","kind":"send","from_account":1,"to_account":null,"to_address":null,"source_pool":"ironwood","destination_pool":null,"amount_zatoshi":30000000,"txid":"batch-txid","block_hash":"block","status":"confirmed","last_error":null,"outputs":[{"to_account":2,"to_address":null,"destination_pool":"ironwood","amount_zatoshi":10000000,"memo":"payroll"},{"to_account":null,"to_address":"tmB","destination_pool":"transparent","amount_zatoshi":20000000,"memo":null}]}"#;

/// A batch that stays pending, so the CLI keeps its key for the next attempt.
fn pending_batch() -> Vec<(&'static str, String)> {
    vec![
        ("200 OK", activity_json("preparing", "", None)),
        (
            "200 OK",
            format!("[{}]", activity_json("broadcast", "t", None)),
        ),
    ]
}

/// Submits a batch that stays pending, then returns the idempotency key it used. The short
/// deadline keeps the poll loop brief; the payment is still unresolved when it returns.
fn send_batch(runtime: &Runtime, alpha: &InstanceName, uri: &str) -> String {
    let (url, requests) = serve(pending_batch());
    let mut out = Vec::new();
    let result = runtime.submit_send_uri(
        alpha,
        &url,
        &reqwest::blocking::Client::new(),
        &mut out,
        Instant::now() + Duration::from_millis(1200),
        1,
        "ironwood",
        uri,
        serde_json::json!({
            "from_account": 1,
            "source_pool": "ironwood",
            "uri": uri,
        }),
        true,
    );
    assert_eq!(
        result.unwrap_err().to_string(),
        "payment is pending; run the same command to check it again"
    );
    let request = requests.recv().unwrap();
    assert!(request.0.starts_with("POST /api/v1/send "), "{}", request.0);
    sent_key(&request)
}

#[test]
fn reordered_and_renumbered_batch_uris_resume_the_same_payment() {
    let (_dir, runtime, alpha) = payment_runtime();
    let key = send_batch(&runtime, &alpha, BATCH_URI);
    for equivalent in [
        SWAPPED_BATCH_URI,
        RENUMBERED_BATCH_URI,
        // Equivalent ZIP-321 decimal spellings for the same zatoshi amounts.
        "zcash:?address=uregtest1a&amount=0.10&address.1=tmB&amount.1=0.20000000",
        "zcash:?address=uregtest1a&amount=.1&address.1=tmB&amount.1=.2",
        // Explicit empty memo (0xf6) resolves to None on the server, same as omitting memo.
        "zcash:?address=uregtest1a&amount=0.1&memo=9g&address.1=tmB&amount.1=0.2",
        "zcash:?address=uregtest1a&amount=0.1&memo=9gAA&address.1=tmB&amount.1=0.2",
    ] {
        assert_eq!(
            send_batch(&runtime, &alpha, equivalent),
            key,
            "{equivalent} did not resume the payment"
        );
    }
    let journal = IntentJournal::open(&runtime.instance_dir(&alpha), "send").unwrap();
    assert_eq!(journal.read().unwrap().len(), 1, "one intent, not seven");
}

#[test]
fn equivalent_batch_memo_encodings_resume_the_same_payment() {
    let (_dir, runtime, alpha) = payment_runtime();
    // "a" (0x61) encoded without vs with trailing zero padding both decode to "a".
    let key = send_batch(
        &runtime,
        &alpha,
        "zcash:?address=uregtest1a&amount=0.1&memo=YQ&address.1=tmB&amount.1=0.2",
    );
    assert_eq!(
        send_batch(
            &runtime,
            &alpha,
            "zcash:?address=uregtest1a&amount=0.1&memo=YQA&address.1=tmB&amount.1=0.2",
        ),
        key
    );
    // "@" (0x40 -> "QA") must not collide with "a" or an omitted memo.
    assert_ne!(
        send_batch(
            &runtime,
            &alpha,
            "zcash:?address=uregtest1a&amount=0.1&memo=QA&address.1=tmB&amount.1=0.2",
        ),
        key
    );
}

#[test]
fn a_changed_batch_payment_gets_a_new_key() {
    let (_dir, runtime, alpha) = payment_runtime();
    let first = send_batch(&runtime, &alpha, BATCH_URI);
    for changed in [
        // The same recipients and amounts, paid to the other address.
        CHANGED_BATCH_URI,
        // The same payments, with a memo added to the first.
        "zcash:?address=uregtest1a&amount=0.1&memo=YQ&address.1=tmB&amount.1=0.2",
    ] {
        assert_ne!(
            send_batch(&runtime, &alpha, changed),
            first,
            "{changed} reused the key"
        );
    }
}

#[test]
fn a_batch_journaled_by_an_older_launcher_still_resumes() {
    let (_dir, runtime, alpha) = payment_runtime();
    // Older launchers keyed a batch by its raw request body, so rerunning the same text must
    // still find that key instead of starting a second payment.
    let body = serde_json::json!({
        "from_account": 1,
        "source_pool": "ironwood",
        "uri": BATCH_URI,
    });
    let saved = IntentJournal::open(&runtime.instance_dir(&alpha), "send")
        .unwrap()
        .key_for(&serde_json::to_string(&body).unwrap())
        .unwrap();
    assert_eq!(send_batch(&runtime, &alpha, BATCH_URI), saved);
    let journal = IntentJournal::open(&runtime.instance_dir(&alpha), "send").unwrap();
    assert_eq!(
        journal.read().unwrap().len(),
        1,
        "a second intent was saved"
    );
}

#[test]
fn a_multi_recipient_uri_is_journaled_by_its_payments() {
    let (_dir, runtime, alpha) = payment_runtime();
    // A rejected post returns at once and keeps the key, so the saved intent is observable.
    let refused = r#"{"error":{"message":"conflict","status":409}}"#;
    let (url, requests) = serve(vec![("409 Conflict", refused)]);
    let result = runtime.wallet_send_uri_with(
        &alpha,
        &url,
        &reqwest::blocking::Client::new(),
        1,
        "ironwood",
        BATCH_URI,
        None,
        true,
    );
    assert!(result.is_err());
    let key = sent_key(&requests.recv().unwrap());
    let journal = IntentJournal::open(&runtime.instance_dir(&alpha), "send").unwrap();
    let entries = journal.read().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries.values().next(), Some(&key));
    let intent: serde_json::Value = serde_json::from_str(entries.keys().next().unwrap()).unwrap();
    assert_eq!(intent["from_account"], 1);
    assert_eq!(intent["source_pool"], "ironwood");
    assert_eq!(
        intent["payments"],
        serde_json::json!([
            "address=tmB&amount=20000000",
            "address=uregtest1a&amount=10000000"
        ])
    );
}

#[test]
fn multi_recipient_uris_are_sent_whole() {
    let (_dir, runtime, alpha) = payment_runtime();
    let (url, requests) = serve(vec![("200 OK", CONFIRMED_BATCH)]);

    runtime
        .wallet_send_uri_with(
            &alpha,
            &url,
            &reqwest::blocking::Client::new(),
            1,
            "ironwood",
            BATCH_URI,
            None,
            true,
        )
        .unwrap();

    let requests: Vec<_> = requests.try_iter().collect();
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0].0.starts_with("POST /api/v1/send "),
        "{}",
        requests[0].0
    );
    let body: serde_json::Value = serde_json::from_str(&requests[0].1).unwrap();
    assert_eq!(body["from_account"], 1);
    assert_eq!(body["source_pool"], "ironwood");
    assert_eq!(body["uri"], BATCH_URI);
    assert!(body["idempotency_key"].is_string());
    for field in [
        "to_account",
        "to_address",
        "destination_pool",
        "amount_zatoshi",
        "memo",
    ] {
        assert!(body.get(field).is_none(), "{field}: {body}");
    }
}

#[test]
fn an_indexed_single_payment_uri_takes_the_single_payment_path() {
    const URI: &str = "zcash:?address.1=uregtest1external";
    const PARSED: &str = r#"{"address":"uregtest1external","destination_pool":"ironwood","amount_zatoshi":null,"memo":null}"#;
    const CONFIRMED: &str = r#"{"id":"indexed-send","kind":"send","from_account":1,"to_account":null,"to_address":"uregtest1external","source_pool":"ironwood","destination_pool":"ironwood","amount_zatoshi":123,"txid":"indexed-txid","block_hash":"block","status":"confirmed","last_error":null}"#;
    let (_dir, runtime, alpha) = payment_runtime();
    let (url, requests) = serve(vec![("200 OK", PARSED), ("200 OK", CONFIRMED)]);

    runtime
        .wallet_send_uri_with(
            &alpha,
            &url,
            &reqwest::blocking::Client::new(),
            1,
            "ironwood",
            URI,
            Some(TransferAmount::Exact(123)),
            true,
        )
        .unwrap();

    let requests: Vec<_> = requests.try_iter().collect();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[0].0.starts_with("POST /api/v1/zip321/parse "),
        "{}",
        requests[0].0
    );
    let body: serde_json::Value = serde_json::from_str(&requests[1].1).unwrap();
    assert_eq!(body["to_address"], "uregtest1external");
    assert_eq!(body["amount_zatoshi"], 123);
    assert!(body.get("uri").is_none(), "{body}");
}

#[test]
fn multi_recipient_uris_reject_amount_and_max_before_any_request() {
    let (_dir, runtime, alpha) = payment_runtime();
    for amount in [TransferAmount::Exact(1), TransferAmount::Max] {
        let (url, requests) = serve(Vec::<(&str, &str)>::new());
        let error = runtime
            .wallet_send_uri_with(
                &alpha,
                &url,
                &reqwest::blocking::Client::new(),
                1,
                "ironwood",
                BATCH_URI,
                Some(amount),
                false,
            )
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "--amount and --max apply only to a single-payment URI; each payment in this URI sets its own amount"
        );
        assert_eq!(requests.try_iter().count(), 0);
    }
}

#[test]
fn batch_send_output_lists_every_recipient() {
    let (_dir, runtime, alpha) = payment_runtime();
    let (url, _requests) = serve(vec![("200 OK", CONFIRMED_BATCH)]);
    let mut out = Vec::new();

    runtime
        .submit_send(
            &alpha,
            &url,
            &reqwest::blocking::Client::new(),
            &mut out,
            Instant::now() + Duration::from_secs(5),
            1,
            serde_json::json!({"from_account": 1, "source_pool": "ironwood", "uri": BATCH_URI}),
            None,
            false,
        )
        .unwrap();

    assert_eq!(
        String::from_utf8(out).unwrap(),
        "Sent 0.3 ZEC from account 1 (ironwood pool) to 2 recipients on alpha.\n\
         \x20 0.1 ZEC to account 2 (ironwood pool). Memo: payroll\n\
         \x20 0.2 ZEC to tmB (transparent pool)\n\
         Transaction: batch-txid\n\
         Confirmed in: block\n"
    );
}

#[test]
fn distinct_address_indexes_mark_a_multi_payment_uri() {
    for (uri, multi) in [
        ("zcash:uregtest1a?amount=1", false),
        ("zcash:?address=uregtest1a&amount=1", false),
        ("zcash:?address=a&amount=1&address.1=b&amount.1=2", true),
        ("zcash:?amount.2=2&address.2=b&address=a", true),
        ("zcash:a?address.1=b", true),
        ("zcash:?address.1=a&address.2=b", true),
        ("zcash:?address.1=a", false),
        ("zcash:?address.1=a&amount.1=1&memo.1=bWVtbw", false),
        ("zcash:?address=a&memo.1=bWVtbw", false),
        ("zcash:address.1", false),
    ] {
        assert_eq!(is_multi_payment_uri(uri), multi, "{uri}");
    }
}

#[test]
fn wallet_transaction_forwards_only_an_explicit_account() {
    let txid = "ab".repeat(32);
    for (account, expected_request) in [
        (
            None,
            format!("GET /api/v1/transactions/{txid}/wallet HTTP/1.1"),
        ),
        (
            Some(2),
            format!("GET /api/v1/transactions/{txid}/wallet?account=2 HTTP/1.1"),
        ),
    ] {
        let (url, requests) = serve(vec![("200 OK", r#"{"txid":"t"}"#)]);
        let view = wallet_transaction(
            &url,
            &reqwest::blocking::Client::new(),
            &name("alpha"),
            &txid,
            account,
        )
        .unwrap();

        assert_eq!(view, serde_json::json!({"txid": "t"}));
        assert_eq!(requests.recv().unwrap().0, expected_request);
    }
}

#[test]
fn wallet_transaction_output_shows_memos_change_and_spends() {
    let view = serde_json::json!({
        "txid": "send",
        "status": "confirmed",
        "mined_height": 107,
        "confirmations": 1,
        "fee_zatoshi": 10_000,
        "details": "complete",
        "outputs": [
            {"pool": "ironwood", "index": 0, "value_zatoshi": 10_000_000, "from": 1, "to": 2,
             "to_address": "uregtest1two", "change": false, "memo": {"text": "order 42"}},
            {"pool": "ironwood", "index": 1, "value_zatoshi": 89_990_000, "from": 1, "to": 1,
             "to_address": null, "change": true, "memo": null},
            {"pool": "ironwood", "index": 2, "value_zatoshi": 1, "from": "faucet", "to": 3,
             "to_address": "uregtest1three", "change": false, "memo": {"hex": "ff01"}},
            {"pool": "ironwood", "index": 3, "value_zatoshi": 2, "from": 1, "to": null,
             "to_address": "uregtest1external", "change": false, "memo": {"text": ""}}
        ],
        "spends": [{"account": 1, "pool": "ironwood", "value_zatoshi": 100_000_000}]
    });

    let output = wallet_transaction_lines(&view, None).unwrap();
    for expected in [
        "Transaction: send",
        "Status: confirmed at height 107 (1 confirmation)",
        "Fee: 0.0001 ZEC",
        "Details: complete",
        "ironwood #0  account 1 -> account 2  0.1 ZEC\n    To: uregtest1two\n    Memo: order 42",
        "ironwood #1  account 1 -> account 1  0.8999 ZEC  (change)",
        "ironwood #2  faucet -> account 3  0.00000001 ZEC",
        "ironwood #3  account 1 -> external address  0.00000002 ZEC\n    To: uregtest1external\n    Memo: (empty text)",
        "Memo (not text): 0xff01",
        "Spent:\n  account 1  ironwood  1 ZEC",
    ] {
        assert!(
            output.contains(expected),
            "missing `{expected}` from {output}"
        );
    }
}

#[test]
fn wallet_transaction_output_explains_uninvolved_accounts_and_pending_details() {
    let view = serde_json::json!({
        "txid": "elsewhere",
        "status": "pending",
        "mined_height": null,
        "confirmations": 0,
        "fee_zatoshi": null,
        "details": "complete",
        "outputs": [],
        "spends": []
    });

    let output = wallet_transaction_lines(&view, None).unwrap();
    assert!(output.contains("Status: pending"), "{output}");
    assert!(!output.contains("Details"), "{output}");
    assert!(
        output.ends_with("No local account is involved in this transaction."),
        "{output}"
    );
    let filtered = wallet_transaction_lines(&view, Some(3)).unwrap();
    assert!(
        filtered.ends_with("Account 3 is not involved in this transaction."),
        "{filtered}"
    );

    let mut pending = view.clone();
    pending["details"] = serde_json::json!("pending");
    pending["outputs"] = serde_json::json!([{"pool": "ironwood", "index": 0,
        "value_zatoshi": 1, "from": null, "to": 2, "to_address": null,
        "change": false, "memo": null}]);
    let output = wallet_transaction_lines(&pending, None).unwrap();
    assert!(
        output.contains("Fee: not recorded by the wallet"),
        "{output}"
    );
    assert!(output.contains("Details: pending."), "{output}");
    assert!(output.contains("external -> account 2"), "{output}");
}
