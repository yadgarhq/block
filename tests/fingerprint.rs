//! The caller fingerprint, pinned with known answers (plan, B5 criterion 11;
//! ADR-1051 rule 5).
//!
//! The hex below was computed OUTSIDE this crate, so a change to the
//! derivation turns these tests red:
//!
//! ```text
//! printf 'id: "yadgar:block:0190-a"\nexpect_version: 2\n\
//! mask { paths: "byte_cap" paths: "content" }\ncontent: "c"\nbyte_cap: 4096\n' \
//!   | protoc --encode=yadgar.blockapi.v1.EditBlockRequest -Iproto \
//!     proto/yadgar/blockapi/v1/blockapi.proto > edit.bin
//! (printf '/yadgar.blockapi.v1.BlockService/EditBlock\0'; cat edit.bin) | sha256sum
//! ```
//!
//! and the same for `RemoveBlockRequest` with `id` and `expect_version: 2`
//! under `.../RemoveBlock`. libprotoc 36.2 at proto v11.0.0.

use prost_types::FieldMask;
use yadgar_block::fingerprint;
use yadgar_block::pb::yadgar::blockapi::v1 as api;
use yadgar_block::pb::yadgar::common::v1 as common;

const EDIT_KNOWN: &str = "a6e733a89af2160fe1d7d892b40b3458bdf1723b856d11b640155bcc194450e0";
const REMOVE_KNOWN: &str = "2431bcd9e1b9af6ca888a03efae647e07502977b64d2cb8280b165fd692cdd9e";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn edit(paths: &[&str]) -> api::EditBlockRequest {
    api::EditBlockRequest {
        idempotency: Some(common::Idempotency { key: "k1".into() }),
        scope: Some(common::Scope {
            user_id: "yadgar:user:u1".into(),
            project_id: "yadgar:project:p1".into(),
            ..Default::default()
        }),
        id: "yadgar:block:0190-a".into(),
        expect_version: 2,
        mask: Some(FieldMask {
            paths: paths.iter().map(|s| s.to_string()).collect(),
        }),
        content: "c".into(),
        byte_cap: 4_096,
    }
}

#[test]
fn the_edit_fingerprint_is_the_known_answer() {
    assert_eq!(
        hex(&fingerprint::edit_block(&edit(&["content", "byte_cap"]))),
        EDIT_KNOWN
    );
}

#[test]
fn the_mask_order_does_not_change_the_fingerprint() {
    assert_eq!(
        hex(&fingerprint::edit_block(&edit(&["byte_cap", "content"]))),
        EDIT_KNOWN
    );
    assert_eq!(
        hex(&fingerprint::edit_block(&edit(&[
            "content", "byte_cap", "content"
        ]))),
        EDIT_KNOWN,
        "a repeated path counts once"
    );
}

#[test]
fn scope_and_key_are_outside_the_fingerprint() {
    let mut other = edit(&["content", "byte_cap"]);
    other.scope = None;
    other.idempotency = Some(common::Idempotency { key: "k2".into() });
    assert_eq!(hex(&fingerprint::edit_block(&other)), EDIT_KNOWN);
}

#[test]
fn a_different_field_changes_the_fingerprint() {
    let mut other = edit(&["content", "byte_cap"]);
    other.content = "c2".into();
    assert_ne!(hex(&fingerprint::edit_block(&other)), EDIT_KNOWN);
}

#[test]
fn the_remove_fingerprint_is_the_known_answer() {
    let request = api::RemoveBlockRequest {
        idempotency: Some(common::Idempotency { key: "k1".into() }),
        scope: None,
        id: "yadgar:block:0190-a".into(),
        expect_version: 2,
    };
    assert_eq!(hex(&fingerprint::remove_block(&request)), REMOVE_KNOWN);
}
