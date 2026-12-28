use super::*;
use crate::state::tests::{counting_rpc, state_with_local_wallet};
use crate::{
    db::Store,
    rpc::{ChainCheckpoint, NodeRpc},
    wallet::{RealWallet, WALLET_BIRTHDAY_HEIGHT},
};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
#[tokio::test]
async fn a_scan_behind_the_tip_publishes_only_while_it_is_canonical() {
    let checkpoint = |height, hash: &str| ChainCheckpoint {
        height,
        hash: hash.into(),
    };
    let (target, tip) = (checkpoint(10, "a"), checkpoint(12, "c"));
    let publishable = |scanned: Option<ChainCheckpoint>, canonical: Option<&'static str>| {
        let (target, tip) = (target.clone(), tip.clone());
        async move {
            scan_is_publishable(scanned.as_ref(), &target, &tip, |_| async move {
                Ok(canonical.map(str::to_owned))
            })
            .await
            .unwrap()
        }
    };
    assert!(publishable(Some(checkpoint(12, "c")), Some("c")).await);
    // mined past after reaching the target.
    assert!(publishable(Some(checkpoint(10, "a")), Some("a")).await);
    assert!(publishable(Some(checkpoint(11, "b")), Some("b")).await);
    // reorganized or rolled back below the scanned height.
    assert!(!publishable(Some(checkpoint(10, "a")), Some("x")).await);
    assert!(!publishable(Some(checkpoint(10, "a")), None).await);
    // short of the target.
    assert!(!publishable(Some(checkpoint(9, "z")), Some("z")).await);
    assert!(!publishable(Some(checkpoint(12, "z")), Some("c")).await);
    assert!(!publishable(Some(checkpoint(13, "d")), Some("c")).await);
    assert!(!publishable(None, Some("c")).await);
    // the tip dropped below the target.
    assert!(
        !scan_is_publishable(
            Some(&checkpoint(10, "a")),
            &checkpoint(12, "c"),
            &checkpoint(10, "a"),
            |_| async { unreachable!() },
        )
        .await
        .unwrap()
    );
    let below_birthday = checkpoint(u64::from(WALLET_BIRTHDAY_HEIGHT) - 1, "a");
    assert!(
        scan_is_publishable(None, &below_birthday, &below_birthday, |_| async {
            unreachable!()
        })
        .await
        .unwrap()
    );
}

