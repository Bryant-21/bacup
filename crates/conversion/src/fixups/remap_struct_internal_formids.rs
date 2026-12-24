//! Shared constants of the struct-internal FormID remap (the remap is the `conv_rules_fo76` `sweep@12` rule).

/// FO4 record form version. Every output record is FV 131, so struct layouts and the divergence guard resolve at 131 and skip wbFromVersion-gated
/// fields (RACE.DATA is 200B, not 216B). A source with FV 143 or later would need `ParsedRecord.form_version`.
pub use conv_legacy_model::schema::FO4_TARGET_FORM_VERSION;
