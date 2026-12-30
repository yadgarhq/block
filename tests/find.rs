//! FindBlocks passes ListBlocks through (plan, B5 criterion 10; ADR-1692).

mod support;

use prost_types::Timestamp;
use support::db_stub::{client, scope, wire, Script};
use tonic::{Code, Request};
use yadgar_block::pb::yadgar::block::v1 as db;
use yadgar_block::pb::yadgar::blockapi::v1 as api;
use yadgar_block::pb::yadgar::blockapi::v1::block_service_server::BlockService;
use yadgar_block::pb::yadgar::common::v1::{Level, Origin};

fn summary(name: &str, level: Level, project: &str, shadowed: bool) -> db::BlockSummary {
    db::BlockSummary {
        id: format!("yadgar:block:{name}"),
        version: 2,
        level: level as i32,
        name: name.into(),
        byte_cap: 2_048,
        content_bytes: 10,
        updated_at: Some(Timestamp {
            seconds: 1_766_000_000,
            nanos: 0,
        }),
        project: project.into(),
        shadowed,
        ..Default::default()
    }
}

#[tokio::test]
async fn a_find_is_one_list_and_returns_its_page_unchanged() {
    let listed = db::ListBlocksResponse {
        blocks: vec![
            summary("house-rules", Level::System, "", false),
            summary("house-rules", Level::User, "yadgar:project:p2", true),
            summary("gotchas", Level::User, "yadgar:project:p1", false),
        ],
        next_page_token: "t2".into(),
    };
    let (service, seen) = wire(Script {
        list: Some(Ok(listed.clone())),
        ..Default::default()
    })
    .await;
    let answer = service
        .find_blocks(Request::new(api::FindBlocksRequest {
            scope: scope(),
            page_size: 2,
            page_token: "t".into(),
        }))
        .await
        .expect("a find")
        .into_inner();
    assert_eq!(
        answer.blocks, listed.blocks,
        "project and shadowed included"
    );
    assert_eq!(answer.next_page_token, "t2");

    let seen = seen.lock().unwrap();
    assert_eq!(seen.order, vec!["ListBlocks"]);
    assert_eq!(
        seen.list[0],
        db::ListBlocksRequest {
            scope: scope(),
            // The public API names no level: every level in reach.
            level: Level::Unspecified as i32,
            page_size: 2,
            page_token: "t".into(),
        }
    );
}

#[tokio::test]
async fn a_store_refusal_of_the_page_token_passes_through_as_its_code() {
    let (service, _) = wire(Script {
        list: Some(Err((Code::InvalidArgument, "bad token".into()))),
        ..Default::default()
    })
    .await;
    let refused = service
        .find_blocks(Request::new(api::FindBlocksRequest {
            scope: scope(),
            page_size: 2,
            page_token: "nope".into(),
        }))
        .await
        .expect_err("refused");
    assert_eq!(refused.code(), Code::InvalidArgument);
}

/// Seeds SD-B3 criterion 8 (#977, #1415 step 3): every listed row carries
/// `level` and `origin`, and a shadowed USER row carries `shadowed_by`. Over
/// a real loopback hop, so a field the vendored proto does not know
/// (`BlockSummary.origin` is field 11, `shadowed_by` field 10) would be
/// dropped on the way.
#[tokio::test]
async fn every_listed_row_carries_level_and_origin_and_a_shadowed_row_its_shadower() {
    let with = |name: &str, level: Level, origin: Origin, shadowed_by: Level| db::BlockSummary {
        origin: origin as i32,
        shadowed_by: shadowed_by as i32,
        ..summary(
            name,
            level,
            if level == Level::User {
                "yadgar:project:p1"
            } else {
                ""
            },
            shadowed_by != Level::Unspecified,
        )
    };
    let listed = db::ListBlocksResponse {
        blocks: vec![
            with(
                "capture-routing",
                Level::System,
                Origin::System,
                Level::Unspecified,
            ),
            with("style", Level::System, Origin::Starter, Level::Unspecified),
            with(
                "org-rules",
                Level::Org,
                Origin::Governed,
                Level::Unspecified,
            ),
            with(
                "team-rules",
                Level::Team,
                Origin::Governed,
                Level::Unspecified,
            ),
            with("capture-routing", Level::User, Origin::User, Level::System),
            with("team-rules", Level::User, Origin::User, Level::Team),
            with("style", Level::User, Origin::User, Level::Unspecified),
        ],
        next_page_token: String::new(),
    };
    let (mut client, _) = client(Script {
        list: Some(Ok(listed.clone())),
        ..Default::default()
    })
    .await;
    let answer = client
        .find_blocks(Request::new(api::FindBlocksRequest {
            scope: scope(),
            page_size: 0,
            page_token: String::new(),
        }))
        .await
        .expect("a find")
        .into_inner();
    assert_eq!(answer.blocks, listed.blocks);
    for row in &answer.blocks {
        assert_ne!(row.level, Level::Unspecified as i32, "{row:?}");
        assert_ne!(row.origin, Origin::Unspecified as i32, "{row:?}");
        assert_eq!(row.shadowed, row.shadowed_by != Level::Unspecified as i32);
    }
    let shadowed: Vec<(&str, i32)> = answer
        .blocks
        .iter()
        .filter(|r| r.shadowed)
        .map(|r| (r.name.as_str(), r.shadowed_by))
        .collect();
    assert_eq!(
        shadowed,
        vec![
            ("capture-routing", Level::System as i32),
            ("team-rules", Level::Team as i32),
        ]
    );
}
