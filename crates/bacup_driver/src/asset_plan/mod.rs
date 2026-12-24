//! The typed asset plan: which assets each asset stage converts, with what params, and which referenced assets it
//! skips. Built wave by wave from the record track's typed hand-offs.

pub mod node;
pub mod pair;
pub mod planner;
pub mod planner_late;
#[cfg(test)]
mod real_plan_dump;

pub use node::{NodeParams, PlanNode, plan_stages};
pub use pair::{AssetWavePlan, AssetWaveToggles, wave_plan_for};
pub use planner::{AssetPlanner, NoAssetPolicy, PlanInputs, PlanSkip, SkipReason, AssetPolicy, WaveRunIds};