#[tokio::test]
async fn publication_keeps_the_last_snapshot_unless_the_scan_reached_its_target() {
    use zcash_client_backend::{
        data_api::{
            chain::ChainState,
            scanning::{ScanPriority, ScanRange},
        },
        proto::compact_formats::CompactBlock,
    };
    use zcash_primitives::block::BlockHash;

    let hash = |height: u64| BlockHash([height as u8; 32]).to_string();
    // the node's tip height and its block hash at each height.
    let node = Arc::new(Mutex::new((4_u64, (0..=6).map(hash).collect::<Vec<_>>())));
    let rpc_node = node.clone();
    let rpc = Router::new().route(
        "/",
        post(move |Json(request): Json<Value>| {
            let node = rpc_node.clone();
            async move {
                let (tip, hashes) = node.lock().unwrap().clone();
                let result = match request["method"].as_str().unwrap() {
                    "getblockchaininfo" => {
                        json!({"chain":"regtest","blocks":tip,"bestblockhash":hashes[tip as usize]})
                    }
                    "getblockhash" => {
                        json!(hashes[request["params"][0].as_u64().unwrap() as usize])
                    }
                    method => panic!("unexpected rpc {method}"),
                };
                Json(json!({"jsonrpc":"2.0","id":request["id"],"result":result,"error":null}))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, rpc).await.unwrap() });
    let (mut state, _dir) = state_with_local_wallet();
    Arc::get_mut(&mut state.0).unwrap().rpc = NodeRpc::new(endpoint);

    let wallet = &state.0.wallet;
    wallet.update_chain_tip(4).await.unwrap();
    let blocks = (2..=4)
        .map(|height| CompactBlock {
            height,
            hash: vec![height as u8; 32],
            prev_hash: vec![(height - 1) as u8; 32],
            chain_metadata: Some(Default::default()),
            ..Default::default()
        })
        .collect();
    wallet
        .scan_batch(
            ScanRange::from_parts(2.into()..5.into(), ScanPriority::Historic),
            blocks,
            ChainState::empty(1.into(), BlockHash([1; 32])),
        )
        .await
        .unwrap();
    let target = |height| ChainCheckpoint {
        height,
        hash: hash(height),
    };

    // the scan reached its target and the tip moved on.
    node.lock().unwrap().0 = 6;
    state.refresh_wallet_snapshot(&target(4)).await.unwrap();
    let published = state.wallet_sync_status().await;
    assert_eq!(
        (published.fully_scanned_height, published.observed_height),
        (Some(4), Some(6))
    );
    state.0.wallet_snapshot.write().await.accounts[0].ironwood_zatoshi = 400_000_000;

    // short of the target, orphaned, and a tip that dropped below the target.
    for (target_height, tip, scanned_hash) in
        [(5, 6, hash(4)), (4, 6, "ee".repeat(32)), (6, 4, hash(4))]
    {
        {
            let mut node = node.lock().unwrap();
            node.0 = tip;
            node.1[4] = scanned_hash;
        }
        assert!(
            state
                .refresh_wallet_snapshot(&target(target_height))
                .await
                .is_err()
        );
        let snapshot = state.0.wallet_snapshot.read().await;
        assert_eq!(snapshot.accounts[0].ironwood_zatoshi, 400_000_000);
        assert_eq!(
            (
                snapshot.status.fully_scanned_height,
                snapshot.status.observed_height,
                snapshot.status.last_success_at,
            ),
            (
                published.fully_scanned_height,
                published.observed_height,
                published.last_success_at,
            )
        );
    }
}

#[tokio::test]
async fn synchronization_failure_preserves_the_last_good_snapshot() {
    let (state, _dir) = state_with_local_wallet();
    {
        let mut snapshot = state.0.wallet_snapshot.write().await;
        snapshot.accounts[0].ironwood_zatoshi = 400_000_000;
        snapshot.status.last_success_at = Some(123);
    }

    assert!(state.synchronize_wallet(Some(1)).await.is_err());

    let snapshot = state.0.wallet_snapshot.read().await;
    assert_eq!(snapshot.accounts[0].ironwood_zatoshi, 400_000_000);
    assert_eq!(snapshot.status.last_success_at, Some(123));
    assert_eq!(snapshot.status.state, "error");
    assert!(snapshot.status.error.is_some());
}

/// A lightwalletd that answers `GetLatestBlock` with a tip at height 101 while `up` is set and
/// with `UNAVAILABLE` otherwise, on every connection the server opens.
fn lightwalletd_tip(listener: tokio::net::TcpListener, up: Arc<AtomicBool>) {
    tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let up = up.clone();
            tokio::spawn(async move {
                let mut connection = h2::server::handshake(socket).await.unwrap();
                while let Some(request) = connection.accept().await {
                    let (request, mut response) = request.unwrap();
                    assert_eq!(
                        request.uri().path(),
                        "/cash.z.wallet.sdk.rpc.CompactTxStreamer/GetLatestBlock"
                    );
                    let mut stream = response
                        .send_response(
                            axum::http::Response::builder()
                                .status(200)
                                .header("content-type", "application/grpc")
                                .body(())
                                .unwrap(),
                            false,
                        )
                        .unwrap();
                    let mut trailers = axum::http::HeaderMap::new();
                    if up.load(Ordering::SeqCst) {
                        // gRPC frame containing BlockID: height=101, hash.
                        let mut frame = vec![0, 0, 0, 0, 36, 0x08, 101, 0x12, 32];
                        frame.extend_from_slice(&[0xaa; 32]);
                        stream
                            .send_data(axum::body::Bytes::from(frame), false)
                            .unwrap();
                        trailers.insert("grpc-status", "0".parse().unwrap());
                    } else {
                        trailers.insert("grpc-status", "14".parse().unwrap());
                    }
                    stream.send_trailers(trailers).unwrap();
                }
            });
        }
    });
}

