//! Create, edit and remove: the keyed lookup (ADR-1051), the read, the
//! `SEEDED_READ_ONLY` check, and the CAS write (plan, B5 "Behaviour"), in
//! task's order (`src/service/keyed.rs`).
//!
//! **WHY THE LOOKUP RUNS BEFORE THE READ.** A same-key retry whose first
//! attempt was applied can fail the read (the block was removed), or build a
//! different store payload, before `block-db` ever sees the key. D9 says a
//! repeated key is a replay. So edit and remove ask the claim ledger first,
//! after their request-only checks and before anything else.
//!
//! **THE SEEDED CHECK RUNS ON THE READ.** A row that the read shows with an
//! origin other than USER is refused with `SEEDED_READ_ONLY:` and no write is sent
//! (ADR-1706 SQ2). A remove whose read finds nothing has no level to check:
//! it goes on to the store, which decides (task's `remove_read`).
//!
//! **EVERY WRITE HERE HAS A KEY.** This service refuses an empty key before
//! any call (`bounds::check_key`), so the lookup always runs.
//!
//! A LOOKUP FAILURE FAILS THE CALL through [`passthrough`]. There is no
//! fallback to the unlooked-up path: a store outage must stay visible.

use tonic::Status;
use yadgar_dial::Deadline;

use super::{bounds, passthrough, version_refused, Block};
use crate::fingerprint;
use crate::pb::yadgar::block::v1 as db;
use crate::pb::yadgar::block::v1::lookup_write_response::Outcome;
use crate::pb::yadgar::blockapi::v1 as api;
use crate::pb::yadgar::common::v1 as common;
use crate::seeded;

/// What a keyed write does next.
pub(super) enum Lookup {
    /// The key is claimed: the outcome the first attempt recorded, returned
    /// with no read and no write. Boxed: the miss is the common path.
    Hit(Box<Outcome>),
    /// The key is not claimed: the caller fingerprint the write carries, the
    /// same 32 bytes the lookup sent.
    Miss(Vec<u8>),
}

impl Block {
    /// Ask the claim ledger whether this key already holds an outcome.
    async fn look_up(
        &self,
        deadline: Deadline,
        scope: &Option<common::Scope>,
        idempotency: &Option<common::Idempotency>,
        rpc: db::WriteRpc,
        caller_fingerprint: Vec<u8>,
    ) -> Result<Lookup, Status> {
        let found = deadline
            .call(
                self.ceiling,
                tonic::Request::new(db::LookupWriteRequest {
                    scope: scope.clone(),
                    idempotency: idempotency.clone(),
                    rpc: rpc as i32,
                    caller_fingerprint: caller_fingerprint.clone(),
                }),
                |r| {
                    let mut db = self.db.clone();
                    async move { db.lookup_write(r).await }
                },
            )
            .await
            .map_err(|e| passthrough(e, "lookup"))?
            .into_inner();
        Ok(match found.outcome {
            Some(outcome) => Lookup::Hit(Box::new(outcome)),
            None => Lookup::Miss(caller_fingerprint),
        })
    }

    /// The current row, under the caller's reach.
    async fn get(
        &self,
        deadline: Deadline,
        scope: &Option<common::Scope>,
        id: &str,
    ) -> Result<tonic::Response<db::GetBlockResponse>, Status> {
        deadline
            .call(
                self.ceiling,
                tonic::Request::new(db::GetBlockRequest {
                    scope: scope.clone(),
                    id: id.to_string(),
                }),
                |r| {
                    let mut db = self.db.clone();
                    async move { db.get_block(r).await }
                },
            )
            .await
    }

