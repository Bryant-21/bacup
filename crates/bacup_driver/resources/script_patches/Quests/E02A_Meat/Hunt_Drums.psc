Event OnActivate(ObjectReference akActionRef)
    Quest hunt = GetOwningQuest()
    If akActionRef != Game.GetPlayer() || !hunt || !hunt.IsRunning() || !hunt.IsObjectiveDisplayed(5)
        Return
    EndIf
    If !hunt.IsStageDone(Stage_to_Set) && !hunt.IsStageDone(9999)
        hunt.SetStage(Stage_to_Set)
    EndIf
EndEvent