#[tokio::test]
async fn lightwalletd_reachability_changes_emit_a_sync_event() {
    // The status handler probes lightwalletd on each request, but with the chain idle nothing
    // told an open dashboard to ask again, so its health label kept the last answer.
    let (rpc, _calls) = counting_rpc(true).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let lightwalletd = format!("http://{}", listener.local_addr().unwrap());
    let up = Arc::new(AtomicBool::new(true));
    lightwalletd_tip(listener, up.clone());
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("server.db")).unwrap();
    store.initialize().unwrap();
    let wallet = RealWallet::open(dir.path(), &store.seed().unwrap())
        .unwrap()
        .with_lightwalletd(lightwalletd);
    let state = AppState::new(store, wallet, rpc, "test".into());
    {
        // the wallet already matches the node's tip, so a tick has nothing to scan
        let mut snapshot = state.0.wallet_snapshot.write().await;
        snapshot.status.state = "ready";
        snapshot.status.fully_scanned_height = Some(101);
        snapshot.status.fully_scanned_hash = Some("a".repeat(64));
    }
    let mut events = state.0.events.subscribe();
    let mut topics = || std::iter::from_fn(|| events.try_recv().ok()).collect::<Vec<_>>();

    state.sync_if_chain_advanced().await.unwrap();
    assert!(
        topics().is_empty(),
        "a tick with nothing new emitted an event"
    );

    up.store(false, Ordering::SeqCst);
    state.sync_if_chain_advanced().await.unwrap();
    assert_eq!(topics(), ["sync"], "lightwalletd loss went unannounced");
    state.sync_if_chain_advanced().await.unwrap();
    assert!(
        topics().is_empty(),
        "an unchanged outage was announced again"
    );

    up.store(true, Ordering::SeqCst);
    state.sync_if_chain_advanced().await.unwrap();
    assert_eq!(topics(), ["sync"], "lightwalletd return went unannounced");
}

/// A chain as one tag byte per height: the block at height `h` has hash `[tag[h]; 32]`, and
/// the tip is the last height. Canonical blocks use their height as the tag, so the tests can
/// name a replacement or orphan by a different tag.
type Chain = Vec<u8>;

fn chain(tip: u8) -> Chain {
    (0..=tip).collect()
}

fn tag_hash(tag: u8) -> String {
    zcash_primitives::block::BlockHash([tag; 32]).to_string()
}

/// A Zakura and `ztreamer` pair for whole-sync tests. `index` lists the successive views the
/// index reports, one per `GetLatestBlock` call (the last one repeats); `GetBlock`,
/// `GetBlockRange` and `GetTreeState` serve the view of the latest such call, as `ztreamer`
/// serves its indexed blocks.
#[derive(Default)]
struct FakeChain {
    node: Chain,
    index: Vec<Chain>,
    latest_calls: usize,
    /// Replaces the node and the index with this chain on the first `GetSubtreeRoots` call,
    /// in the middle of a sync.
    switch_during_scan: Option<Chain>,
    /// Replaces the node and the index with this chain on the first `GetBlockRange` call,
    /// after `sync_pass` has validated the tip and updated `scan_queue`.
    switch_on_block_range: Option<Chain>,
    /// Replaces the node and the index with this chain on the first `getblockhash` call,
    /// during `find_rewind`.
    switch_on_block_hash: Option<Chain>,
    /// Forces `GetBlockRange` to return `OutOfRange` even when the node still has the target.
    fail_block_range_out_of_range: bool,
    generated: usize,
}

impl FakeChain {
    fn index_view(&self) -> &Chain {
        &self.index[self
            .latest_calls
            .saturating_sub(1)
            .min(self.index.len() - 1)]
    }
}

enum Wire {
    Varint(u64),
    Bytes(Vec<u8>),
}

fn read_varint(buf: &mut &[u8]) -> u64 {
    let (mut value, mut shift) = (0, 0);
    loop {
        let byte = buf[0];
        *buf = &buf[1..];
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return value;
        }
        shift += 7;
    }
}

fn decode_fields(mut buf: &[u8]) -> Vec<(u64, Wire)> {
    let mut fields = Vec::new();
    while !buf.is_empty() {
        let key = read_varint(&mut buf);
        let value = match key & 7 {
            0 => Wire::Varint(read_varint(&mut buf)),
            2 => {
                let len = read_varint(&mut buf) as usize;
                let (value, rest) = buf.split_at(len);
                buf = rest;
                Wire::Bytes(value.to_vec())
            }
            wire => panic!("unexpected protobuf wire type {wire}"),
        };
        fields.push((key >> 3, value));
    }
    fields
}

/// The `height` field of an encoded `BlockID`.
fn block_id_height(message: &[u8]) -> u64 {
    decode_fields(message)
        .into_iter()
        .find_map(|(number, value)| match (number, value) {
            (1, Wire::Varint(height)) => Some(height),
            _ => None,
        })
        .unwrap_or(0)
}

