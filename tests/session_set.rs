//! `capture-routing` in the session set (seeds SD-B3 criteria 6 and 7;
//! ADR-1640: "pulled into every session at start"; ADR-1687).
//!
//! The SessionStart block read is `ReadBlocks`, one `ResolveBlocks` relayed
//! unchanged. These tests cross a real loopback hop, so a field the vendored
//! proto does not know (`origin`, field 21) would be dropped by prost on the
//! way and fail them: that is what the v13.4.0 pin fixes.

mod support;

use support::db_stub::{client, seeded_row, Script};
use tonic::Request;
use yadgar_block::pb::yadgar::block::v1 as db;
use yadgar_block::pb::yadgar::blockapi::v1 as api;
use yadgar_block::pb::yadgar::common::v1::{self as common, Level, Origin};

/// `u1`: a member of team `backend`.
fn u1() -> Option<common::Scope> {
    Some(common::Scope {
        user_id: "yadgar:user:u1".into(),
        project_id: "yadgar:project:p1".into(),
        team_ids: vec!["yadgar:team:backend".into()],
        ..Default::default()
    })
}

async fn read(resolved: db::ResolveBlocksResponse) -> api::ReadBlocksResponse {
    let (mut client, seen) = client(Script {
        resolve: Some(Ok(resolved)),
        ..Default::default()
    })
    .await;
    let answer = client
        .read_blocks(Request::new(api::ReadBlocksRequest { scope: u1() }))
        .await
        .expect("a read")
        .into_inner();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.order, vec!["ResolveBlocks"]);
    assert_eq!(seen.resolve, vec![db::ResolveBlocksRequest { scope: u1() }]);
    answer
}

/// The (name, level, origin) of every block in a set, in order.
fn shape(blocks: &[db::Block]) -> Vec<(String, i32, i32)> {
    blocks
        .iter()
        .map(|b| (b.name.clone(), b.level, b.origin))
        .collect()
}

#[tokio::test]
async fn the_system_capture_routing_and_a_seeded_org_block_are_both_injected() {
    let resolved = db::ResolveBlocksResponse {
        blocks: vec![
            seeded_row("capture-routing", Level::System, Origin::System, 1, "c"),
            seeded_row("org-rules", Level::Org, Origin::Governed, 1, "o"),
        ],
        ambiguous: vec![],
    };
    let answer = read(resolved.clone()).await;
    assert_eq!(answer.blocks, resolved.blocks);
    assert_eq!(
        shape(&answer.blocks),
        vec![
            (
                "capture-routing".into(),
                Level::System as i32,
                Origin::System as i32
            ),
            (
                "org-rules".into(),
                Level::Org as i32,
                Origin::Governed as i32
            ),
        ]
    );
}

/// An org routing block "adds to the system block and never replaces it".
#[tokio::test]
async fn an_org_capture_routing_org_block_sits_beside_the_system_one() {
    let resolved = db::ResolveBlocksResponse {
        blocks: vec![
            seeded_row("capture-routing", Level::System, Origin::System, 1, "c"),
            seeded_row("capture-routing-org", Level::Org, Origin::Governed, 1, "o"),
        ],
        ambiguous: vec![],
    };
    let answer = read(resolved.clone()).await;
    assert_eq!(answer.blocks, resolved.blocks);
    assert_eq!(
        shape(&answer.blocks),
        vec![
            (
                "capture-routing".into(),
                Level::System as i32,
                Origin::System as i32
            ),
            (
                "capture-routing-org".into(),
                Level::Org as i32,
                Origin::Governed as i32
            ),
        ]
    );
}

/// A STARTER row keeps its origin through the hop: a client tells it from a
/// SYSTEM row by `origin`, since both sit at level SYSTEM.
#[tokio::test]
async fn a_starter_row_keeps_its_origin_through_the_hop() {
    let resolved = db::ResolveBlocksResponse {
        blocks: vec![seeded_row("style", Level::System, Origin::Starter, 1, "s")],
        ambiguous: vec![],
    };
    let answer = read(resolved).await;
    assert_eq!(answer.blocks[0].origin, Origin::Starter as i32);
}
