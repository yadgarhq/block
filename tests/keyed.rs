//! The keyed writes (plan, B5 criteria 2, 6, 7 and 8; ADR-1051): the key's
//! bounds, the replay, VERSION_MISMATCH, and the remove's read.

mod support;

use prost_types::FieldMask;
use support::db_stub::{got, key, row, scope, wire, Script};
use tonic::{Code, Request};
use yadgar_block::fingerprint;
use yadgar_block::pb::yadgar::block::v1 as db;
use yadgar_block::pb::yadgar::block::v1::lookup_write_response::Outcome;
use yadgar_block::pb::yadgar::blockapi::v1 as api;
use yadgar_block::pb::yadgar::blockapi::v1::block_service_server::BlockService;
use yadgar_block::pb::yadgar::common::v1 as common;
use yadgar_block::pb::yadgar::common::v1::Level;

fn edit(k: &str, expect_version: u64, paths: &[&str]) -> api::EditBlockRequest {
    api::EditBlockRequest {
        idempotency: key(k),
        scope: scope(),
        id: "yadgar:block:gotchas".into(),
        expect_version,
        mask: Some(FieldMask {
            paths: paths.iter().map(|s| s.to_string()).collect(),
        }),
        content: "c".into(),
        byte_cap: 0,
    }
}

fn remove(k: &str, expect_version: u64) -> api::RemoveBlockRequest {
    api::RemoveBlockRequest {
        idempotency: key(k),
        scope: scope(),
        id: "yadgar:block:gotchas".into(),
        expect_version,
    }
}

fn create(k: &str) -> api::CreateBlockRequest {
    api::CreateBlockRequest {
        idempotency: key(k),
        scope: scope(),
        name: "gotchas".into(),
        byte_cap: 0,
        content: "g".into(),
    }
}

fn meta(version: u64) -> Option<common::Meta> {
    Some(common::Meta {
        id: "yadgar:block:gotchas".into(),
        version,
        ..Default::default()
    })
}

/// Criterion 2: an empty key, or one of 256 characters, is refused on each
/// write before any store call. 255 characters is the column width and
/// passes.
#[tokio::test]
async fn the_key_takes_1_to_255_characters_on_every_write() {
    let (service, seen) = wire(Script::default()).await;
    let long = "k".repeat(256);
    for k in ["", long.as_str()] {
        let refused = [
            service.create_block(Request::new(create(k))).await.err(),
            service
                .edit_block(Request::new(edit(k, 1, &["content"])))
                .await
                .err(),
            service.remove_block(Request::new(remove(k, 1))).await.err(),
        ];
        for status in refused {
            let status = status.expect("refused");
            assert_eq!(status.code(), Code::InvalidArgument, "{k:?}: {status:?}");
        }
    }
    let mut absent = create("k1");
    absent.idempotency = None;
    let status = service
        .create_block(Request::new(absent))
        .await
        .expect_err("an absent key is refused");
    assert_eq!(status.code(), Code::InvalidArgument);
    assert_eq!(seen.lock().unwrap().calls(), 0, "no store call");

    service
        .create_block(Request::new(create(&"k".repeat(255))))
        .await
        .expect("255 characters is within the bound");
    // The keyed lookup (D9), the name-claim read (seeds SD-B3), then the create.
    assert_eq!(
        seen.lock().unwrap().order,
        vec!["LookupWrite", "ResolveBlocks", "CreateBlock"]
    );
}

/// Criterion 6: a recorded update for `k1` is returned with no read and no
/// write; the lookup carries the request's caller fingerprint.
#[tokio::test]
async fn a_recorded_edit_replays_with_no_read_and_no_write() {
    let (service, seen) = wire(Script {
        lookup: Some(Ok(db::LookupWriteResponse {
            outcome: Some(Outcome::Update(db::UpdateBlockResponse { meta: meta(7) })),
        })),
        ..Default::default()
    })
    .await;
    let request = edit("k1", 1, &["content"]);
    let answer = service
        .edit_block(Request::new(request.clone()))
        .await
        .expect("the replay")
        .into_inner();
    assert_eq!(answer.meta, meta(7));

    let seen = seen.lock().unwrap();
    assert_eq!(
        seen.order,
        vec!["LookupWrite"],
        "no GetBlock, no UpdateBlock"
    );
    assert_eq!(
        seen.lookup[0],
        db::LookupWriteRequest {
            scope: scope(),
            idempotency: key("k1"),
            rpc: db::WriteRpc::UpdateBlock as i32,
            caller_fingerprint: fingerprint::edit_block(&request),
        }
    );
    assert_eq!(seen.lookup[0].caller_fingerprint.len(), 32);
}

/// A recorded delete replays the same way.
#[tokio::test]
async fn a_recorded_remove_replays_with_no_read_and_no_write() {
    let (service, seen) = wire(Script {
        lookup: Some(Ok(db::LookupWriteResponse {
            outcome: Some(Outcome::Delete(db::DeleteBlockResponse {})),
        })),
        ..Default::default()
    })
    .await;
    service
        .remove_block(Request::new(remove("k1", 1)))
        .await
        .expect("the replay");
    assert_eq!(seen.lock().unwrap().order, vec!["LookupWrite"]);
}

