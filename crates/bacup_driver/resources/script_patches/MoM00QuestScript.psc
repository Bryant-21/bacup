Event OnStageSet(Int auiStageID, Int auiItemID)
    If !IsRunning() || IsCompleted()
        Return
    EndIf
    ReconcileParlorTrigger()
    If auiStageID == CONST_MoM00_FoundBody
        If lock_MoM00 || MoM00Corpse == None || MoM00Holotape == None || MoM00WornVeil == None
            Return
        EndIf
        ObjectReference corpse = MoM00Corpse.GetReference()
        If corpse == None
            Return
        EndIf

        lock_MoM00 = True
        Actor player = Game.GetPlayer()
        ObjectReference damagedHolotape = MoM00Holotape.GetReference()
        If damagedHolotape != None && damagedHolotape.GetContainer() != corpse && damagedHolotape.GetContainer() != player
            corpse.AddItem(damagedHolotape, 1, True)
        EndIf

        ObjectReference wornVeil = MoM00WornVeil.GetReference()
        If wornVeil == None && !IsStageDone(CONST_MoM00_TookVeil)
            MoMMasterQuestScript master = MoMMaster as MoMMasterQuestScript
            If master != None
                MoMItemManagerQuestScript manager = master.MoMItemManager as MoMItemManagerQuestScript
                If manager != None && manager.MoM_ClothesMistressOfMysteryWornVeil != None
                    wornVeil = corpse.PlaceAtMe(manager.MoM_ClothesMistressOfMysteryWornVeil, 1, True, False, False)
                    If wornVeil != None
                        MoM00WornVeil.ForceRefTo(wornVeil)
                    EndIf
                EndIf
            EndIf
        EndIf
        If wornVeil != None && wornVeil.GetContainer() != corpse && wornVeil.GetContainer() != player
            corpse.AddItem(wornVeil, 1, True)
        EndIf

        WatchCorpseItem(damagedHolotape)
        WatchCorpseItem(wornVeil)
        lock_MoM00 = False
    ElseIf auiStageID == CONST_MoM00_FinishedListeningToTheHolotape || auiStageID == CONST_MoM00_ListenToTheHolotape
        ; Playback can arrive before both pickup events.
        If !IsStageDone(CONST_MoM00_ListenToTheHolotape) || !IsStageDone(CONST_MoM00_FinishedListeningToTheHolotape)
            Return
        EndIf
        MoMMasterQuestScript masterScript = MoMMaster as MoMMasterQuestScript
        If masterScript != None && !IsStageDone(CONST_CHECKPOINT_MoM00_SearchRiversideManor) && !IsStageDone(masterScript.CONST_MoM00_ReadStudyTerminal)
            SetStage(CONST_CHECKPOINT_MoM00_SearchRiversideManor)
        EndIf
    EndIf
EndEvent

Event OnQuestInit()
    ReconcileParlorTrigger()
EndEvent

Event Actor.OnPlayerLoadGame(Actor akSender)
    If akSender == Game.GetPlayer()
        ReconcileParlorTrigger()
        If IsRunning() && IsStageDone(CONST_MoM00_FoundBody) && !IsStageDone(CONST_MoM00_ListenToTheHolotape)
            WatchCorpseItem(MoM00Holotape.GetReference())
            WatchCorpseItem(MoM00WornVeil.GetReference())
            If IsStageDone(CONST_MoM00_TookHolotape) && IsStageDone(CONST_MoM00_TookVeil) && !IsStageDone(CONST_MoM00_ListenToTheHolotape)
                SetStage(CONST_MoM00_ListenToTheHolotape)
            EndIf
        EndIf
    EndIf
EndEvent

Event OnQuestShutdown()
    ClearParlorTriggerRegistrations()
EndEvent

Function ClearParlorTriggerRegistrations()
    Actor player = Game.GetPlayer()
    If player != None
        UnregisterForRemoteEvent(player, "OnPlayerLoadGame")
        If MoM00ParlorTriggerValue != None
            player.SetValue(MoM00ParlorTriggerValue, 0.0)
        EndIf
    EndIf
    If MoM00FrontParlorTrigger != None
        ObjectReference trigger = MoM00FrontParlorTrigger.GetReference()
        If trigger != None
            UnregisterForRemoteEvent(trigger, "OnTriggerEnter")
            UnregisterForRemoteEvent(trigger, "OnTriggerLeave")
            UnregisterForRemoteEvent(trigger, "OnLoad")
        EndIf
    EndIf
EndFunction

Function ReconcileParlorTrigger()
    If !IsRunning() || IsCompleted() || MoM00FrontParlorTrigger == None || MoM00ParlorTriggerValue == None
        Return
    EndIf
    Actor player = Game.GetPlayer()
    ObjectReference trigger = MoM00FrontParlorTrigger.GetReference()
    If player == None || trigger == None
        Return
    EndIf
    RegisterForRemoteEvent(player, "OnPlayerLoadGame")
    RegisterForRemoteEvent(trigger, "OnTriggerEnter")
    RegisterForRemoteEvent(trigger, "OnTriggerLeave")
    RegisterForRemoteEvent(trigger, "OnLoad")
    If trigger.GetTriggerObjectCount() > 0
        player.SetValue(MoM00ParlorTriggerValue, 1.0)
    Else
        player.SetValue(MoM00ParlorTriggerValue, 0.0)
    EndIf
EndFunction

Event ObjectReference.OnLoad(ObjectReference akSender)
    If MoM00FrontParlorTrigger != None && akSender == MoM00FrontParlorTrigger.GetReference()
        ReconcileParlorTrigger()
    EndIf
EndEvent

Event ObjectReference.OnTriggerEnter(ObjectReference akSender, ObjectReference akActionRef)
    If IsRunning() && !IsCompleted() && MoM00FrontParlorTrigger != None && MoM00ParlorTriggerValue != None && akActionRef == Game.GetPlayer() && akSender == MoM00FrontParlorTrigger.GetReference()
        Game.GetPlayer().SetValue(MoM00ParlorTriggerValue, 1.0)
    EndIf
EndEvent

Event ObjectReference.OnTriggerLeave(ObjectReference akSender, ObjectReference akActionRef)
    If IsRunning() && !IsCompleted() && MoM00FrontParlorTrigger != None && MoM00ParlorTriggerValue != None && akActionRef == Game.GetPlayer() && akSender == MoM00FrontParlorTrigger.GetReference()
        Game.GetPlayer().SetValue(MoM00ParlorTriggerValue, 0.0)
    EndIf
EndEvent

Function WatchCorpseItem(ObjectReference akItem)
    If akItem == None
        Return
    EndIf
    If akItem.GetContainer() == Game.GetPlayer()
        RecordCorpseItemTaken(akItem)
    Else
        RegisterForRemoteEvent(akItem, "OnContainerChanged")
    EndIf
EndFunction

Event ObjectReference.OnContainerChanged(ObjectReference akSender, ObjectReference akNewContainer, ObjectReference akOldContainer)
    If akNewContainer == None || akNewContainer != Game.GetPlayer()
        Return
    EndIf
    UnregisterForRemoteEvent(akSender, "OnContainerChanged")
    RecordCorpseItemTaken(akSender)
EndEvent

Function RecordCorpseItemTaken(ObjectReference akItem)
    Int stage = -1
    If akItem == MoM00Holotape.GetReference()
        stage = CONST_MoM00_TookHolotape
    ElseIf akItem == MoM00WornVeil.GetReference()
        stage = CONST_MoM00_TookVeil
    EndIf
    If stage >= 0 && IsRunning() && !IsStageDone(stage)
        SetStage(stage)
    EndIf
EndFunction