    /// `CreateBlock`: request checks; the name claim; the create.
    ///
    /// **THE KEY'S LEDGER IS CONSULTED ONLY WHEN THE CLAIM WOULD REFUSE (D9).**
    /// A governed row that landed after the first attempt makes the claim
    /// refuse a retry the store would replay. So a refusal asks the ledger. A
    /// HIT sends the create to the store: its claim step runs before its
    /// governed check, and replays an identical payload or refuses a different
    /// one (DIFFERENT_REQUEST). The hit is NEVER replayed from here: a create
    /// claim stores no caller fingerprint, so the lookup cannot tell a retry
    /// from another request under the same key. A MISS refuses with the
    /// claim's ALREADY_EXISTS and sends nothing. An admitted create skips the
    /// lookup: the store's claim already replays it.
    pub(super) async fn create(
        &self,
        req: api::CreateBlockRequest,
        deadline: Deadline,
    ) -> Result<api::CreateBlockResponse, Status> {
        bounds::check_key(&req.idempotency)?;
        bounds::check_name(&req.name)?;
        bounds::check_byte_cap(req.byte_cap, true)?;
        bounds::check_content(&req.content, bounds::create_cap(req.byte_cap))?;
        // The name claim (seeds OR4 (c)) before the write.
        if let Some(refusal) = self.check_claim(deadline, &req.scope, &req.name).await? {
            let held = self
                .look_up(
                    deadline,
                    &req.scope,
                    &req.idempotency,
                    db::WriteRpc::CreateBlock,
                    fingerprint::create_block(&req),
                )
                .await?;
            if matches!(held, Lookup::Miss(_)) {
                return Err(refusal);
            }
        }
        // No level: `block-db` makes a USER row (ADR-1688).
        let request = db::CreateBlockRequest {
            idempotency: req.idempotency,
            scope: req.scope,
            name: req.name,
            byte_cap: req.byte_cap,
            content: req.content,
        };
        let created = deadline
            .call(self.ceiling, tonic::Request::new(request), |r| {
                let mut db = self.db.clone();
                async move { db.create_block(r).await }
            })
            .await
            .map_err(|e| passthrough(e, "create"))?
            .into_inner();
        Ok(api::CreateBlockResponse { meta: created.meta })
    }

    /// `EditBlock`: request checks; the caller fingerprint; the lookup; the
    /// read, whose NOT_FOUND passes through; the seeded check; the content
    /// against the cap it will have; the CAS write, which carries the caller's
    /// `expect_version`, never the version just read.
    pub(super) async fn edit(
        &self,
        req: api::EditBlockRequest,
        deadline: Deadline,
    ) -> Result<api::EditBlockResponse, Status> {
        bounds::check_key(&req.idempotency)?;
        bounds::check_id(&req.id)?;
        let paths = bounds::edit_paths(req.mask.as_ref())?;
        let writes = |path: &str| paths.iter().any(|p| p == path);
        // Before the read, the content is held to the cap it can be sure of:
        // the new cap when the mask names one, else the largest cap.
        let new_cap = writes("byte_cap").then_some(req.byte_cap);
        if let Some(cap) = new_cap {
            bounds::check_byte_cap(cap, false)?;
        }
        if writes("content") {
            bounds::check_content(&req.content, new_cap.unwrap_or(bounds::BYTE_CAP_MAX))?;
        }

        let caller_fingerprint = match self
            .look_up(
                deadline,
                &req.scope,
                &req.idempotency,
                db::WriteRpc::UpdateBlock,
                fingerprint::edit_block(&req),
            )
            .await?
        {
            Lookup::Hit(outcome) => {
                let recorded = replayed_update(outcome)?;
                return Ok(api::EditBlockResponse {
                    meta: recorded.meta,
                });
            }
            Lookup::Miss(caller_fingerprint) => caller_fingerprint,
        };

        let current = self
            .get(deadline, &req.scope, &req.id)
            .await
            .map_err(|e| passthrough(e, "edit-read"))?
            .into_inner()
            .block
            .ok_or_else(|| Status::not_found("no such block in this scope"))?;
        seeded::check(&current, "edit")?;
        if writes("content") && new_cap.is_none() {
            bounds::check_content(&req.content, current.byte_cap)?;
        }

        let read_version = current.meta.as_ref().map_or(0, |m| m.version);
        let expect_version = req.expect_version;
        let request = db::UpdateBlockRequest {
            idempotency: req.idempotency,
            scope: req.scope,
            id: req.id,
            expect_version: req.expect_version,
            mask: Some(prost_types::FieldMask { paths }),
            content: req.content,
            byte_cap: req.byte_cap,
            caller_fingerprint,
        };
        let updated = deadline
            .call(self.ceiling, tonic::Request::new(request), |r| {
                let mut db = self.db.clone();
                async move { db.update_block(r).await }
            })
            .await
            .map_err(|e| version_refused(e, "edit", "edit", Some(read_version), expect_version))?
            .into_inner();
        Ok(api::EditBlockResponse { meta: updated.meta })
    }

