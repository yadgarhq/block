//! Seeded rows are read-only (seeds SD-B3 criterion 2; The lock, 3;
//! ADR-1706 SQ2, ADR-1625).
//!
//! When the edit's or the remove's `GetBlock` returns a row whose ORIGIN is
//! SYSTEM, GOVERNED or STARTER, the call is FAILED_PRECONDITION with that
//! origin's sentence, and no `UpdateBlock` or `DeleteBlock` is sent. The rows
//! are classified by origin, never by level: a STARTER row sits at level
//! SYSTEM and still gets the starter sentence.

mod support;

use prost_types::FieldMask;
use support::db_stub::{got, key, scope, seeded_row, wire, Script};
use tonic::{Code, Request, Status};
use yadgar_block::pb::yadgar::block::v1 as db;
use yadgar_block::pb::yadgar::blockapi::v1 as api;
use yadgar_block::pb::yadgar::blockapi::v1::block_service_server::BlockService;
use yadgar_block::pb::yadgar::common::v1::{Level, Origin};

const ID: &str = "yadgar:block:house-rules";

/// Every seeded shape, with the exact sentence The lock, 3 gives it.
fn seeded() -> Vec<(Level, Origin, String)> {
    let governed = format!(
        "SEEDED_READ_ONLY: {ID} is governed content; change it by a pull request to the \
         organisation's Argo CD repository"
    );
    vec![
        (
            Level::System,
            Origin::System,
            format!(
                "SEEDED_READ_ONLY: {ID} is system content; copy it under a new name to change it"
            ),
        ),
        (Level::Org, Origin::Governed, governed.clone()),
        (Level::Team, Origin::Governed, governed),
        (
            Level::System,
            Origin::Starter,
            format!(
                "SEEDED_READ_ONLY: {ID} is starter content; create your own item named \
                 house-rules to overlay it, or copy it under a new name"
            ),
        ),
    ]
}

fn row(level: Level, origin: Origin) -> db::Block {
    seeded_row("house-rules", level, origin, 2, "s")
}

fn edit() -> api::EditBlockRequest {
    api::EditBlockRequest {
        idempotency: key("k1"),
        scope: scope(),
        id: ID.into(),
        expect_version: 2,
        mask: Some(FieldMask {
            paths: vec!["content".into()],
        }),
        content: "mine".into(),
        byte_cap: 0,
    }
}

fn remove() -> api::RemoveBlockRequest {
    api::RemoveBlockRequest {
        idempotency: key("k1"),
        scope: scope(),
        id: ID.into(),
        expect_version: 2,
    }
}

fn assert_refused(refused: Status, sentence: &str, what: &str) {
    assert_eq!(
        refused.code(),
        Code::FailedPrecondition,
        "{what}: {refused:?}"
    );
    assert_eq!(refused.message(), sentence, "{what}");
}

#[tokio::test]
async fn an_edit_of_a_seeded_row_is_refused_with_its_origin_s_sentence_and_no_write() {
    for (level, origin, sentence) in seeded() {
        let (service, seen) = wire(Script {
            get: got(row(level, origin)),
            ..Default::default()
        })
        .await;
        let refused = service
            .edit_block(Request::new(edit()))
            .await
            .expect_err("a seeded row is read-only");
        assert_refused(refused, &sentence, &format!("edit {level:?} {origin:?}"));
        let seen = seen.lock().unwrap();
        assert_eq!(seen.order, vec!["LookupWrite", "GetBlock"], "{origin:?}");
    }
}

#[tokio::test]
async fn a_removal_of_a_seeded_row_is_refused_with_its_origin_s_sentence_and_no_write() {
    for (level, origin, sentence) in seeded() {
        let (service, seen) = wire(Script {
            get: got(row(level, origin)),
            ..Default::default()
        })
        .await;
        let refused = service
            .remove_block(Request::new(remove()))
            .await
            .expect_err("a seeded row is read-only");
        assert_refused(refused, &sentence, &format!("remove {level:?} {origin:?}"));
        let seen = seen.lock().unwrap();
        assert_eq!(seen.order, vec!["LookupWrite", "GetBlock"], "{origin:?}");
    }
}

/// The check reads the origin and only the origin: a USER-origin row passes
/// whatever its level says, and a seeded origin is refused at level USER.
#[test]
fn the_check_classifies_by_origin_never_by_level() {
    let check = yadgar_block::seeded::check;
    assert!(check(&row(Level::User, Origin::User), "edit").is_ok());
    assert!(check(&row(Level::System, Origin::User), "edit").is_ok());
    for (_, origin, sentence) in seeded() {
        let refused = check(&row(Level::User, origin), "edit").expect_err("a seeded origin");
        assert_refused(refused, &sentence, &format!("{origin:?} at USER"));
    }
}

/// An unset or unknown origin is no proof of a USER row: nothing is written.
#[tokio::test]
async fn a_row_with_no_known_origin_is_not_written() {
    for origin in [Origin::Unspecified as i32, 99] {
        let mut r = row(Level::User, Origin::User);
        r.origin = origin;
        let (service, seen) = wire(Script {
            get: got(r),
            ..Default::default()
        })
        .await;
        let refused = service
            .edit_block(Request::new(edit()))
            .await
            .expect_err("no origin, no write");
        assert_eq!(refused.code(), Code::Internal, "{origin}: {refused:?}");
        let seen = seen.lock().unwrap();
        assert!(seen.update.is_empty() && seen.delete.is_empty(), "{origin}");
    }
}