fn put_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn put_uint(out: &mut Vec<u8>, number: u64, value: u64) {
    put_varint(out, number << 3);
    put_varint(out, value);
}

fn put_bytes(out: &mut Vec<u8>, number: u64, value: &[u8]) {
    put_varint(out, number << 3 | 2);
    put_varint(out, value.len() as u64);
    out.extend_from_slice(value);
}

fn grpc_frame(message: &[u8]) -> axum::body::Bytes {
    let mut frame = vec![0];
    frame.extend_from_slice(&(message.len() as u32).to_be_bytes());
    frame.extend_from_slice(message);
    frame.into()
}

fn compact_block(view: &Chain, height: u64) -> Vec<u8> {
    let tag = view[height as usize];
    let mut block = Vec::new();
    put_uint(&mut block, 2, height);
    put_bytes(&mut block, 3, &[tag; 32]);
    let previous = height
        .checked_sub(1)
        .map_or(0, |height| view[height as usize]);
    put_bytes(&mut block, 4, &[previous; 32]);
    // empty ChainMetadata: every commitment tree size is zero.
    put_bytes(&mut block, 8, &[]);
    block
}

/// Answers one gRPC call: the response messages, or the gRPC status code of the failure.
fn answer(chain: &Mutex<FakeChain>, method: &str, request: &[u8]) -> Result<Vec<Vec<u8>>, u8> {
    let mut chain = chain.lock().unwrap();
    match method {
        "GetLatestBlock" => {
            chain.latest_calls += 1;
            let view = chain.index_view();
            let tip = view.len() as u64 - 1;
            let mut id = Vec::new();
            put_uint(&mut id, 1, tip);
            put_bytes(&mut id, 2, &[view[tip as usize]; 32]);
            Ok(vec![id])
        }
        "GetBlock" => {
            let height = block_id_height(request);
            let view = chain.index_view();
            if height as usize >= view.len() {
                return Err(11);
            }
            Ok(vec![compact_block(view, height)])
        }
        "GetBlockRange" => {
            if chain.fail_block_range_out_of_range {
                return Err(11);
            }
            if let Some(switched) = chain.switch_on_block_range.take() {
                chain.node = switched.clone();
                chain.index = vec![switched];
                chain.latest_calls = 0;
            }
            let range = decode_fields(request);
            let bound = |number| {
                range
                    .iter()
                    .find_map(|(field, value)| match value {
                        Wire::Bytes(id) if *field == number => Some(block_id_height(id)),
                        _ => None,
                    })
                    .unwrap()
            };
            let (start, end) = (bound(1), bound(2));
            let view = chain.index_view();
            if end as usize >= view.len() {
                return Err(11);
            }
            Ok((start..=end)
                .map(|height| compact_block(view, height))
                .collect())
        }
        "GetTreeState" => {
            let height = block_id_height(request);
            let view = chain.index_view();
            if height as usize >= view.len() {
                return Err(11);
            }
            let mut state = Vec::new();
            put_bytes(&mut state, 1, b"regtest");
            put_uint(&mut state, 2, height);
            put_bytes(
                &mut state,
                3,
                hex::encode([view[height as usize]; 32]).as_bytes(),
            );
            Ok(vec![state])
        }
        "GetSubtreeRoots" => {
            if let Some(switched) = chain.switch_during_scan.take() {
                chain.node = switched.clone();
                chain.index = vec![switched];
                chain.latest_calls = 0;
            }
            Ok(Vec::new())
        }
        "GetAddressUtxosStream" | "GetTaddressTransactions" => Ok(Vec::new()),
        // Post-quantum discovery asks which chain the index serves before it sends an address.
        "GetLightdInfo" => {
            let mut info = Vec::new();
            put_bytes(&mut info, 4, b"regtest");
            put_uint(&mut info, 19, 1); // pqTransparentSupport
            Ok(vec![info])
        }
        method => panic!("unexpected gRPC method {method}"),
    }
}

