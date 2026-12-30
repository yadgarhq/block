//! Create and read (plan, B5 criteria 1, 3, 4 and 5), and the `BLOCK_BUDGET`
//! pass-through the plan's "Failure semantics" sets. The handlers are called
//! over a real loopback `BlockDbService` stub, so the codec, the trailers and
//! the `Status` round-trip are exercised.

mod support;

use support::db_stub::{key, row, scope, wire, Script};
use tonic::{Code, Request};
use yadgar_block::pb::yadgar::block::v1 as db;
use yadgar_block::pb::yadgar::blockapi::v1 as api;
use yadgar_block::pb::yadgar::blockapi::v1::block_service_server::BlockService;
use yadgar_block::pb::yadgar::common::v1 as common;
use yadgar_block::pb::yadgar::common::v1::Level;

fn create(name: &str, byte_cap: u32, content: &str) -> Request<api::CreateBlockRequest> {
    Request::new(api::CreateBlockRequest {
        idempotency: key("k1"),
        scope: scope(),
        name: name.into(),
        byte_cap,
        content: content.into(),
    })
}

fn created(id: &str) -> Script {
    Script {
        create: Some(Ok(db::CreateBlockResponse {
            meta: Some(common::Meta {
                id: id.into(),
                version: 1,
                ..Default::default()
            }),
        })),
        ..Default::default()
    }
}

/// Criterion 1: the create reaches `block-db` whole, with key `k1`. The
/// storage request has no `level` field at all: `block-db` sets it.
#[tokio::test]
async fn a_create_reaches_the_store_with_its_key_and_fields() {
    let (service, seen) = wire(created("yadgar:block:gotchas")).await;
    let answer = service
        .create_block(create("gotchas", 0, "g"))
        .await
        .expect("a valid create")
        .into_inner();
    assert_eq!(answer.meta.expect("meta").id, "yadgar:block:gotchas");

    let seen = seen.lock().unwrap();
    // The name-claim read in the caller's scope (seeds SD-B3), then the create.
    assert_eq!(
        seen.order,
        vec!["LookupWrite", "ResolveBlocks", "CreateBlock"]
    );
    assert_eq!(
        seen.resolve,
        vec![db::ResolveBlocksRequest { scope: scope() }]
    );
    assert_eq!(
        seen.create[0],
        db::CreateBlockRequest {
            idempotency: key("k1"),
            scope: scope(),
            name: "gotchas".into(),
            // Zero passes through: `block-db` applies the 2,048 default.
            byte_cap: 0,
            content: "g".into(),
        }
    );
}

/// Criterion 3: a bad name or content of 8,193 bytes is refused before any
/// store call; `capture-routing` reaches the store (ADR-1640).
#[tokio::test]
async fn a_bad_name_or_oversized_content_is_refused_before_the_store() {
    let (service, seen) = wire(created("yadgar:block:x")).await;
    let refusals = [
        create("Bad", 0, "g"),
        create("-a", 0, "g"),
        create("", 0, "g"),
        create("9a", 0, "g"),
        create(&"a".repeat(65), 0, "g"),
        create("gotchas", 8_192, &"x".repeat(8_193)),
        // Over the cap it names, and over the 2,048 default of a zero cap.
        create("gotchas", 16, &"x".repeat(17)),
        create("gotchas", 0, &"x".repeat(2_049)),
        create("gotchas", 8_193, "g"),
    ];
    for request in refusals {
        let name = request.get_ref().name.clone();
        let refused = service
            .create_block(request)
            .await
            .expect_err("refused at the bound");
        assert_eq!(
            refused.code(),
            Code::InvalidArgument,
            "{name:?}: {refused:?}"
        );
    }
    assert_eq!(seen.lock().unwrap().calls(), 0, "no store call");

    for ok in [
        create("capture-routing", 0, "g"),
        create(&"a".repeat(64), 0, ""),
        create("gotchas", 8_192, &"x".repeat(8_192)),
        create("gotchas", 0, &"x".repeat(2_048)),
    ] {
        service.create_block(ok).await.expect("within every bound");
    }
    let seen = seen.lock().unwrap();
    assert_eq!(seen.create.len(), 4);
    assert_eq!(seen.create[0].name, "capture-routing");
}

/// Criterion 4: one `ResolveBlocks` with the caller's scope, and its answer
/// returned unchanged.
#[tokio::test]
async fn a_read_is_one_resolve_and_returns_its_answer_unchanged() {
    let resolved = db::ResolveBlocksResponse {
        blocks: vec![
            row("house-rules", Level::System, 3, "s"),
            row("gotchas", Level::User, 1, "u"),
        ],
        ambiguous: vec![db::Ambiguous {
            name: "style".into(),
            team_ids: vec!["yadgar:team:t1".into(), "yadgar:team:t2".into()],
        }],
    };
    let (service, seen) = wire(Script {
        resolve: Some(Ok(resolved.clone())),
        ..Default::default()
    })
    .await;
    let answer = service
        .read_blocks(Request::new(api::ReadBlocksRequest { scope: scope() }))
        .await
        .expect("a read")
        .into_inner();
    assert_eq!(answer.blocks, resolved.blocks);
    assert_eq!(answer.ambiguous, resolved.ambiguous);

    let seen = seen.lock().unwrap();
    assert_eq!(seen.order, vec!["ResolveBlocks"]);
    assert_eq!(seen.resolve[0], db::ResolveBlocksRequest { scope: scope() });
}

/// Criterion 5: a store that cannot answer is UNAVAILABLE to the caller.
#[tokio::test]
async fn an_unavailable_store_makes_the_read_unavailable() {
    let (service, _) = wire(Script {
        resolve: Some(Err((Code::Unavailable, "down".into()))),
        ..Default::default()
    })
    .await;
    let refused = service
        .read_blocks(Request::new(api::ReadBlocksRequest { scope: scope() }))
        .await
        .expect_err("the store is down");
    assert_eq!(refused.code(), Code::Unavailable, "{refused:?}");
}

/// "Failure semantics": `BLOCK_BUDGET` from `block-db` reaches the caller
/// with its code and its message, so the gateway can pass the token through
/// (ADR-1625, ADR-1689).
#[tokio::test]
async fn a_budget_refusal_keeps_its_token() {
    let message = "BLOCK_BUDGET: the owner holds 10 live blocks";
    let (service, _) = wire(Script {
        create: Some(Err((Code::ResourceExhausted, message.into()))),
        ..Default::default()
    })
    .await;
    let refused = service
        .create_block(create("gotchas", 0, "g"))
        .await
        .expect_err("over the budget");
    assert_eq!(refused.code(), Code::ResourceExhausted, "{refused:?}");
    assert_eq!(refused.message(), message);
}

/// ALREADY_EXISTS keeps the store's text, which names the URN (D48).
#[tokio::test]
async fn a_taken_name_keeps_the_urn() {
    let message = "a block named gotchas exists: yadgar:block:0190-b";
    let (service, _) = wire(Script {
        create: Some(Err((Code::AlreadyExists, message.into()))),
        ..Default::default()
    })
    .await;
    let refused = service
        .create_block(create("gotchas", 0, "g"))
        .await
        .expect_err("taken");
    assert_eq!(refused.code(), Code::AlreadyExists);
    assert_eq!(refused.message(), message);
}
