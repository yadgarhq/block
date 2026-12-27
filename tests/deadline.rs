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