fn serve_index(listener: tokio::net::TcpListener, chain: Arc<Mutex<FakeChain>>) {
    tokio::spawn(async move {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let chain = chain.clone();
            tokio::spawn(async move {
                let mut connection = h2::server::handshake(socket).await.unwrap();
                while let Some(request) = connection.accept().await {
                    let (request, mut response) = request.unwrap();
                    let chain = chain.clone();
                    // Reading the request body needs the connection polled meanwhile.
                    tokio::spawn(async move {
                        let method = request.uri().path().rsplit('/').next().unwrap().to_owned();
                        let mut body = request.into_body();
                        let mut buf = Vec::new();
                        while let Some(chunk) = body.data().await {
                            let chunk = chunk.unwrap();
                            let _ = body.flow_control().release_capacity(chunk.len());
                            buf.extend_from_slice(&chunk);
                        }
                        let message = buf.get(5..).unwrap_or_default();
                        let reply = answer(&chain, &method, message);
                        let mut stream = response
                            .send_response(
                                axum::http::Response::builder()
                                    .status(200)
                                    .header("content-type", "application/grpc")
                                    .body(())
                                    .unwrap(),
                                false,
                            )
                            .unwrap();
                        let mut trailers = axum::http::HeaderMap::new();
                        match reply {
                            Ok(messages) => {
                                for message in messages {
                                    stream.send_data(grpc_frame(&message), false).unwrap();
                                }
                                trailers.insert("grpc-status", "0".parse().unwrap());
                            }
                            Err(code) => {
                                trailers.insert("grpc-status", code.to_string().parse().unwrap());
                            }
                        }
                        stream.send_trailers(trailers).unwrap();
                    });
                }
            });
        }
    });
}

fn serve_node(chain: Arc<Mutex<FakeChain>>) -> impl std::future::Future<Output = String> {
    let rpc = Router::new().route(
        "/",
        post(move |Json(request): Json<Value>| {
            let chain = chain.clone();
            async move {
                let mut chain = chain.lock().unwrap();
                let tip = chain.node.len() as u64 - 1;
                let params = &request["params"];
                let result = match request["method"].as_str().unwrap() {
                    "getblockchaininfo" => {
                        json!({"chain":"regtest","blocks":tip,"bestblockhash":tag_hash(chain.node[tip as usize])})
                    }
                    "getblockhash" => {
                        if let Some(switched) = chain.switch_on_block_hash.take() {
                            chain.node = switched.clone();
                            chain.index = vec![switched];
                            chain.latest_calls = 0;
                        }
                        match chain.node.get(params[0].as_u64().unwrap() as usize) {
                            Some(tag) => json!(tag_hash(*tag)),
                            None => {
                                return Json(json!({"jsonrpc":"2.0","id":request["id"],"result":null,
                                    "error":{"code":-1,"message":"block height out of range"}}));
                            }
                        }
                    }
                    "generate" => {
                        let tag = chain.node.len() as u8;
                        chain.node.push(tag);
                        chain.generated += 1;
                        json!([tag_hash(tag)])
                    }
                    "getblock" => {
                        let hash = params[0].as_str().unwrap();
                        let height = chain
                            .node
                            .iter()
                            .position(|tag| tag_hash(*tag) == hash)
                            .unwrap();
                        json!({"hash":hash,"height":height})
                    }
                    method => panic!("unexpected rpc {method}"),
                };
                Json(json!({"jsonrpc":"2.0","id":request["id"],"result":result,"error":null}))
            }
        }),
    );
    async move {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, rpc).await.unwrap() });
        endpoint
    }
}

/// An app state with a new wallet, against `chain`.
async fn new_state(chain: FakeChain) -> (AppState, Arc<Mutex<FakeChain>>, tempfile::TempDir) {
    let chain = Arc::new(Mutex::new(chain));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let index = format!("http://{}", listener.local_addr().unwrap());
    serve_index(listener, chain.clone());
    let rpc = serve_node(chain.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("server.db")).unwrap();
    store.initialize().unwrap();
    let wallet = RealWallet::open(dir.path(), &store.seed().unwrap())
        .unwrap()
        .with_lightwalletd(index);
    (AppState::new(store, wallet, rpc, "test".into()), chain, dir)
}

/// An app state whose wallet has scanned the canonical chain to height 3, against `chain`.
async fn state_scanned_to_3(
    chain: FakeChain,
) -> (AppState, Arc<Mutex<FakeChain>>, tempfile::TempDir) {
    use zcash_client_backend::{
        data_api::{
            chain::ChainState,
            scanning::{ScanPriority, ScanRange},
        },
        proto::compact_formats::CompactBlock,
    };
    use zcash_primitives::block::BlockHash;

    let (state, chain, dir) = new_state(chain).await;
    let wallet = &state.0.wallet;
    wallet.update_chain_tip(3).await.unwrap();
    let blocks = (2..=3)
        .map(|height| CompactBlock {
            height,
            hash: vec![height as u8; 32],
            prev_hash: vec![(height - 1) as u8; 32],
            chain_metadata: Some(Default::default()),
            ..Default::default()
        })
        .collect();
    wallet
        .scan_batch(
            ScanRange::from_parts(2.into()..4.into(), ScanPriority::Historic),
            blocks,
            ChainState::empty(1.into(), BlockHash([1; 32])),
        )
        .await
        .unwrap();
    (state, chain, dir)
}

