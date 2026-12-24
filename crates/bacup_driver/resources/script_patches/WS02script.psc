Event OnQuestInit()
    If !IsStageDone(ObjectiveStage)
        SetStage(ObjectiveStage)
    EndIf
    InitializeCollectionTracking()
EndEvent

Form[] Function CollectionHolotapes()
    ; These are the seven TargetObject bindings on the quest's player alias.
    Form[] tapes = new Form[7]
    tapes[0] = Game.GetFormFromFile(0x003CDB18, "SeventySix.esm")
    tapes[1] = Game.GetFormFromFile(0x003CDB1D, "SeventySix.esm")
    tapes[2] = Game.GetFormFromFile(0x003CDB16, "SeventySix.esm")
    tapes[3] = Game.GetFormFromFile(0x003CDB1A, "SeventySix.esm")
    tapes[4] = Game.GetFormFromFile(0x003CDB23, "SeventySix.esm")
    tapes[5] = Game.GetFormFromFile(0x003CDB21, "SeventySix.esm")
    tapes[6] = Game.GetFormFromFile(0x003CDB25, "SeventySix.esm")
    Return tapes
EndFunction

Function InitializeCollectionTracking()
    If IsStageDone(AllStagesDone)
        Return
    EndIf
    Actor playerRef = MyPlayer.GetActorReference()
    If playerRef == None
        Return
    EndIf
    Form[] tapes = CollectionHolotapes()
    Int index = 0
    While index < tapes.Length
        If tapes[index] != None
            AddInventoryEventFilter(tapes[index])
        EndIf
        index += 1
    EndWhile
    RegisterForRemoteEvent(playerRef, "OnItemAdded")
    RegisterForRemoteEvent(playerRef, "OnItemRemoved")
    RegisterForRemoteEvent(playerRef, "OnPlayerLoadGame")
    RefreshCollection()
EndFunction

Int Function RecordHeldTape(Actor playerRef, Form tape, ActorValue collectedValue, Int collectedStage)
    If tape == None || collectedValue == None
        Return 0
    EndIf
    If playerRef.GetItemCount(tape) > 0
        playerRef.SetValue(collectedValue, 1.0)
        If !IsStageDone(collectedStage)
            SetStage(collectedStage)
        EndIf
        Return 1
    EndIf
    playerRef.SetValue(collectedValue, 0.0)
    Return 0
EndFunction

Function RefreshCollection()
    If IsStageDone(AllStagesDone)
        Return
    EndIf
    Actor playerRef = MyPlayer.GetActorReference()
    If playerRef == None
        Return
    EndIf
    Form[] tapes = CollectionHolotapes()
    Int collected = RecordHeldTape(playerRef, tapes[0], WS02Holotape01, BridgeClubStage)
    collected += RecordHeldTape(playerRef, tapes[1], WS02Holotape02, ChangesStage)
    collected += RecordHeldTape(playerRef, tapes[2], WS02Holotape03, GolfClubStage)
    collected += RecordHeldTape(playerRef, tapes[3], WS02Holotape04, GolfFeedbackStage)
    collected += RecordHeldTape(playerRef, tapes[4], WS02Holotape05, JoyceMeetingStage)
    collected += RecordHeldTape(playerRef, tapes[5], WS02Holotape06, JoyceMessageStage)
    collected += RecordHeldTape(playerRef, tapes[6], WS02Holotape07, JoyceToastStage)
    If IsStageDone(AllStagesDone)
        Return
    EndIf
    B21:QuestVariables variables = (Self as Quest) as B21:QuestVariables
    Bool countChanged = False
    If variables != None
        countChanged = variables.GetVariable("HolotapesNeeded") != tapes.Length || variables.GetVariable("HolotapesCollected") != collected
        variables.SetVariable("HolotapesNeeded", tapes.Length)
        variables.SetVariable("HolotapesCollected", collected)
    EndIf
    If !IsObjectiveDisplayed(100) || countChanged
        SetObjectiveDisplayed(100, True, countChanged)
    EndIf
    If collected == tapes.Length
        SetStage(AllStagesDone)
    EndIf
EndFunction

Event ObjectReference.OnItemAdded(ObjectReference akSender, Form akBaseItem, Int aiItemCount, ObjectReference akItemReference, ObjectReference akSourceContainer)
    RefreshCollection()
EndEvent

Event ObjectReference.OnItemRemoved(ObjectReference akSender, Form akBaseItem, Int aiItemCount, ObjectReference akItemReference, ObjectReference akDestContainer)
    RefreshCollection()
EndEvent

Event Actor.OnPlayerLoadGame(Actor akSender)
    InitializeCollectionTracking()
EndEvent

Event OnQuestShutdown()
    UnregisterForAllRemoteEvents()
    RemoveAllInventoryEventFilters()
EndEvent
