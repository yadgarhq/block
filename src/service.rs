//! `BlockService`. Business rules here; storage over the `-db` API, never
//! directly (D4).
//!
//! The files split as agent-prompt's do: the five trait methods are in
//! `handlers`; the keyed writes (edit and remove, ADR-1051) are in `keyed`;
//! the request checks are in `bounds`; everything they call is here. The
//! `SEEDED_READ_ONLY` check is `crate::seeded`.

use tonic::Status;

use crate::pb::yadgar::block::v1::block_db_service_client::BlockDbServiceClient;
use crate::pb::yadgar::common::v1 as common;

mod bounds;
mod handlers;
mod keyed;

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