async fn scanned_tip(state: &AppState) -> Option<ChainCheckpoint> {
    state.0.wallet.scanned_checkpoint().await.unwrap()
}

fn canonical(height: u64) -> Option<ChainCheckpoint> {
    Some(ChainCheckpoint {
        height,
        hash: tag_hash(height as u8),
    })
}

#[tokio::test]
async fn a_new_chain_does_not_wait_for_post_quantum_discovery() {
    // The wallet's tip starts at height 1, which a chain at genesis does not have. Discovery
    // there waited for the index to serve that block and slowed every start by 10 s.
    let (state, _chain, _dir) = new_state(FakeChain {
        node: chain(0),
        index: vec![chain(0)],
        ..Default::default()
    })
    .await;

    tokio::time::timeout(Duration::from_secs(5), state.synchronize_latest())
        .await
        .expect("the sync waited for a block the chain does not have")
        .unwrap();
}

#[tokio::test]
async fn sync_without_a_height_waits_for_the_index() {
    // Right after mining, Zakura is a block ahead of ztreamer's index for up to its 1 s head
    // poll. A sync that scanned straight away ended short of Zakura's tip and failed.
    let (state, _chain, _dir) = state_scanned_to_3(FakeChain {
        node: chain(4),
        index: vec![chain(3), chain(3), chain(4)],
        ..Default::default()
    })
    .await;

    state.synchronize_wallet(None).await.unwrap();

    assert_eq!(scanned_tip(&state).await, canonical(4));
    let status = state.wallet_sync_status().await;
    assert_eq!(
        (status.state, status.fully_scanned_height),
        ("ready", Some(4))
    );
}

#[tokio::test]
async fn sync_waits_for_a_target_above_the_mined_height() {
    // Another request mined past the height this sync was asked for; the scan targets Zakura's
    // tip, so it must also wait for the index to reach that tip.
    let (state, _chain, _dir) = state_scanned_to_3(FakeChain {
        node: chain(4),
        index: vec![chain(3), chain(3), chain(4)],
        ..Default::default()
    })
    .await;

    state.synchronize_wallet(Some(3)).await.unwrap();

    assert_eq!(scanned_tip(&state).await, canonical(4));
}

#[tokio::test]
async fn sync_outlasts_an_orphaned_index_tip() {
    // After a rollback, ztreamer briefly still reports the removed tip.
    let mut orphaned = chain(4);
    orphaned.push(0x55);
    let (state, _chain, _dir) = state_scanned_to_3(FakeChain {
        node: chain(4),
        index: vec![orphaned.clone(), orphaned, chain(4)],
        ..Default::default()
    })
    .await;

    state.synchronize_wallet(None).await.unwrap();

    assert_eq!(scanned_tip(&state).await, canonical(4));
}

#[tokio::test]
async fn sync_retargets_when_the_chain_changes_mid_scan() {
    // A reorg replaces the target after the wait, while the scan runs. The sync starts over
    // against Zakura's new tip instead of spinning on the orphaned target.
    let mut replaced = chain(3);
    replaced.push(0xb4);
    let (state, _chain, _dir) = state_scanned_to_3(FakeChain {
        node: chain(4),
        index: vec![chain(4)],
        switch_during_scan: Some(replaced),
        ..Default::default()
    })
    .await;

    state.synchronize_wallet(None).await.unwrap();

    assert_eq!(
        scanned_tip(&state).await,
        Some(ChainCheckpoint {
            height: 4,
            hash: tag_hash(0xb4),
        })
    );
}

