//! The source-rig code lives in `conv_rigs`; this module keeps the `source_rig` path and makes the run's
//! `PluginSession` the target creature record batches are committed to.

pub use conv_rigs::*;

use rustc_hash::FxHashMap;

use conv_legacy_model::ids::{FormKey, SigCode};
use conv_legacy_model::record::Record;
use conv_legacy_model::schema::AuthoringSchema;
use crate::session::{PluginSession, SessionError};
use conv_legacy_model::sym::StringInterner;
use crate::target_write::{PreparedRecordBatch, prepare_record_batch_in_slot};

impl CreatureRecordTarget for PluginSession<'_> {
    type PreparedBatch = PreparedRecordBatch;
    type Error = SessionError;

    fn target_masters(&self) -> &[String] {
        PluginSession::target_masters(self)
    }

    fn target_plugin_name(&self) -> &str {
        &self.target_slot().parsed.plugin_name
    }

    fn own_record_signatures(&mut self) -> Result<FxHashMap<u32, SigCode>, SessionError> {
        let target_id = self.target_id();
        self.own_record_signatures_in_handle(target_id)
    }

    fn decode_own_record(
        &mut self,
        form_key: &FormKey,
        schema: &AuthoringSchema,
        interner: &StringInterner,
    ) -> Result<Record, SessionError> {
        let target_id = self.target_id();
        self.record_decoded_in_handle(target_id, form_key, schema, interner)
    }

    fn prepare_record_batch(
        &self,
        records: Vec<Record>,
        schema: &AuthoringSchema,
        interner: &StringInterner,
    ) -> Result<PreparedRecordBatch, PrepareRecordBatchFailure> {
        prepare_record_batch_in_slot(self.target_slot(), records, schema, interner).map_err(|error| {
            PrepareRecordBatchFailure {
                record_index: error.record_index,
                message: error.source.to_string(),
            }
        })
    }

    fn prepared_record_count(batch: &PreparedRecordBatch) -> usize {
        batch.len()
    }

    fn commit_prepared_record_batch(&mut self, batch: PreparedRecordBatch) -> usize {
        PluginSession::commit_prepared_record_batch(self, batch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use conv_rigs::test_support::*;

    // These exercise conv_rigs together with the creature corpus, Skyrim runtime or PluginSession, so they cannot run inside conv_rigs.
    mod bow_stagger_commit_tests;
    mod template_tests;
}
