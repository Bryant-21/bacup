Event OnActivate(ObjectReference akActionRef)
    If akActionRef != Game.GetPlayer()
        Return
    EndIf
    Actor playerRef = Game.GetPlayer()
    If EN01_MQ_Bunker.IsStageDone(40) || playerRef.GetValue(EN01_PlayerTriggeredBypassValue) >= iBypassValue as Float
        OpenBunkerDoor()
        Return
    EndIf
    ; Keep the pad usable if Pip-Boy playback did not send an equip event.
    Holotape bypassTape = Game.GetFormFromFile(0x001A65C7, "SeventySix.esm") as Holotape
    If EN01_MQ_Bunker.IsStageDone(30) && bypassTape != None && playerRef.GetItemCount(bypassTape) > 0
        EN01_MQ_Bunker.SetStage(40)
        Return
    EndIf
    If !EN01_MQ_Bunker.IsRunning() && !EN01_MQ_Bunker.IsCompleted()
        StartBunkerQuest(playerRef)
    EndIf
    If EN01_MQ_Bunker.IsRunning() && !EN01_MQ_Bunker.IsStageDone(5)
        EN01_MQ_Bunker.SetStage(5)
    EndIf
    If !bTriggerDialogue
        bTriggerDialogue = True
        ObjectReference voiceRef = GenericMachineVoice.GetRef()
        If voiceRef != None
            voiceRef.Say(EN01_BunkerAccessDenied, akTarget = playerRef)
        EndIf
        StartTimer(iTimerLength as Float, iTimerID)
    EndIf
EndEvent

Event OnTimer(Int aiTimerID)
    If aiTimerID == iTimerID
        bTriggerDialogue = False
    EndIf
EndEvent

; EN01_MQ_Bunker is event-scoped, so SetStage cannot start it; FO76 let the pad start the quest (wiki "Given by").
Function StartBunkerQuest(Actor playerRef)
    Keyword startKeyword = Game.GetFormFromFile(0x001906D9, "SeventySix.esm") as Keyword
    If startKeyword != None
        startKeyword.SendStoryEventAndWait(None, playerRef, playerRef)
    EndIf
EndFunction

Function OpenBunkerDoor()
    ObjectReference doorRef = InvisibleBunkerDoor
    If doorRef == None
        doorRef = Game.GetFormFromFile(0x001AE92D, "SeventySix.esm") as ObjectReference
    EndIf
    If doorRef != None
        doorRef.Lock(False)
        doorRef.SetOpen(True)
        doorRef.Activate(Game.GetPlayer())
    EndIf
EndFunction