#[tokio::test]
async fn sync_stops_at_its_deadline_and_keeps_the_last_snapshot() {
    let (state, _chain, _dir) = state_scanned_to_3(FakeChain {
        node: chain(4),
        index: vec![chain(3)],
        ..Default::default()
    })
    .await;
    {
        let mut snapshot = state.0.wallet_snapshot.write().await;
        snapshot.accounts[0].ironwood_zatoshi = 400_000_000;
        snapshot.status.last_success_at = Some(123);
    }
    let started = tokio::time::Instant::now();

    let error = state
        .synchronize_wallet_until(None, started + Duration::from_millis(1500))
        .await
        .unwrap_err();

    let elapsed = started.elapsed();
    assert!(
        (Duration::from_millis(1000)..Duration::from_secs(5)).contains(&elapsed),
        "{elapsed:?}"
    );
    assert!(
        format!("{error:#}").contains("indexed tip is height 3, behind the target"),
        "{error:#}"
    );
    let snapshot = state.0.wallet_snapshot.read().await;
    assert_eq!(snapshot.accounts[0].ironwood_zatoshi, 400_000_000);
    assert_eq!(snapshot.status.last_success_at, Some(123));
    assert_eq!(snapshot.status.state, "error");
    assert!(
        state.0.wallet_sync.try_lock().is_ok(),
        "the sync kept its lock"
    );
}

#[tokio::test]
async fn sync_ends_when_the_mined_height_is_rolled_back() {
    let (state, _chain, _dir) = state_scanned_to_3(FakeChain {
        node: chain(3),
        index: vec![chain(3)],
        ..Default::default()
    })
    .await;

    let error = tokio::time::timeout(Duration::from_secs(2), state.synchronize_wallet(Some(5)))
        .await
        .expect("a rolled-back mined height was retried")
        .unwrap_err();

    assert!(
        error.to_string().contains("no longer canonical"),
        "{error:#}"
    );
}

#[tokio::test]
async fn background_mining_generates_once_while_the_index_is_stale() {
    // The orphaned tip appears after the wait for the mined block. The sync retries; mining
    // must not.
    let mut orphaned = chain(4);
    orphaned.push(0x55);
    let (state, chain, _dir) = state_scanned_to_3(FakeChain {
        node: chain(3),
        index: vec![chain(4), orphaned, chain(4)],
        ..Default::default()
    })
    .await;

    state.mine_and_sync_background().await.unwrap();

    assert_eq!(chain.lock().unwrap().generated, 1);
    assert_eq!(scanned_tip(&state).await, canonical(4));
}

#[tokio::test]
async fn sync_retargets_when_the_chain_shrinks_mid_scan() {
    // After tip validation and `update_chain_tip(5)`, the chain rolls back to height 4 before
    // `GetBlockRange`. The sync must reclassify `OutOfRange`, trim the stale `scan_queue`
    // upper bound, and converge on height 4.
    let (state, _chain, _dir) = state_scanned_to_3(FakeChain {
        node: chain(5),
        index: vec![chain(5)],
        switch_on_block_range: Some(chain(4)),
        ..Default::default()
    })
    .await;

    state.synchronize_wallet(None).await.unwrap();

    assert_eq!(scanned_tip(&state).await, canonical(4));
    let status = state.wallet_sync_status().await;
    assert_eq!(
        (status.state, status.fully_scanned_height),
        ("ready", Some(4))
    );
}

#[tokio::test]
async fn sync_retargets_when_the_chain_shrinks_during_rewind_check() {
    // The chain rolls back from height 4 to height 2 while `find_rewind` validates height 3,
    // returning RPC error -1. The sync must retarget to height 2 and rewind the wallet.
    let (state, _chain, _dir) = state_scanned_to_3(FakeChain {
        node: chain(4),
        index: vec![chain(4)],
        switch_on_block_hash: Some(chain(2)),
        ..Default::default()
    })
    .await;

    state.synchronize_wallet(None).await.unwrap();

    assert_eq!(scanned_tip(&state).await, canonical(2));
}

#[tokio::test]
async fn sync_does_not_retry_out_of_range_when_the_target_is_still_canonical() {
    // A real `OutOfRange` bug while Zakura still has the target must fail promptly instead of
    // spinning until the 120 s reconciliation deadline.
    let (state, _chain, _dir) = state_scanned_to_3(FakeChain {
        node: chain(5),
        index: vec![chain(5)],
        fail_block_range_out_of_range: true,
        ..Default::default()
    })
    .await;

    let error = tokio::time::timeout(Duration::from_secs(2), state.synchronize_wallet(None))
        .await
        .expect("OutOfRange against a canonical target was retried")
        .unwrap_err();

    assert_eq!(
        error
            .downcast_ref::<tonic::Status>()
            .map(tonic::Status::code),
        Some(tonic::Code::OutOfRange),
        "{error:#}"
    );
}
