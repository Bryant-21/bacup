Event OnQuestInit()
    Actor playerRef = Game.GetPlayer()
    If playerRef != None
        RegisterForRemoteEvent(playerRef, "OnLocationChange")
        RegisterForRemoteEvent(playerRef, "OnPlayerLoadGame")
        CheckPlayerInstanceLocation(playerRef.GetCurrentLocation())
    EndIf
EndEvent

Event OnQuestShutdown()
    Actor playerRef = Game.GetPlayer()
    If playerRef != None
        UnregisterForRemoteEvent(playerRef, "OnLocationChange")
        UnregisterForRemoteEvent(playerRef, "OnPlayerLoadGame")
    EndIf
EndEvent

Event Actor.OnLocationChange(Actor akSender, Location akOldLoc, Location akNewLoc)
    If akSender == Game.GetPlayer()
        CheckPlayerInstanceLocation(akNewLoc)
    EndIf
EndEvent

Event Actor.OnPlayerLoadGame(Actor akSender)
    If akSender == Game.GetPlayer()
        B21:QuestObjects.Refresh(Self)
        CheckPlayerInstanceLocation(akSender.GetCurrentLocation())
    EndIf
EndEvent

Event OnStageSet(Int auiStageID, Int auiItemID)
    Actor playerRef = Game.GetPlayer()
    If playerRef != None
        CheckPlayerInstanceLocation(playerRef.GetCurrentLocation())
    EndIf
EndEvent

Function CheckPlayerInstanceLocation(Location playerLocation)
    If playerLocation == None
        Return
    EndIf

    Int index = 0
    While InstancedLocationData && index < InstancedLocationData.Length
        LocationDatum locationData = InstancedLocationData[index]
        If locationData.TargetLocation == playerLocation && locationData.StageToSet >= 0 && !IsStageDone(locationData.StageToSet)
            ; FO76 contract: ShutdownStage means "once this stage is set, ignore this location".
            ; Comparing against GetStage() blocked COMP_Quest_Intro_Full_Astronaut forever (ShutdownStage 0).
            If (locationData.PreReqStage < 0 || IsStageDone(locationData.PreReqStage)) && (locationData.ShutdownStage < 0 || !IsStageDone(locationData.ShutdownStage))
                SetStage(locationData.StageToSet)
            EndIf
        EndIf
        index += 1
    EndWhile
EndFunction
