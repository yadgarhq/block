//! `BlockService`. Business rules here; storage over the `-db` API, never
//! directly (D4).
//!
//! The files split as agent-prompt's do: the five trait methods are in
//! `handlers`; the keyed writes (edit and remove, ADR-1051) are in `keyed`;
//! the request checks are in `bounds`; the seeder's `SyncBlocks` relay is in
//! `sync`; everything they call is here. The `SEEDED_READ_ONLY` check is
//! `crate::seeded`; the create's name claim is [`Block::check_claim`].

use tonic::Status;
use yadgar_dial::Deadline;

use crate::pb::yadgar::block::v1 as db;
use crate::pb::yadgar::block::v1::block_db_service_client::BlockDbServiceClient;
use crate::pb::yadgar::common::v1 as common;

mod bounds;
mod handlers;
mod keyed;
mod sync;

/// Copy the scope fields a record needs, before the request is consumed. An
/// absent scope yields empty strings: telemetry must never be the thing that
/// fails a request (D67).
fn tel_scope(scope: Option<&common::Scope>) -> yadgar_telemetry::observe::Scope {
    yadgar_telemetry::observe::Scope {
        request_id: scope.map(|s| s.request_id.clone()).unwrap_or_default(),
        instance_id: scope.map(|s| s.instance_id.clone()).unwrap_or_default(),
        user_id: scope.map(|s| s.user_id.clone()).unwrap_or_default(),
        project_id: scope.map(|s| s.project_id.clone()).unwrap_or_default(),
    }
}

#[derive(Clone)]
pub struct Block {
    db: BlockDbServiceClient<tonic::transport::Channel>,
    /// The `-db` request timeout the channel was dialled with (ADR-1019): the
    /// CEILING on every `-db` call. The effective bound is the smaller of this
    /// and what the caller's own deadline has left.
    ceiling: std::time::Duration,
}

impl Block {
    pub fn new(channel: tonic::transport::Channel, ceiling: std::time::Duration) -> Self {
        Self {
            db: BlockDbServiceClient::new(channel),
            ceiling,
        }
    }
}

impl Block {
    /// THE NAME CLAIM (The lock, 6; seeds OR4 (c); ADR-1618). A create of a
    /// USER block whose name a live SYSTEM row, the ORG row or a TEAM row of
    /// one of the caller's teams holds is `ALREADY_EXISTS` naming that row's
    /// URN, and no `CreateBlock` is sent. A name only a STARTER row holds is
    /// admitted: the create is an overlay.
    ///
    /// **ONE `ResolveBlocks`, CLASSIFIED BY `origin`.** The resolved set holds
    /// the winner of every name by ADR-1618's ladder, so the name's winner is
    /// governed exactly when its origin is SYSTEM or GOVERNED. A STARTER row
    /// sits at level SYSTEM too, which is why `level` is never read here.
    ///
    /// **WHAT THIS DOES NOT DECIDE IS LEFT TO THE STORE.** The caller's own
    /// USER row of the name, and a name two of the caller's teams define (the
    /// resolved set leaves it out and lists it as ambiguous, ADR-1691, with no
    /// URN), go on to `block-db`, whose create transaction refuses both with
    /// `ALREADY_EXISTS` naming a URN. So does a governed row that lands after
    /// this read.
    ///
    /// `Ok(None)` admits the create. `Ok(Some(refusal))` is the claim's
    /// ALREADY_EXISTS, returned as data so the caller can consult the key's
    /// ledger before it refuses (see `keyed::create`). `Err` is a failed read.
    async fn check_claim(
        &self,
        deadline: Deadline,
        scope: &Option<common::Scope>,
        name: &str,
    ) -> Result<Option<Status>, Status> {
        let resolved = deadline
            .call(
                self.ceiling,
                tonic::Request::new(db::ResolveBlocksRequest {
                    scope: scope.clone(),
                }),
                |r| {
                    let mut db = self.db.clone();
                    async move { db.resolve_blocks(r).await }
                },
            )
            .await
            .map_err(|e| passthrough(e, "create-claim"))?
            .into_inner();
        let Some(holder) = resolved.blocks.iter().find(|b| b.name == name) else {
            return Ok(None);
        };
        let governed = holder.origin == common::Origin::System as i32
            || holder.origin == common::Origin::Governed as i32;
        if !governed {
            return Ok(None);
        }
        let level = common::Level::try_from(holder.level)
            .map_or("governed", |l| l.as_str_name().trim_start_matches("LEVEL_"));
        let id = holder.meta.as_ref().map_or("", |m| m.id.as_str());
        Ok(Some(Status::already_exists(format!(
            "block {name:?} is held by the {level} block {id}; a USER block cannot overlay it \
             under the same name (ADR-1618), and nothing was written"
        ))))
    }
}

