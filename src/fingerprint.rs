//! The caller fingerprint (ADR-1051 rule 5): what a keyed `EditBlock` or
//! `RemoveBlock` was, as 32 raw SHA-256 bytes.
//!
//! **THE DERIVATION IS task's (`src/fingerprint.rs`), over this module's
//! method paths:** SHA-256 over the fully-qualified gRPC method path as UTF-8,
//! one 0x00 byte, then the prost encoding of the decoded blockapi request with
//! `scope` and `idempotency` absent, and the mask's paths sorted and
//! deduplicated. The mask is never empty here (refused before this runs), so
//! ADR-1052's empty-mask fold never runs.
//!
//! **PURE, AND A COMPATIBILITY SURFACE.** `block-db` stores these bytes on the
//! claim and compares them on every same-key retry, so a change to any part
//! of the derivation needs a `block-db` migration that NULLs every stored
//! caller fingerprint (a stored NULL replays, as task-db's does).
//! `tests/fingerprint.rs` pins the bytes with known answers computed outside
//! this crate.

use prost::Message;
use sha2::{Digest, Sha256};

use crate::pb::yadgar::blockapi::v1 as api;

/// The method path `CreateBlock` is served at.
pub const CREATE_BLOCK: &str = "/yadgar.blockapi.v1.BlockService/CreateBlock";
/// The method path `EditBlock` is served at.
pub const EDIT_BLOCK: &str = "/yadgar.blockapi.v1.BlockService/EditBlock";
/// The method path `RemoveBlock` is served at.
pub const REMOVE_BLOCK: &str = "/yadgar.blockapi.v1.BlockService/RemoveBlock";

/// SHA-256 over `path`, one 0x00 byte, then `encoded`.
fn digest(path: &str, encoded: &[u8]) -> Vec<u8> {
    let mut hash = Sha256::new();
    hash.update(path.as_bytes());
    hash.update([0u8]);
    hash.update(encoded);
    hash.finalize().to_vec()
}

/// The `CreateBlockRequest` the fingerprint encodes: `scope` and
/// `idempotency` absent.
pub fn normalised_create(req: &api::CreateBlockRequest) -> api::CreateBlockRequest {
    api::CreateBlockRequest {
        scope: None,
        idempotency: None,
        ..req.clone()
    }
}

/// The caller fingerprint of a `CreateBlock`. The refusal-path lookup sends it (`block-db`
/// requires 32 bytes); the create write carries none, so it is not stored.
pub fn create_block(req: &api::CreateBlockRequest) -> Vec<u8> {
    digest(CREATE_BLOCK, &normalised_create(req).encode_to_vec())
}

/// The `EditBlockRequest` the fingerprint encodes: `scope` and `idempotency`
/// absent, the mask's paths sorted and deduplicated.
pub fn normalised_edit(req: &api::EditBlockRequest) -> api::EditBlockRequest {
    let mut req = req.clone();
    req.scope = None;
    req.idempotency = None;
    req.mask = req.mask.filter(|m| !m.paths.is_empty()).map(|mut m| {
        m.paths.sort();
        m.paths.dedup();
        m
    });
    req
}

/// The `RemoveBlockRequest` the fingerprint encodes: `scope` and
/// `idempotency` absent.
pub fn normalised_remove(req: &api::RemoveBlockRequest) -> api::RemoveBlockRequest {
    api::RemoveBlockRequest {
        scope: None,
        idempotency: None,
        ..req.clone()
    }
}

/// The caller fingerprint of an `EditBlock`.
pub fn edit_block(req: &api::EditBlockRequest) -> Vec<u8> {
    digest(EDIT_BLOCK, &normalised_edit(req).encode_to_vec())
}

/// The caller fingerprint of a `RemoveBlock`.
pub fn remove_block(req: &api::RemoveBlockRequest) -> Vec<u8> {
    digest(REMOVE_BLOCK, &normalised_remove(req).encode_to_vec())
}
