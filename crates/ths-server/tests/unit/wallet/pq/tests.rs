use super::*;
use crate::db::Store;

#[tokio::test]
async fn an_expired_saved_payment_is_not_reused() {
    // The wallet refuses an expired saved payment, so an activity interrupted before its
    // journal entry would retry it forever.
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("server.db")).unwrap();
    store.initialize().unwrap();
    let wallet = RealWallet::open(dir.path(), &store.seed().unwrap()).unwrap();
    let payment_id = Uuid::from_u128(7);
    rusqlite::Connection::open(dir.path().join("wallet.db"))
        .unwrap()
        .execute(
            "INSERT INTO pq_transparent_proposals
                 (id, account_id, expiry_height, envelope, signed_tx)
             SELECT ?1, min(id), 50, x'00', x'00' FROM accounts",
            [payment_id.as_bytes().to_vec()],
        )
        .unwrap();
    wallet
        .with_db(move |db| {
            remember_pq_payment(db, "send", payment_id)?;
            assert_eq!(saved_pq_payment(db, "send", 50.into())?, Some(payment_id));
            assert_eq!(saved_pq_payment(db, "send", 51.into())?, None);
            Ok(())
        })
        .await
        .unwrap();
}
