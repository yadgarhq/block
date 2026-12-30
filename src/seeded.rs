//! Seeded rows are read-only (ADR-1706 SQ2, ADR-1625; seeds plan, The lock).
//!
//! A runtime write makes USER rows only (ADR-1688). A row of any other origin
//! is written by the seeder, so a live edit or removal of it is refused with
//! FAILED_PRECONDITION and the estate reason token `SEEDED_READ_ONLY`, before
//! any `UpdateBlock` or `DeleteBlock` is sent, with one sentence per origin
//! (The lock, 3).
//!
//! **CLASSIFIED BY `origin`, NEVER BY `level`.** A SYSTEM row and a STARTER
//! row both sit at level SYSTEM (ADR-1618, ADR-1623), and only the origin
//! tells the caller which sentence applies: a system row is final, a starter
//! row can be overlaid.
//!
//! **THE REFUSAL REVEALS NOTHING A READ DOES NOT.** The check runs on the row
//! the edit's or the remove's own `GetBlock` returned, and `GetBlock` reaches
//! only rows the caller can read.
//!
//! **AN UNSET OR UNKNOWN ORIGIN IS NOT SENT ON.** `block-db` stores an origin
//! on every row and never answers ORIGIN_UNSPECIFIED, so a row without one is
//! no proof of a USER row: a store that drops the field is a contract break,
//! answered INTERNAL, and nothing is written.

use tonic::Status;

use crate::pb::yadgar::block::v1::Block;
use crate::pb::yadgar::common::v1::Origin;

/// Refuse a live `op` ("edit" or "removal") of `row` unless it is a USER row.
pub fn check(row: &Block, op: &str) -> Result<(), Status> {
    let urn = row.meta.as_ref().map_or("", |m| m.id.as_str());
    let sentence = match Origin::try_from(row.origin) {
        Ok(Origin::User) => return Ok(()),
        Ok(Origin::System) => format!(
            "SEEDED_READ_ONLY: {urn} is system content; copy it under a new name to change it"
        ),
        Ok(Origin::Governed) => format!(
            "SEEDED_READ_ONLY: {urn} is governed content; change it by a pull request to the \
             organisation's Argo CD repository"
        ),
        Ok(Origin::Starter) => format!(
            "SEEDED_READ_ONLY: {urn} is starter content; create your own item named {} to \
             overlay it, or copy it under a new name",
            row.name
        ),
        Ok(Origin::Unspecified) | Err(_) => {
            tracing::error!(
                op,
                origin = row.origin,
                id = urn,
                "block-db answered a row with no known origin"
            );
            return Err(Status::internal(format!(
                "the block store answered {urn} with origin {}, which is not one it stores; a \
                 live {op} changes USER rows only, and nothing was written",
                row.origin
            )));
        }
    };
    Err(Status::failed_precondition(sentence))
}
