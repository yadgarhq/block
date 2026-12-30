//! Name claims (seeds SD-B3 criterion 3; The lock, 6; OR4 (c), decided;
//! ADR-1618).
//!
//! Given a SYSTEM, ORG or TEAM(`backend`) block `rules`, when `u1` (a member
//! of `backend`) creates a USER block `rules`, the create is ALREADY_EXISTS
//! naming the governed row's URN, and no `CreateBlock` reaches `block-db`.
//! Given only a STARTER `rules`, the create is admitted: it is an overlay.
//!
//! The claim is read from the caller's resolved set (one `ResolveBlocks`),
//! and classified by `origin`: a STARTER row sits at level SYSTEM too.

mod support;

use support::db_stub::{seeded_row, wire, Script};
use tonic::{Code, Request};
use yadgar_block::pb::yadgar::block::v1 as db;
use yadgar_block::pb::yadgar::blockapi::v1 as api;
use yadgar_block::pb::yadgar::blockapi::v1::block_service_server::BlockService;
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

fn create(name: &str) -> api::CreateBlockRequest {
    api::CreateBlockRequest {
        idempotency: Some(common::Idempotency { key: "k1".into() }),
        scope: u1(),
        name: name.into(),
        byte_cap: 0,
        content: "mine".into(),
    }
}

/// A resolved set holding `holder` and an unrelated SYSTEM block.
fn resolved(holder: db::Block) -> Option<Result<db::ResolveBlocksResponse, (Code, String)>> {
    Some(Ok(db::ResolveBlocksResponse {
        blocks: vec![
            seeded_row("capture-routing", Level::System, Origin::System, 1, "c"),
            holder,
        ],
        ambiguous: vec![],
    }))
}

fn holder(level: Level, origin: Origin, id: &str) -> db::Block {
    let mut row = seeded_row("rules", level, origin, 1, "theirs");
    row.meta.as_mut().unwrap().id = id.into();
    row
}

#[tokio::test]
async fn a_name_a_system_org_or_caller_team_row_holds_is_refused_naming_its_urn() {
    for (level, origin, id) in [
        (
            Level::System,
            Origin::System,
            "yadgar:block:0e0e0e0e-0000-5000-8000-000000000001",
        ),
        (
            Level::Org,
            Origin::Governed,
            "yadgar:block:0e0e0e0e-0000-5000-8000-000000000002",
        ),
        (
            Level::Team,
            Origin::Governed,
            "yadgar:block:0e0e0e0e-0000-5000-8000-000000000003",
        ),
    ] {
        let (service, seen) = wire(Script {
            resolve: resolved(holder(level, origin, id)),
            ..Default::default()
        })
        .await;
        let refused = service
            .create_block(Request::new(create("rules")))
            .await
            .expect_err("the name is claimed");
        assert_eq!(
            refused.code(),
            Code::AlreadyExists,
            "{level:?}: {refused:?}"
        );
        assert!(
            refused.message().contains(id),
            "{level:?}: the message names the governed URN: {refused:?}"
        );
        let seen = seen.lock().unwrap();
        assert_eq!(seen.order, vec!["ResolveBlocks"], "{level:?}");
        assert!(seen.create.is_empty(), "{level:?}: nothing reaches the -db");
        assert_eq!(
            seen.resolve,
            vec![db::ResolveBlocksRequest { scope: u1() }],
            "{level:?}: the claim is read in the caller's scope"
        );
    }
}

#[tokio::test]
async fn a_name_only_a_starter_row_holds_is_created_as_an_overlay() {
    let (service, seen) = wire(Script {
        resolve: resolved(holder(
            Level::System,
            Origin::Starter,
            "yadgar:block:0e0e0e0e-0000-5000-8000-000000000004",
        )),
        create: Some(Ok(db::CreateBlockResponse {
            meta: Some(common::Meta {
                id: "yadgar:block:mine".into(),
                version: 1,
                ..Default::default()
            }),
        })),
        ..Default::default()
    })
    .await;
    let created = service
        .create_block(Request::new(create("rules")))
        .await
        .expect("an overlay of a starter row is admitted")
        .into_inner();
    assert_eq!(created.meta.unwrap().id, "yadgar:block:mine");
    let seen = seen.lock().unwrap();
    assert_eq!(seen.order, vec!["ResolveBlocks", "CreateBlock"]);
    assert_eq!(seen.create[0].name, "rules");
}

/// A claim on ANOTHER name does not refuse this one.
#[tokio::test]
async fn a_claim_on_another_name_does_not_refuse_the_create() {
    let (service, seen) = wire(Script {
        resolve: resolved(holder(
            Level::Org,
            Origin::Governed,
            "yadgar:block:0e0e0e0e-0000-5000-8000-000000000005",
        )),
        ..Default::default()
    })
    .await;
    service
        .create_block(Request::new(create("gotchas")))
        .await
        .expect("an unclaimed name is created");
    assert_eq!(
        seen.lock().unwrap().order,
        vec!["ResolveBlocks", "CreateBlock"]
    );
}

/// A name two of the caller's teams define is left out of the resolved set
/// with no URN (ADR-1691), so the store's create transaction decides: it
/// refuses with ALREADY_EXISTS naming a URN, and that text reaches the caller.
#[tokio::test]
async fn an_ambiguous_name_is_left_to_the_store_whose_refusal_names_the_urn() {
    let message = "block \"rules\" is held by the TEAM block yadgar:block:t; a USER block \
                   cannot overlay it under the same name (ADR-1618)";
    let (service, seen) = wire(Script {
        resolve: Some(Ok(db::ResolveBlocksResponse {
            blocks: vec![],
            ambiguous: vec![db::Ambiguous {
                name: "rules".into(),
                team_ids: vec!["yadgar:team:backend".into(), "yadgar:team:web".into()],
            }],
        })),
        create: Some(Err((Code::AlreadyExists, message.into()))),
        ..Default::default()
    })
    .await;
    let refused = service
        .create_block(Request::new(create("rules")))
        .await
        .expect_err("the store refuses");
    assert_eq!(refused.code(), Code::AlreadyExists);
    assert_eq!(refused.message(), message);
    assert_eq!(
        seen.lock().unwrap().order,
        vec!["ResolveBlocks", "CreateBlock"]
    );
}

/// A store that cannot answer the claim read fails the create, and no write
/// is sent: a claim that could not be checked is not assumed free.
#[tokio::test]
async fn an_unreadable_claim_fails_the_create_with_no_write() {
    let (service, seen) = wire(Script {
        resolve: Some(Err((Code::Unavailable, "down".into()))),
        ..Default::default()
    })
    .await;
    let refused = service
        .create_block(Request::new(create("rules")))
        .await
        .expect_err("the store is down");
    assert_eq!(refused.code(), Code::Unavailable, "{refused:?}");
    assert_eq!(seen.lock().unwrap().order, vec!["ResolveBlocks"]);
}
