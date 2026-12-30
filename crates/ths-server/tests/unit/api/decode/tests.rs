use crate::api::router;
use crate::state::{AppState, tests::state_with_local_wallet};
use axum::{
    Json, Router,
    body::Body,
    http::{Request, StatusCode},
    routing::post,
};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tower::ServiceExt;

/// The v7 coinbase Zakura 1.10.2 mined at height 2 of an NU8 Regtest chain,
/// paying 2.08333333 ZEC to `tmLPctKo9j49rtCSKpwEBpLBeykiTGomGQs`.
const V7_COINBASE: &str = "0700008020a387879230e14202000000020000eb1595f3ffffffff010015ea6a0c0000000002000026000115ea6a0c000000001976a914751e76e8199196d454941c45d1b3a323f1433bd688ac00000100350200000015ea6a0c000000000026f09f8cb83a20913acd27213e46d1a9cf2ef66fe9e1d81fedbbe9a000e910d641ef599bddc5cd0000";

const V6_TRANSACTION: &str = "0600008098b684d85b16a53701000000020000000100000000000000000000000000000000000000000000000000000000000000000000000000ffffffff0150c3000000000000015100000000";

async fn post_decode(state: AppState, hex: &str) -> (StatusCode, Value) {
    let response = router(state)
        .oneshot(
            Request::post("/api/v1/transactions/decode")
                .header("content-type", "application/json")
                .body(Body::from(json!({"hex": hex}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, serde_json::from_slice(&body).unwrap())
}

#[tokio::test]
async fn decodes_unbroadcast_transaction_without_touching_wallet_or_node() {
    let (local, _dir) = state_with_local_wallet();
    let before = local.0.store.account(1).unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let observed = requests.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let node = format!("http://{}", listener.local_addr().unwrap());
    let rpc = Router::new().route(
        "/",
        post(move || {
            let observed = observed.clone();
            async move {
                observed.fetch_add(1, Ordering::SeqCst);
                Json(json!({"result": null, "error": null, "id": 1}))
            }
        }),
    );
    tokio::spawn(async move { axum::serve(listener, rpc).await.unwrap() });
    let state = AppState::new(
        local.0.store.clone(),
        local.0.wallet.clone(),
        node,
        "test".into(),
    );

    let (status, decoded) = post_decode(state.clone(), V6_TRANSACTION).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        decoded["txid"],
        "7931e7795fc1b0a793331c2b9a3eed8d86c671b3a3eac49f19ea9a7d88161ee1"
    );
    assert_eq!(decoded["version"], 6);
    assert_eq!(decoded["branch_id"], "0x37a5165b");
    assert_eq!(decoded["expiry_height"], 2);
    assert_eq!(
        decoded["transparent_inputs"],
        json!([{"txid": "0000000000000000000000000000000000000000000000000000000000000000", "vout": 0}])
    );
    assert_eq!(
        decoded["transparent_outputs"],
        json!([{"value_zatoshi": 50_000, "script_pubkey": "51"}])
    );
    assert_eq!(
        decoded["shielded_action_counts"],
        json!({"sprout_joinsplits": 0, "sapling_spends": 0, "sapling_outputs": 0, "orchard_actions": 0, "ironwood_actions": 0})
    );
    assert_eq!(
        decoded["public_value_balances"],
        json!({"sprout_zatoshi": 0, "sapling_zatoshi": 0, "orchard_zatoshi": 0, "ironwood_zatoshi": 0})
    );
    assert_eq!(requests.load(Ordering::SeqCst), 0);
    let after = state.0.store.account(1).unwrap();
    assert_eq!(before, after);
}

#[tokio::test]
async fn decodes_a_v7_coinbase_with_its_coinbase_bundle() {
    let (state, _dir) = state_with_local_wallet();
    let (status, decoded) = post_decode(state, V7_COINBASE).await;

    assert_eq!(status, StatusCode::OK, "{decoded}");
    assert_eq!(
        decoded["txid"],
        "cba783feb1c04a26b002fd5c49f8a41cc1c5dc3d46c03689dc381425c93c1db5"
    );
    assert_eq!(decoded["version"], 7);
    assert_eq!(decoded["branch_id"], "0x42e13092");
    assert_eq!(decoded["expiry_height"], 2);
    // A v7 coinbase spends nothing, so it has no transparent inputs at all.
    assert_eq!(decoded["transparent_inputs"], json!([]));
    assert_eq!(
        decoded["transparent_outputs"],
        json!([{"value_zatoshi": 208_333_333_u64, "script_pubkey": "76a914751e76e8199196d454941c45d1b3a323f1433bd688ac"}])
    );
    assert_eq!(decoded["pq_transparent_inputs"], json!([]));
    assert_eq!(decoded["pq_transparent_outputs"], json!([]));
    assert_eq!(
        decoded["v7"],
        json!({
            "fee_zatoshi": null,
            "nsm_zatoshi": 0,
            "coinbase": {
                "block_height": 2,
                "block_subsidy_zatoshi": 208_333_333_u64,
                "lockbox_deposits": [],
            },
        })
    );
}

/// A v7 payment Zakura 1.10.2 mined on an NU8 Regtest chain: one Bonsai-signed
/// post-quantum input pays 0.2 ZEC to a t-address and returns 0.4989 ZEC of change to
/// the spent post-quantum key, for a 50,000-zatoshi fee.
const PQ_TRANSPARENT_V7: &str = include_str!("../../../support/fixtures/pq_transparent_v7.hex");

#[tokio::test]
async fn decodes_post_quantum_inputs_outputs_and_the_stated_fee() {
    let (state, _dir) = state_with_local_wallet();
    let (status, decoded) = post_decode(state, PQ_TRANSPARENT_V7.trim()).await;

    assert_eq!(status, StatusCode::OK, "{decoded}");
    assert_eq!(
        decoded["txid"],
        "681d00baedf5f85b655a39561d1ed844f3274ec8c64e3e5b3874edd3ee3d0d3c"
    );
    assert_eq!(decoded["version"], 7);
    assert_eq!(decoded["branch_id"], "0x42e13092");
    assert_eq!(decoded["transparent_inputs"], json!([]));
    assert_eq!(
        decoded["transparent_outputs"],
        json!([{"value_zatoshi": 20_000_000, "script_pubkey": "76a91426ede1ee8ab85c629eb9353ba8b0c3e437675af188ac"}])
    );
    assert_eq!(
        decoded["pq_transparent_inputs"],
        json!([{"txid": "4749a956b65e528ea81a9b02bb79c5803ae4adbc1a6e330cf53f794ab3cb82e6", "vout": 0}])
    );
    // A post-quantum output's index continues after the legacy outputs (ZIP 273).
    assert_eq!(
        decoded["pq_transparent_outputs"],
        json!([{
            "vout": 1,
            "value_zatoshi": 49_890_000,
            "format": 0,
            "scheme": 1,
            "commitment": "90582eb31c07749dc3e5cf5fa0e0aa8d84801c32e0f06001a16437a82226b272",
        }])
    );
    assert_eq!(
        decoded["v7"],
        json!({"fee_zatoshi": 50_000, "nsm_zatoshi": 0, "coinbase": null})
    );
}

#[tokio::test]
async fn earlier_versions_report_no_v7_fields() {
    let (state, _dir) = state_with_local_wallet();
    let (status, decoded) = post_decode(state, V6_TRANSACTION).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(decoded["v7"], Value::Null);
    assert_eq!(decoded["pq_transparent_outputs"], json!([]));
}

#[tokio::test]
async fn malformed_and_truncated_transactions_return_json_400() {
    let (state, _dir) = state_with_local_wallet();
    for (raw, expected) in [
        ("not-hex".to_owned(), "invalid hex"),
        ("06000080".to_owned(), "invalid transaction"),
        (format!("{V6_TRANSACTION}00"), "trailing bytes"),
    ] {
        let (status, error) = post_decode(state.clone(), &raw).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{raw}");
        assert_eq!(error["error"]["status"], 400, "{raw}");
        assert!(
            error["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains(expected)),
            "{raw}"
        );
    }
}

#[tokio::test]
async fn oversized_transaction_returns_json_413() {
    let (state, _dir) = state_with_local_wallet();
    // hex for a 2 MB transaction is over the default body limit but reaches the decoder
    let (status, _) = post_decode(state.clone(), &"00".repeat(2_000_000)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let raw = "00".repeat(2 * 1024 * 1024);
    let (status, error) = post_decode(state, &raw).await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(error["error"]["status"], 413);
    assert!(
        error["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("maximum allowed size"))
    );
}
