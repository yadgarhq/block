//! `SyncBlocks` is the seeder's, and only the seeder's (seeds SD-B3 criterion
//! 1; ADR-1886).
//!
//! Given the seeder's certificate (`seeder-caller`) and scope (U0), the call
//! is relayed field for field and the store's counts come back. Any other
//! certificate, any other scope user, or no certificate is
//! `PERMISSION_DENIED` with ZERO upstream calls. Every case crosses a real
//! TLS handshake: the check reads the name off the verified leaf.

mod support;

use support::db_stub::Script;
use support::seeder_rig::{Rig, SEEDER, U0};
use tonic::{Code, Request};
use yadgar_block::pb::yadgar::block::v1 as db;
use yadgar_block::pb::yadgar::blockapi::v1 as api;
use yadgar_block::pb::yadgar::common::v1 as common;

fn scope(user: &str) -> Option<common::Scope> {
    Some(common::Scope {
        user_id: user.into(),
        request_id: "r-sync".into(),
        ..Default::default()
    })
}

/// A GOVERNED sync of one ORG and one TEAM block, every field set.
fn request(user: &str) -> api::SyncBlocksRequest {
    api::SyncBlocksRequest {
        scope: scope(user),
        origin: common::Origin::Governed as i32,
        blocks: vec![
            api::DeclaredBlock {
                seed_key: "governed/org/rules".into(),
                level: common::Level::Org as i32,
                team_id: String::new(),
                name: "rules".into(),
                byte_cap: 512,
                content: "org rules".into(),
            },
            api::DeclaredBlock {
                seed_key: "governed/team/backend/rules-api".into(),
                level: common::Level::Team as i32,
                team_id: "yadgar:team:backend".into(),
                name: "rules-api".into(),
                byte_cap: 256,
                content: "team rules".into(),
            },
        ],
        allow_mass_removal: true,
        corpus_digest: "sha256:abc".into(),
    }
}

/// The store half the relay must send for [`request`].
fn relayed(user: &str) -> db::SyncBlocksRequest {
    let r = request(user);
    db::SyncBlocksRequest {
        scope: r.scope,
        origin: r.origin,
        blocks: vec![
            db::DeclaredBlock {
                seed_key: "governed/org/rules".into(),
                level: common::Level::Org as i32,
                team_id: String::new(),
                name: "rules".into(),
                byte_cap: 512,
                content: "org rules".into(),
            },
            db::DeclaredBlock {
                seed_key: "governed/team/backend/rules-api".into(),
                level: common::Level::Team as i32,
                team_id: "yadgar:team:backend".into(),
                name: "rules-api".into(),
                byte_cap: 256,
                content: "team rules".into(),
            },
        ],
        allow_mass_removal: true,
        corpus_digest: "sha256:abc".into(),
    }
}

fn counts() -> db::SyncBlocksResponse {
    db::SyncBlocksResponse {
        inserted: 1,
        updated: 2,
        restored: 3,
        removed: 4,
        unchanged: 5,
        declared: 2,
    }
}

#[tokio::test]
async fn the_seeder_s_leaf_and_scope_are_relayed_field_for_field() {
    let rig = Rig::start(Script {
        sync: Some(Ok(counts())),
        ..Default::default()
    })
    .await;
    let answer = rig
        .client(Some(SEEDER))
        .await
        .sync_blocks(Request::new(request(U0)))
        .await
        .expect("the seeder is admitted")
        .into_inner();
    assert_eq!(
        answer,
        api::SyncBlocksResponse {
            inserted: 1,
            updated: 2,
            restored: 3,
            removed: 4,
            unchanged: 5,
            declared: 2,
        }
    );
    let seen = rig.seen.lock().unwrap();
    assert_eq!(seen.order, vec!["SyncBlocks"]);
    assert_eq!(seen.sync, vec![relayed(U0)]);
}

/// The three refused shapes of ADR-1886, each with zero upstream calls.
#[tokio::test]
async fn any_other_certificate_or_scope_is_refused_with_zero_upstream_calls() {
    let shapes: [(&str, Option<&str>, &str); 4] = [
        ("the gateway's leaf with U0", Some("gateway-caller"), U0),
        ("block's own leaf with U0", Some("block-caller"), U0),
        ("the seeder's leaf with u1", Some(SEEDER), "yadgar:user:u1"),
        ("no certificate with U0", None, U0),
    ];
    for (what, leaf, user) in shapes {
        let rig = Rig::start(Script {
            sync: Some(Ok(counts())),
            ..Default::default()
        })
        .await;
        let refused = rig
            .client(leaf)
            .await
            .sync_blocks(Request::new(request(user)))
            .await
            .expect_err(what);
        assert_eq!(
            refused.code(),
            Code::PermissionDenied,
            "{what}: {refused:?}"
        );
        assert_eq!(rig.seen.lock().unwrap().calls(), 0, "{what}");
    }
}

/// The store's words reach the seeder on INVALID_ARGUMENT (the seed key and
/// index) and on FAILED_PRECONDITION (the mass-removal guard's counts).
#[tokio::test]
async fn a_store_refusal_of_the_set_keeps_its_message() {
    for (code, message) in [
        (
            Code::InvalidArgument,
            "seed key governed/team/backend/rules at index 1: the name rules is the ORG entry's",
        ),
        (
            Code::FailedPrecondition,
            "the sync removes 3 of 4 live GOVERNED blocks; set allow_mass_removal",
        ),
    ] {
        let rig = Rig::start(Script {
            sync: Some(Err((code, message.into()))),
            ..Default::default()
        })
        .await;
        let refused = rig
            .client(Some(SEEDER))
            .await
            .sync_blocks(Request::new(request(U0)))
            .await
            .expect_err("the store refused");
        assert_eq!(refused.code(), code, "{refused:?}");
        assert_eq!(refused.message(), message);
    }
}

/// F3: every store code reaches the seeder with its message intact, the
/// caller-gate refusal PERMISSION_DENIED included (it used to arrive as
/// INTERNAL "the block store is unavailable").
#[tokio::test]
async fn a_store_permission_denied_reaches_the_seeder_with_the_store_s_text() {
    let message = "block-caller: the client certificate names \"gateway-caller\"";
    for code in [
        Code::PermissionDenied,
        Code::Unavailable,
        Code::Internal,
        Code::ResourceExhausted,
    ] {
        let rig = Rig::start(Script {
            sync: Some(Err((code, message.into()))),
            ..Default::default()
        })
        .await;
        let refused = rig
            .client(Some(SEEDER))
            .await
            .sync_blocks(Request::new(request(U0)))
            .await
            .expect_err("the store refused");
        assert_eq!(refused.code(), code, "{refused:?}");
        assert_eq!(refused.message(), message, "{code:?}");
    }
}
