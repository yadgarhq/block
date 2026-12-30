//! `SyncBlocks`: the seeder's whole-set sync, relayed to `block-db` (seeds
//! SD-B3; ADR-1707, ADR-1886).
//!
//! **THE CALLER CHECK RUNS FIRST, BEFORE ANY UPSTREAM CALL.** A call is
//! admitted only when the verified client certificate names `seeder-caller`
//! AND `Scope.user_id` is the seeder's principal, U0 (ADR-1886: "neither one
//! is trusted alone"). Any other certificate, any other scope user, or no
//! certificate at all is `PERMISSION_DENIED`, and nothing is sent to
//! `block-db`. U0 is ADMITTED as a caller scope here (ADR-1886); it is never
//! refused as one.
//!
//! The name is read with `yadgar_lifecycle::serve_tls::caller_common_name`,
//! as `block-db` reads `block`'s leaf (`block-db` `src/caller.rs`), so the two
//! hops parse a client leaf one way. `None` (cleartext, `clientAuth: off`, or
//! `optional` with no certificate presented) is a refusal.
//!
//! **THE RELAY IS FIELD FOR FIELD.** `blockapi.v1` declares its own sync
//! messages (buf STANDARD), so each field is copied by name; nothing is
//! dropped or derived here. `block-db` validates the set, takes the sentinel
//! lock and answers the counts.
//!
//! **THE STORE'S WORDS REACH THE SEEDER** on `INVALID_ARGUMENT` (the seed key
//! and index, or the owner budget) and on `FAILED_PRECONDITION` (the
//! mass-removal guard's two counts). The seeder is the only admitted caller,
//! and those messages are what it logs to tell an operator which entry to fix.
//! Every other code goes through [`super::passthrough`].

use tonic::Status;
use yadgar_dial::Deadline;

use super::{passthrough, Block};
use crate::pb::yadgar::block::v1 as db;
use crate::pb::yadgar::blockapi::v1 as api;
use crate::pb::yadgar::common::v1 as common;

/// The ONE client certificate common name `SyncBlocks` admits: the seeder's
/// leaf, as `platform` issues it (`seeder-client-tls`).
pub const SEEDER_CALLER: &str = "seeder-caller";

/// The seeder's principal: U0, the system user that owns every seeded row
/// (ADR-1623, ADR-1886). The same literal as `yadgar_store::SYSTEM_USER_ID`;
/// written here because a logic service carries no store crate (D4).
pub const SEEDER_PRINCIPAL: &str = "yadgar:user:01938a6e-2c00-7000-8000-000000000001"; // ADR-0569-EXCEPTION(CB): an identity fixed by ADR-1623, not a knob.

/// `PERMISSION_DENIED` unless `caller` is exactly [`SEEDER_CALLER`] AND the
/// scope's user is exactly [`SEEDER_PRINCIPAL`].
pub fn admit(caller: Option<&str>, scope: Option<&common::Scope>) -> Result<(), Status> {
    let user = scope.map_or("", |s| s.user_id.as_str());
    if caller == Some(SEEDER_CALLER) && user == SEEDER_PRINCIPAL {
        return Ok(());
    }
    Err(Status::permission_denied(format!(
        "SyncBlocks is callable by the seeder only: the client certificate must name \
         {SEEDER_CALLER:?} and the scope's user must be {SEEDER_PRINCIPAL}; this call's \
         certificate names {} and its scope's user is {user:?}. Nothing was sent",
        caller.map_or_else(|| "no caller".to_string(), |c| format!("{c:?}"))
    )))
}

/// The store half of the request, field for field.
fn relay(req: api::SyncBlocksRequest) -> db::SyncBlocksRequest {
    db::SyncBlocksRequest {
        scope: req.scope,
        origin: req.origin,
        blocks: req
            .blocks
            .into_iter()
            .map(|b| db::DeclaredBlock {
                seed_key: b.seed_key,
                level: b.level,
                team_id: b.team_id,
                name: b.name,
                byte_cap: b.byte_cap,
                content: b.content,
            })
            .collect(),
        allow_mass_removal: req.allow_mass_removal,
        corpus_digest: req.corpus_digest,
    }
}

/// A store refusal of a sync: the store's message on `INVALID_ARGUMENT` and
/// `FAILED_PRECONDITION`, [`passthrough`] for every other code.
fn refused(status: Status) -> Status {
    match status.code() {
        tonic::Code::InvalidArgument | tonic::Code::FailedPrecondition => {
            tracing::warn!(
                op = "sync",
                code = ?status.code(),
                db_message = status.message(),
                "block-db refused a sync"
            );
            Status::new(status.code(), status.message().to_string())
        }
        _ => passthrough(status, "sync"),
    }
}

impl Block {
    /// `SyncBlocks`: the caller check, then one `SyncBlocks` to `block-db`
    /// under the caller's deadline, and its counts returned unchanged.
    pub(super) async fn sync(
        &self,
        caller: Option<&str>,
        req: api::SyncBlocksRequest,
        deadline: Deadline,
    ) -> Result<api::SyncBlocksResponse, Status> {
        admit(caller, req.scope.as_ref())?;
        let synced = deadline
            .call(self.ceiling, tonic::Request::new(relay(req)), |r| {
                let mut db = self.db.clone();
                async move { db.sync_blocks(r).await }
            })
            .await
            .map_err(refused)?
            .into_inner();
        Ok(api::SyncBlocksResponse {
            inserted: synced.inserted,
            updated: synced.updated,
            restored: synced.restored,
            removed: synced.removed,
            unchanged: synced.unchanged,
            declared: synced.declared,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(user: &str) -> Option<common::Scope> {
        Some(common::Scope {
            user_id: user.into(),
            ..Default::default()
        })
    }

    #[test]
    fn only_the_seeder_leaf_with_u0_is_admitted() {
        assert!(admit(Some(SEEDER_CALLER), scope(SEEDER_PRINCIPAL).as_ref()).is_ok());
        let refused = [
            (None, scope(SEEDER_PRINCIPAL)),
            (Some("gateway-caller"), scope(SEEDER_PRINCIPAL)),
            (Some("block-caller"), scope(SEEDER_PRINCIPAL)),
            (Some("Seeder-Caller"), scope(SEEDER_PRINCIPAL)),
            (Some("seeder-caller "), scope(SEEDER_PRINCIPAL)),
            (Some(SEEDER_CALLER), scope("yadgar:user:u1")),
            (Some(SEEDER_CALLER), scope("yadgar:system:seeder")),
            (Some(SEEDER_CALLER), scope("")),
            (Some(SEEDER_CALLER), None),
        ];
        for (caller, scope) in refused {
            let err = admit(caller, scope.as_ref()).expect_err("refused");
            assert_eq!(
                err.code(),
                tonic::Code::PermissionDenied,
                "{caller:?} {scope:?}"
            );
        }
    }

    #[test]
    fn the_principal_is_adr_1623_s_user() {
        assert_eq!(
            SEEDER_PRINCIPAL,
            "yadgar:user:01938a6e-2c00-7000-8000-000000000001"
        );
    }
}
