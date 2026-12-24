use conv_core::error::ConversionError;
use serde::{Deserialize, Serialize};

use crate::quest_runtime::*;

/// One merged source record's origin, written by `conversion_native::merge_sources`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LegacyRuntimeOriginRow {
    pub signature: String,
    pub merged_form_key: String,
    pub source_game: String,
    pub source_plugin: String,
    pub source_form_key: String,
    pub contributing_plugin: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_parent_form_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merged_parent_form_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub child_group_type: Option<i32>,
}

pub fn apply_fnv_start_routes(
    plans: &mut [QuestRuntimeComponentPlan],
) -> Result<(), ConversionError> {
    for plan in plans.iter_mut() {
        if matches!(plan.admission, QuestRuntimeAdmission::Supported) {
            super::start_route::apply_fnv_start_route_policy(
                plan,
                &super::start_route::FnvStartRouteEvidence::default(),
            )
            .map_err(|error| {
                format!(
                    "{} start-route policy rejected: {error:?}",
                    plan.component_id
                )
            })?;
        }
    }
    let issues = validate_component_plans(&plans);
    if issues.is_empty() {
        Ok(())
    } else {
        Err((format_plan_issues(&issues)).into())
    }
}

fn format_plan_issues(issues: &[PlanValidationIssue]) -> String {
    let details = issues
        .iter()
        .map(|issue| {
            format!(
                "{}:{:?}:{}",
                issue.component_id,
                issue.code,
                issue
                    .record
                    .as_ref()
                    .map(|record| format!("{}:{}", record.signature, record.form_key))
                    .unwrap_or_else(|| "none".to_owned())
            )
        })
        .collect::<Vec<_>>()
        .join(";");
    format!("fnv_component_invalid:{details}")
}
