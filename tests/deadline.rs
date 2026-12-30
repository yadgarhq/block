//! The caller's deadline bounds every `block-db` hop (plan, B5 criterion 14;
//! ADR-1019).
//!
//! The caller reaches `block` over a real loopback connection, so the
//! `grpc-timeout` header is set by tonic's client and read by the handler, as
//! in production. The ceiling is the chart's 14 s, well above 2 s, so an end
//! within 3 s proves the caller's deadline was used, not the ceiling.

mod support;

use std::time::{Duration, Instant};

use support::db_stub::{client, scope, Script};
use tonic::{Code, Request};
use yadgar_block::pb::yadgar::blockapi::v1 as api;

#[tokio::test]
async fn a_two_second_deadline_ends_a_read_within_three() {
    let (mut client, seen) = client(Script {
        delay: Some(Duration::from_secs(5)),
        ..Default::default()
    })
    .await;

    let mut request = Request::new(api::ReadBlocksRequest { scope: scope() });
    request.set_timeout(Duration::from_secs(2));

    let started = Instant::now();
    let refused = tokio::time::timeout(Duration::from_secs(10), client.read_blocks(request))
        .await
        .expect("the call must end; the test's own bound is 10 s")
        .expect_err("the store answers after the deadline");
    let took = started.elapsed();

    assert_eq!(refused.code(), Code::DeadlineExceeded, "{refused:?}");
    assert!(
        took < Duration::from_secs(3),
        "the caller must get its answer within 3 s, took {took:?}"
    );
    assert_eq!(seen.lock().unwrap().order, vec!["ResolveBlocks"]);
}

/// A relayed sync past the caller's deadline is DEADLINE_EXCEEDED (seeds
/// SD-B3 criterion 4). The seeder's leaf and scope are admitted, so the call
/// reaches the store and waits on it.
#[tokio::test]
async fn a_two_second_deadline_ends_a_relayed_sync_within_three() {
    use support::seeder_rig::{Rig, SEEDER, U0};
    use yadgar_block::pb::yadgar::common::v1 as common;

    let rig = Rig::start(Script {
        delay: Some(Duration::from_secs(5)),
        ..Default::default()
    })
    .await;
    let mut client = rig.client(Some(SEEDER)).await;
    let mut request = Request::new(api::SyncBlocksRequest {
        scope: Some(common::Scope {
            user_id: U0.into(),
            ..Default::default()
        }),
        origin: common::Origin::System as i32,
        allow_mass_removal: true,
        ..Default::default()
    });
    request.set_timeout(Duration::from_secs(2));

    let started = Instant::now();
    let refused = tokio::time::timeout(Duration::from_secs(10), client.sync_blocks(request))
        .await
        .expect("the call must end; the test's own bound is 10 s")
        .expect_err("the store answers after the deadline");
    let took = started.elapsed();

    assert_eq!(refused.code(), Code::DeadlineExceeded, "{refused:?}");
    assert!(
        took < Duration::from_secs(3),
        "the caller must get its answer within 3 s, took {took:?}"
    );
    assert_eq!(rig.seen.lock().unwrap().order, vec!["SyncBlocks"]);
}