/// A miss runs the lookup, the read, then the CAS write carrying the
/// caller's `expect_version` and the same fingerprint the lookup sent.
#[tokio::test]
async fn a_missed_edit_reads_then_writes() {
    let (service, seen) = wire(Script {
        get: got(row("gotchas", Level::User, 4, "old")),
        update: Some(Ok(db::UpdateBlockResponse { meta: meta(5) })),
        ..Default::default()
    })
    .await;
    let request = edit("k1", 4, &["content"]);
    let answer = service
        .edit_block(Request::new(request.clone()))
        .await
        .expect("the edit")
        .into_inner();
    assert_eq!(answer.meta, meta(5));

    let seen = seen.lock().unwrap();
    assert_eq!(seen.order, vec!["LookupWrite", "GetBlock", "UpdateBlock"]);
    let update = &seen.update[0];
    assert_eq!(update.idempotency, key("k1"));
    assert_eq!(update.expect_version, 4);
    assert_eq!(update.content, "c");
    assert_eq!(update.mask.as_ref().unwrap().paths, vec!["content"]);
    assert_eq!(update.caller_fingerprint, fingerprint::edit_block(&request));
}

/// The mask names `content` and `byte_cap` only, and is never empty.
#[tokio::test]
async fn a_mask_outside_content_and_byte_cap_is_refused() {
    let (service, seen) = wire(Script::default()).await;
    for paths in [&[][..], &["name"][..], &["content", "level"][..]] {
        let refused = service
            .edit_block(Request::new(edit("k1", 1, paths)))
            .await
            .expect_err("refused");
        assert_eq!(refused.code(), Code::InvalidArgument, "{paths:?}");
    }
    assert_eq!(seen.lock().unwrap().calls(), 0);
}

/// Content over the row's current cap is refused after the read, with no
/// write; a new cap in the mask is checked before any call.
#[tokio::test]
async fn edited_content_is_held_to_the_cap() {
    let (service, seen) = wire(Script {
        get: got(row("gotchas", Level::User, 1, "old")),
        ..Default::default()
    })
    .await;
    let mut over_current = edit("k1", 1, &["content"]);
    over_current.content = "x".repeat(2_049);
    let refused = service
        .edit_block(Request::new(over_current))
        .await
        .expect_err("over the current 2,048 cap");
    assert_eq!(refused.code(), Code::InvalidArgument);
    assert!(seen.lock().unwrap().update.is_empty());

    let mut over_new = edit("k1", 1, &["content", "byte_cap"]);
    over_new.byte_cap = 16;
    over_new.content = "x".repeat(17);
    let before = seen.lock().unwrap().calls();
    let refused = service
        .edit_block(Request::new(over_new))
        .await
        .expect_err("over the new cap");
    assert_eq!(refused.code(), Code::InvalidArgument);
    assert_eq!(seen.lock().unwrap().calls(), before, "no store call");
}

/// Criterion 7: VERSION_MISMATCH follows the store's refusal only when the
/// read showed another version.
#[tokio::test]
async fn version_mismatch_is_added_only_when_the_read_differs() {
    for (read_at, tokened) in [(5, true), (4, false)] {
        let (service, _) = wire(Script {
            get: got(row("gotchas", Level::User, read_at, "old")),
            update: Some(Err((Code::FailedPrecondition, "cas".into()))),
            delete: Some(Err((Code::FailedPrecondition, "cas".into()))),
            ..Default::default()
        })
        .await;
        let edited = service
            .edit_block(Request::new(edit("k1", 4, &["content"])))
            .await
            .expect_err("the store refuses");
        let removed = service
            .remove_block(Request::new(remove("k2", 4)))
            .await
            .expect_err("the store refuses");
        for refused in [edited, removed] {
            assert_eq!(refused.code(), Code::FailedPrecondition);
            assert_eq!(
                refused.message().starts_with("VERSION_MISMATCH:"),
                tokened,
                "read at {read_at}: {refused:?}"
            );
        }
    }
}

/// Criterion 8: a remove whose read finds nothing still sends the delete,
/// and the store decides.
#[tokio::test]
async fn a_remove_whose_read_is_not_found_still_deletes() {
    let (service, seen) = wire(Script {
        get: Some(Err((Code::NotFound, "gone".into()))),
        ..Default::default()
    })
    .await;
    service
        .remove_block(Request::new(remove("k1", 3)))
        .await
        .expect("the store accepts the delete");
    let seen = seen.lock().unwrap();
    assert_eq!(seen.order, vec!["LookupWrite", "GetBlock", "DeleteBlock"]);
    assert_eq!(seen.delete[0].expect_version, 3);
    assert_eq!(seen.delete[0].idempotency, key("k1"));
}

/// An edit whose read finds nothing is NOT_FOUND, with no write.
#[tokio::test]
async fn an_edit_whose_read_is_not_found_is_not_found() {
    let (service, seen) = wire(Script {
        get: Some(Err((Code::NotFound, "gone".into()))),
        ..Default::default()
    })
    .await;
    let refused = service
        .edit_block(Request::new(edit("k1", 1, &["content"])))
        .await
        .expect_err("not found");
    assert_eq!(refused.code(), Code::NotFound);
    assert!(seen.lock().unwrap().update.is_empty());
}
