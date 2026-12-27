//! The request checks this service makes before any upstream call (plan,
//! "Fields and bounds", "Failure semantics"). Every refusal here is
//! `INVALID_ARGUMENT` and costs no store call. `block-db` holds the same
//! bounds as a backstop.

use tonic::Status;

use crate::pb::yadgar::common::v1::Idempotency;

/// The longest name, in bytes: `^[a-z][a-z0-9_-]{0,63}$` (ADR-1640).
pub const NAME_MAX: usize = 64; // ADR-0569-EXCEPTION(CB): contract bound, the plan's "Fields and bounds".
/// The largest `byte_cap`, and so the largest content, in bytes (ADR-1689).
pub const BYTE_CAP_MAX: u32 = 8_192; // ADR-0569-EXCEPTION(CB): contract bound, ADR-1689.
/// The cap a create of `byte_cap` 0 gets (ADR-1689). Used here only to hold
/// the content to it; the zero itself is sent on, and `block-db` applies it.
pub const BYTE_CAP_DEFAULT: u32 = 2_048; // ADR-0569-EXCEPTION(CB): contract bound, ADR-1689.
/// The longest idempotency key, in characters: `block-db`'s column.
pub const KEY_MAX: usize = 255; // ADR-0569-EXCEPTION(CB): the B2 column width.

/// The paths an edit may write.
pub const EDIT_PATHS: [&str; 2] = ["byte_cap", "content"];

fn invalid(what: String) -> Status {
    Status::invalid_argument(what)
}

/// Every write carries a key of 1 to 255 characters: `block` refuses an empty
/// key, which `block-db` would accept and record no claim for.
pub fn check_key(idempotency: &Option<Idempotency>) -> Result<(), Status> {
    let key = idempotency.as_ref().map_or("", |i| i.key.as_str());
    let chars = key.chars().count();
    if chars == 0 {
        return Err(invalid(
            "idempotency.key is required on every write; it takes 1 to 255 characters".into(),
        ));
    }
    if chars > KEY_MAX {
        return Err(invalid(format!(
            "the idempotency key holds {chars} characters; it takes at most {KEY_MAX}"
        )));
    }
    Ok(())
}

/// `^[a-z][a-z0-9_-]{0,63}$` (ADR-1640).
pub fn valid_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= NAME_MAX
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

/// Refuse a name that breaks the rule.
pub fn check_name(name: &str) -> Result<(), Status> {
    if valid_name(name) {
        return Ok(());
    }
    Err(invalid(format!(
        "name {name:?} must match ^[a-z][a-z0-9_-]{{0,63}}$"
    )))
}

/// A cap a write names: 1 to 8,192. A create may also send 0, for the
/// default; `allow_zero` says whether this write may.
pub fn check_byte_cap(byte_cap: u32, allow_zero: bool) -> Result<(), Status> {
    if (byte_cap == 0 && allow_zero) || (1..=BYTE_CAP_MAX).contains(&byte_cap) {
        return Ok(());
    }
    Err(invalid(format!(
        "byte_cap {byte_cap} is outside 1 to {BYTE_CAP_MAX}"
    )))
}

/// The cap a create's content is held to: its `byte_cap`, or the default for 0.
pub fn create_cap(byte_cap: u32) -> u32 {
    if byte_cap == 0 {
        BYTE_CAP_DEFAULT
    } else {
        byte_cap
    }
}

/// 0 to `cap` UTF-8 bytes. Content is never truncated.
pub fn check_content(content: &str, cap: u32) -> Result<(), Status> {
    let bytes = content.len();
    if bytes > cap as usize {
        return Err(invalid(format!(
            "content holds {bytes} bytes; the block's byte_cap is {cap}"
        )));
    }
    Ok(())
}

/// The id of a write to an existing block.
pub fn check_id(id: &str) -> Result<(), Status> {
    if id.is_empty() {
        return Err(invalid("an id is required".into()));
    }
    Ok(())
}

/// An edit's mask: at least one path, each one of [`EDIT_PATHS`]. Returns the
/// paths sorted and deduplicated, as the fingerprint encodes them.
pub fn edit_paths(mask: Option<&prost_types::FieldMask>) -> Result<Vec<String>, Status> {
    let mut paths: Vec<String> = mask.map(|m| m.paths.clone()).unwrap_or_default();
    if paths.is_empty() {
        return Err(invalid(
            "the mask is empty; name content, byte_cap or both".into(),
        ));
    }
    if let Some(other) = paths.iter().find(|p| !EDIT_PATHS.contains(&p.as_str())) {
        return Err(invalid(format!(
            "the mask names {other:?}; an edit writes only content and byte_cap"
        )));
    }
    paths.sort();
    paths.dedup();
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_rule() {
        for ok in ["a", "capture-routing", "a_b-c9", &"a".repeat(64)] {
            assert!(valid_name(ok), "{ok:?}");
        }
        for bad in [
            "",
            "-a",
            "_a",
            "9a",
            "Bad",
            "a b",
            "é",
            "a.b",
            &"a".repeat(65),
        ] {
            assert!(!valid_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn the_cap_takes_1_to_8192_and_zero_only_on_create() {
        assert!(check_byte_cap(0, true).is_ok());
        assert!(check_byte_cap(0, false).is_err());
        assert!(check_byte_cap(1, false).is_ok());
        assert!(check_byte_cap(8_192, false).is_ok());
        assert!(check_byte_cap(8_193, true).is_err());
        assert_eq!(create_cap(0), 2_048);
        assert_eq!(create_cap(16), 16);
    }

    #[test]
    fn content_counts_bytes_and_may_be_empty() {
        assert!(check_content("", 1).is_ok());
        assert!(check_content(&"é".repeat(1_024), 2_048).is_ok());
        assert!(check_content(&"é".repeat(1_025), 2_048).is_err());
    }

    #[test]
    fn the_key_takes_1_to_255_characters() {
        let key = |k: &str| Some(Idempotency { key: k.into() });
        assert!(check_key(&None).is_err());
        assert!(check_key(&key("")).is_err());
        assert!(check_key(&key(&"é".repeat(255))).is_ok());
        assert!(check_key(&key(&"k".repeat(256))).is_err());
    }
}
