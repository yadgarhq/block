//! Seeded rows are read-only (plan, B5 criterion 9; ADR-1706 SQ2, ADR-1625).
//!
//! When the edit's or the remove's `GetBlock` returns a row at ORG, TEAM or
//! SYSTEM level, the call is FAILED_PRECONDITION with a message that starts
//! `SEEDED_READ_ONLY: `, and no `UpdateBlock` or `DeleteBlock` is sent.

mod support;

use prost_types::FieldMask;
use support::db_stub::{got, key, row, scope, wire, Script};
use tonic::{Code, Request, Status};
use yadgar_block::pb::yadgar::blockapi::v1 as api;
use yadgar_block::pb::yadgar::blockapi::v1::block_service_server::BlockService;
use yadgar_block::pb::yadgar::common::v1::Level;

const SEEDED: [Level; 3] = [Level::Org, Level::Team, Level::System];

fn assert_seeded(refused: Status, level: Level, op: &str) {
    assert_eq!(
        refused.code(),
        Code::FailedPrecondition,
        "{op} at {level:?}: {refused:?}"
    );
    assert!(
        refused.message().starts_with("SEEDED_READ_ONLY: "),
        "{op} at {level:?}: {refused:?}"
    );
}

#[tokio::test]
async fn an_edit_of_a_seeded_row_is_refused_with_no_write() {
    for level in SEEDED {
        let (service, seen) = wire(Script {
            get: got(row("house-rules", level, 2, "s")),
            ..Default::default()
        })
        .await;
        let refused = service
            .edit_block(Request::new(api::EditBlockRequest {
                idempotency: key("k1"),
                scope: scope(),
                id: "yadgar:block:house-rules".into(),
                expect_version: 2,
                mask: Some(FieldMask {
                    paths: vec!["content".into()],
                }),
                content: "mine".into(),
                byte_cap: 0,
            }))
            .await
            .expect_err("a seeded row is read-only");
        assert_seeded(refused, level, "edit");
        let seen = seen.lock().unwrap();
        assert_eq!(seen.order, vec!["LookupWrite", "GetBlock"], "{level:?}");
        assert!(seen.update.is_empty() && seen.delete.is_empty());
    }
}

#[tokio::test]
async fn a_removal_of_a_seeded_row_is_refused_with_no_write() {
    for level in SEEDED {
        let (service, seen) = wire(Script {
            get: got(row("house-rules", level, 2, "s")),
            ..Default::default()
        })
        .await;
        let refused = service
            .remove_block(Request::new(api::RemoveBlockRequest {
                idempotency: key("k1"),
                scope: scope(),
                id: "yadgar:block:house-rules".into(),
                expect_version: 2,
            }))
            .await
            .expect_err("a seeded row is read-only");
        assert_seeded(refused, level, "remove");
        let seen = seen.lock().unwrap();
        assert_eq!(seen.order, vec!["LookupWrite", "GetBlock"], "{level:?}");
        assert!(seen.update.is_empty() && seen.delete.is_empty());
    }
}

/// The check names the token and nothing the caller could not read.
#[test]
fn the_check_passes_a_user_row_and_refuses_every_other_level() {
    assert!(yadgar_block::seeded::check(Level::User as i32, "edit").is_ok());
    for level in SEEDED {
        let refused =
            yadgar_block::seeded::check(level as i32, "edit").expect_err("a seeded level");
        assert_seeded(refused, level, "check");
    }
    // An unset or unknown level is not proof of a USER row: refused too.
    for level in [Level::Unspecified as i32, 99] {
        assert!(
            yadgar_block::seeded::check(level, "edit").is_err(),
            "{level}"
        );
    }
}
