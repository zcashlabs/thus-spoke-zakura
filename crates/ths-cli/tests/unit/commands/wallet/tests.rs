use super::*;
use crate::args::SendAmount;

fn send_args(from: u8, to: u8, destination_pool: Pool, memo: Option<&str>) -> SendArgs {
    SendArgs {
        from,
        to: Some(to),
        to_address: None,
        uri: None,
        amount: Some(SendAmount(1)),
        max: false,
        source_pool: Pool::Ironwood,
        destination_pool,
        memo: memo.map(str::to_owned),
    }
}

#[test]
fn sends_allow_the_same_account_only_between_pools() {
    for to in [1, 2] {
        for source in [Pool::Ironwood, Pool::Transparent] {
            for destination in [Pool::Ironwood, Pool::Transparent] {
                let mut args = send_args(1, to, destination, None);
                args.source_pool = source;
                assert_eq!(check_send(&args).is_ok(), to != 1 || source != destination);
            }
        }
    }
    let mut shield = send_args(1, 1, Pool::Ironwood, Some("memo"));
    shield.source_pool = Pool::Transparent;
    assert!(check_send(&shield).is_ok());
    assert!(check_send(&send_args(1, 1, Pool::Transparent, Some("hi"))).is_err());
    assert!(check_send(&send_args(1, 1, Pool::Transparent, Some(""))).is_err());
}

#[test]
fn sends_the_wallet_cannot_build_are_refused() {
    let mut memo = send_args(1, 2, Pool::Ironwood, Some("hi"));
    memo.source_pool = Pool::PqTransparent;
    let error = check_send(&memo).unwrap_err().to_string();
    assert!(error.contains("cannot carry a memo"), "{error}");

    let mut transparent = send_args(1, 2, Pool::PqTransparent, None);
    transparent.source_pool = Pool::Transparent;
    let error = check_send(&transparent).unwrap_err().to_string();
    assert!(error.contains("send them to ironwood first"), "{error}");
}

#[test]
fn memos_need_an_ironwood_destination() {
    assert!(check_send(&send_args(1, 2, Pool::PqTransparent, None)).is_ok());
    let error = check_send(&send_args(1, 2, Pool::PqTransparent, Some("hi")))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("--memo requires --destination-pool ironwood"),
        "{error}"
    );
}

#[test]
fn sends_are_checked_before_contacting_the_environment() {
    assert!(check_send(&send_args(1, 2, Pool::Ironwood, Some(""))).is_ok());
    assert!(check_send(&send_args(1, 2, Pool::Transparent, None)).is_ok());
    assert!(check_send(&send_args(3, 3, Pool::Ironwood, None)).is_err());
    assert!(check_send(&send_args(1, 2, Pool::Transparent, Some("hi"))).is_err());
    assert!(check_send(&send_args(1, 2, Pool::Transparent, Some(""))).is_err());
}

#[test]
fn external_address_sends_take_their_pool_from_the_address() {
    assert_eq!(
        address_pool("tmXzrDnkD3c38xn8CRzSqg8azgK24iuvzFZ"),
        Pool::Transparent
    );
    assert_eq!(address_pool("uregtest1external"), Pool::Ironwood);
    assert_eq!(
        address_pool(
            "turegtest1evpclpej9aqufdyc9v37pwc0ftmkpkamkp7f8zf7g92warv40j9mt2mcpd8h7al0dqa44ysvgm28xcms6u79phx3"
        ),
        Pool::PqTransparent
    );

    let mut args = send_args(1, 2, Pool::Ironwood, Some("hi"));
    args.to = None;
    args.to_address = Some("tmXzrDnkD3c38xn8CRzSqg8azgK24iuvzFZ".to_owned());
    args.destination_pool = address_pool(args.to_address.as_deref().unwrap());
    let error = check_send(&args).unwrap_err().to_string();
    assert!(
        error.contains("address that can receive Ironwood"),
        "{error}"
    );

    args.memo = None;
    assert!(check_send(&args).is_ok());
}
