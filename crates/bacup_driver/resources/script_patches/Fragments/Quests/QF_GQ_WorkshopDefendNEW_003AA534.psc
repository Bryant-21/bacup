; Objectives 100 (workshop) and 150 (camp) are alternative targets of the same attack, not a sequence.
Event OnQuestInit()
    ObjectReference workshopRef = Alias_Workshop.GetReference()
    If workshopRef == None
        Return
    EndIf
    RegisterForRemoteEvent(Game.GetPlayer(), "OnLocationChange")
    If workshopRef.HasKeyword(CampWorkshopKeyword)
        SetStage(150)
    Else
        SetStage(100)
    EndIf
EndEvent

Event Actor.OnLocationChange(Actor akSender, Location akOldLoc, Location akNewLoc)
    If IsRunning() && akSender == Game.GetPlayer() && akNewLoc != None && akNewLoc == Alias_WorkshopLocation.GetLocation()
        SetStage(200)
    EndIf
EndEvent

Event OnQuestShutdown()
    UnregisterForAllRemoteEvents()
EndEvent

Function Fragment_Stage_0100_Item_00()
    SetObjectiveDisplayed(100, True)
EndFunction

Function Fragment_Stage_0150_Item_00()
    SetObjectiveDisplayed(150, True)
EndFunction

Function Fragment_Stage_0200_Item_00()
    CompleteAllObjectives()
    Stop()
EndFunction

Function Fragment_Stage_1000_Item_00()
    If !IsStageDone(200)
        Stop()
    EndIf
EndFunction