/// The estate reason token `block-db` puts on an owner-budget refusal
/// (ADR-1625, ADR-1689).
const BLOCK_BUDGET: &str = "BLOCK_BUDGET:";

/// A `-db` failure is passed through with its CODE intact but not its
/// message, as task's `passthrough` does: the code is the caller's contract,
/// and the store's words are not. The message is logged, under `db_message`.
///
/// TWO EXCEPTIONS keep the store's text:
///
/// - `ALREADY_EXISTS`, which names the URN that holds the name (D48's
///   deliberate exception; the plan's failure table promises it).
/// - `RESOURCE_EXHAUSTED` whose message starts `BLOCK_BUDGET:`. The token is
///   an estate reason token (ADR-1625), and the gateway passes it through
///   verbatim (B6), so it must reach the gateway whole.
fn passthrough(status: Status, op: &str) -> Status {
    tracing::warn!(
        op,
        code = ?status.code(),
        db_message = status.message(),
        "block-db returned an error"
    );
    match status.code() {
        tonic::Code::NotFound => Status::not_found("no such block in this scope"),
        tonic::Code::AlreadyExists => Status::already_exists(status.message().to_string()),
        tonic::Code::ResourceExhausted if status.message().starts_with(BLOCK_BUDGET) => {
            Status::resource_exhausted(status.message().to_string())
        }
        tonic::Code::ResourceExhausted => {
            Status::resource_exhausted("the block store refused the request for its size")
        }
        // As task's: the advice is conditional on what the caller can observe.
        tonic::Code::FailedPrecondition => Status::failed_precondition(
            "a version mismatch, or no such block in this scope. Re-read: if the version has \
             moved, retry with the new one. If the read returns the same version, or returns \
             nothing, retrying will fail identically.",
        ),
        tonic::Code::InvalidArgument => Status::invalid_argument(
            "the block store refused the request: an idempotency key reused for another \
             request or another write, a page token it did not issue, or a field outside its \
             bound",
        ),
        tonic::Code::Aborted => Status::aborted("the write raced another one — retry"),
        tonic::Code::Unavailable => {
            Status::unavailable("the block store could not be reached in time — retry")
        }
        // ADR-1019: the caller's own deadline ran out on the `-db` hop.
        tonic::Code::DeadlineExceeded => {
            Status::deadline_exceeded("the block store did not answer in time")
        }
        _ => Status::internal("the block store is unavailable"),
    }
}

/// A write the store refused, mapped as [`passthrough`] maps it, with one
/// exception: VERSION_MISMATCH (ADR-1042 rule 10, as task's
/// `version_refused`).
///
/// **THE TOKEN FOLLOWS THE STORE'S REFUSAL, NEVER PRECEDES IT.** It is added
/// only when the store refused with FAILED_PRECONDITION AND this service's own
/// read showed a version other than `expect_version`. A check ahead of the
/// store would refuse a same-key retry the store replays (D9). With no read to
/// compare (`read_version` is `None`), the refusal stays untokened.
fn version_refused(
    status: Status,
    op: &str,
    noun: &str,
    read_version: Option<u64>,
    expect_version: u64,
) -> Status {
    let mapped = passthrough(status, op);
    let Some(read_version) = read_version else {
        return mapped;
    };
    if mapped.code() != tonic::Code::FailedPrecondition || read_version == expect_version {
        return mapped;
    }
    Status::failed_precondition(format!(
        "VERSION_MISMATCH: the block was at version {read_version} when read, not the \
         expect_version {expect_version} this {noun} names; nothing was written. Re-read the \
         block and retry with the version you then see"
    ))
}
