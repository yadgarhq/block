//! Seeded rows are read-only (ADR-1706 SQ2, ADR-1625; plan, B5 "Behaviour").
//!
//! A runtime write makes USER rows only (ADR-1688). A row at any other level
//! is written by the seeder, so a live edit or removal of it is refused with
//! FAILED_PRECONDITION and the estate reason token `SEEDED_READ_ONLY`, before
//! any `UpdateBlock` or `DeleteBlock` is sent.
//!
//! **THE REFUSAL REVEALS NOTHING A READ DOES NOT.** The check runs on the row
//! the edit's or the remove's own `GetBlock` returned, and `GetBlock` reaches
//! only rows the caller can read.
//!
//! **AN UNSET OR UNKNOWN LEVEL IS REFUSED TOO.** The plan's test is "the level
//! is not USER". `block-db` never stores LEVEL_UNSPECIFIED, so a row that
//! carries it is not proof of a USER row, and a write to it is not sent.

use tonic::Status;

use crate::pb::yadgar::common::v1::Level;

/// Refuse a live `op` ("edit" or "removal") of a row at `level` unless the row
/// is a USER row.
pub fn check(level: i32, op: &str) -> Result<(), Status> {
    if level == Level::User as i32 {
        return Ok(());
    }
    let name = Level::try_from(level).map_or_else(
        |_| format!("level {level}"),
        |l| l.as_str_name().to_string(),
    );
    Err(Status::failed_precondition(format!(
        "SEEDED_READ_ONLY: the block is a {name} row, which the seeder writes; a live {op} \
         changes USER rows only, and nothing was written"
    )))
}
