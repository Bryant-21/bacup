; @drop-member Quest.OnStageSet

Event OnAliasInit()
    Quest owner = GetOwningQuest()
    If !owner.IsStageDone(1000)
        owner.SetObjectiveDisplayed(ObjectiveToSet, True)
    EndIf
EndEvent