    /// `RemoveBlock`: request checks; the lookup (a hit replays the recorded
    /// delete); the pre-write read that supplies VERSION_MISMATCH (ADR-1050)
    /// and the seeded check, whose NOT_FOUND does not refuse; the delete.
    pub(super) async fn remove(
        &self,
        req: api::RemoveBlockRequest,
        deadline: Deadline,
    ) -> Result<api::RemoveBlockResponse, Status> {
        bounds::check_key(&req.idempotency)?;
        bounds::check_id(&req.id)?;
        let caller_fingerprint = match self
            .look_up(
                deadline,
                &req.scope,
                &req.idempotency,
                db::WriteRpc::DeleteBlock,
                fingerprint::remove_block(&req),
            )
            .await?
        {
            Lookup::Hit(outcome) => {
                replayed_delete(outcome)?;
                return Ok(api::RemoveBlockResponse {});
            }
            Lookup::Miss(caller_fingerprint) => caller_fingerprint,
        };
        let read_version = self.remove_read(deadline, &req.scope, &req.id).await?;
        let expect_version = req.expect_version;
        let request = db::DeleteBlockRequest {
            idempotency: req.idempotency,
            scope: req.scope,
            id: req.id,
            expect_version: req.expect_version,
            caller_fingerprint,
        };
        deadline
            .call(self.ceiling, tonic::Request::new(request), |r| {
                let mut db = self.db.clone();
                async move { db.delete_block(r).await }
            })
            .await
            .map_err(|e| version_refused(e, "remove", "removal", read_version, expect_version))?;
        Ok(api::RemoveBlockResponse {})
    }

    /// The remove's pre-write read (task's `remove_read`, ADR-1050): the
    /// version it saw, or `None` when the block is not there to read. A row it
    /// does read must be of origin USER (ADR-1706 SQ2). A NOT_FOUND goes on to the
    /// store, which decides.
    async fn remove_read(
        &self,
        deadline: Deadline,
        scope: &Option<common::Scope>,
        id: &str,
    ) -> Result<Option<u64>, Status> {
        match self.get(deadline, scope, id).await {
            Ok(got) => match got.into_inner().block {
                Some(row) => {
                    seeded::check(&row, "removal")?;
                    Ok(Some(row.meta.map_or(0, |m| m.version)))
                }
                None => Ok(None),
            },
            Err(e) if e.code() == tonic::Code::NotFound => Ok(None),
            Err(e) => Err(passthrough(e, "remove-read")),
        }
    }
}

/// A hit in the arm the lookup did not ask for. The store sets the arm that
/// matches the request's `rpc`, so this is a store fault. It is NEVER a miss:
/// that would write a second time under a key the store says it holds.
fn wrong_arm(rpc: &str) -> Status {
    tracing::error!(
        rpc,
        "block-db answered a lookup with another write's outcome"
    );
    Status::internal("the block store replayed an outcome for another write")
}

fn replayed_update(outcome: Box<Outcome>) -> Result<db::UpdateBlockResponse, Status> {
    match *outcome {
        Outcome::Update(recorded) => Ok(recorded),
        _ => Err(wrong_arm("UpdateBlock")),
    }
}

fn replayed_delete(outcome: Box<Outcome>) -> Result<db::DeleteBlockResponse, Status> {
    match *outcome {
        Outcome::Delete(recorded) => Ok(recorded),
        _ => Err(wrong_arm("DeleteBlock")),
    }
}
