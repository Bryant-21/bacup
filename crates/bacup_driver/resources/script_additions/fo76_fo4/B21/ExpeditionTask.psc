Scriptname B21:ExpeditionTask Extends Quest
{Ties one expedition task to its mission: what it gets from the mission and which mission stages it sets.}

Quest Property Mission Auto Const
Int[] Property TaskStages Auto Const
Int[] Property MissionStages Auto Const
{The mission stage for the task stage at the same place in TaskStages.}
Int Property MissionDoneStage = -1 Auto Const
Int[] Property TaskAliases Auto Const
Int[] Property MissionAliases Auto Const
{The mission collection for the task collection at the same place in TaskAliases.}

Event OnQuestInit()
    SetActive()
    Int pair = 0
    While TaskAliases != None && pair < TaskAliases.Length
        RefCollectionAlias own = GetAlias(TaskAliases[pair]) as RefCollectionAlias
        RefCollectionAlias given = Mission.GetAlias(MissionAliases[pair]) as RefCollectionAlias
        If own != None && given != None
            own.AddRefCollection(given)
        EndIf
        pair += 1
    EndWhile
EndEvent

Event OnStageSet(Int auiStageID, Int auiItemID)
    Int link = 0
    While TaskStages != None && link < TaskStages.Length
        If TaskStages[link] == auiStageID
            SetMissionStage(MissionStages[link])
        EndIf
        link += 1
    EndWhile
    If auiStageID == 9000
        SetMissionStage(MissionDoneStage)
    EndIf
EndEvent

Function SetMissionStage(Int aiStage)
    If aiStage >= 0 && Mission.IsRunning() && !Mission.IsStageDone(aiStage)
        Mission.SetStage(aiStage)
    EndIf
EndFunction
