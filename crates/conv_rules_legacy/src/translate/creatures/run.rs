//! The run state the live creature cluster reads: the ancillary `NPC_` and Actor Action reservations, in the record model
//! `conv_rigs` takes.

use conv_core::error::ConversionError;
use conv_legacy_model::ids::FormKey;
use conv_legacy_model::sym::StringInterner;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CreatureAncillaryNpcReservation {
    pub source: FormKey,
    pub target: FormKey,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CreatureActorActionReservationRequest {
    pub family_id: String,
    pub requirement: conv_rigs::ActorActionRequirement,
    pub editor_id: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CreatureActorActionReservationReceipt {
    pub family_id: String,
    pub requirement: conv_rigs::ActorActionRequirement,
    pub editor_id: String,
    pub target: FormKey,
}

impl CreatureActorActionReservationReceipt {
    pub fn record_plan(&self, interner: &StringInterner) -> Result<conv_rigs::CreatureActorActionRecordPlan, ConversionError> {
        let plugin = interner.resolve(self.target.plugin).ok_or_else(|| ConversionError::InvalidData(format!("Actor Action reservation {:06X} has an unresolved target plugin", self.target.local)))?;
        Ok(conv_rigs::CreatureActorActionRecordPlan {
            requirement: self.requirement.clone(),
            form_key: conv_rigs::TargetFormKey::new(self.target.local, plugin),
            editor_id: self.editor_id.clone(),
            weapon_condition: None,
            weapon_exclusions: Vec::new(),
            graph_condition: None,
        })
    }
}
