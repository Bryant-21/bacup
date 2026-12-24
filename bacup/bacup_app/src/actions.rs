use bacup_driver::model::user_mod::UserModSource;
use bacup_driver::{PairId, ResumePhase, RunMode, RunRequest};

use crate::app::{Modal, Route};
use crate::project::ProjectId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    TalesCatalogs,
    TextureUpgrader,
    LoadOrderLod,
}

#[derive(Clone, Debug)]
pub enum Action {
    OpenModal(Modal),
    CloseModal,
    SetRoute(Route),
    SwitchProject(ProjectId),
    /// `ResumePhase` sizes the progress budget; `Prepare` for a run from the start.
    StartRun(ProjectId, Box<RunRequest>, ResumePhase),
    /// A run whose request is `PanelSettings::build_request(mode)` (Undeploy).
    StartMode(ProjectId, RunMode),
    /// "Convert your own": a Full run per plugin (with its output name), in order, through that game's pair.
    StartUserMods(ProjectId, PairId, Vec<(UserModSource, String)>),
    Cancel,
    OpenTool(Tool),
    Relaunch,
    Quit,
}

#[derive(Debug, Default)]
pub struct ActionQueue(Vec<Action>);

impl ActionQueue {
    pub fn push(&mut self, action: Action) {
        self.0.push(action);
    }

    pub fn drain(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.0)
    }
}
