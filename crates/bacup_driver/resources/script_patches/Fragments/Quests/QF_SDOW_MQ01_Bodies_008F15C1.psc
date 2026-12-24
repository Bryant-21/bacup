Function Fragment_Stage_0050_Item_00()
    Actor playerRef = Game.GetPlayer()
    SetObjectiveDisplayed(10)
    If playerRef.GetValue(ListenedToBroadcast) > 0.0
        SetStage(100)
    ElseIf Radio != None
        Radio.SendStoryEvent(None, playerRef, playerRef)
    EndIf
EndFunction

Function Fragment_Stage_0100_Item_00()
    SetObjectiveCompleted(10)
    SetObjectiveDisplayed(20)
    SetObjectiveDisplayed(40)
    Actor playerRef = Game.GetPlayer()
    If playerRef.GetValue(DebunkerTuned) > 0.0
        SetStage(150)
    Else
        SetObjectiveDisplayed(45)
    EndIf
    If StartDebunkerRadio != None
        StartDebunkerRadio.SendStoryEvent(None, playerRef, playerRef)
    EndIf
    DefaultCollectableQuestScript collection = (Self as Quest) as DefaultCollectableQuestScript
    If collection != None
        AddInventoryEventFilter(collection.MiscItemToBeCollected)
        RegisterForRemoteEvent(playerRef, "OnItemAdded")
        RegisterForRemoteEvent(playerRef, "OnPlayerLoadGame")
        collection.ReconcileCollectableProgress()
    EndIf
EndFunction

Event ObjectReference.OnItemAdded(ObjectReference akSender, Form akBaseItem, Int aiItemCount, ObjectReference akItemReference, ObjectReference akSourceContainer)
    StartTimer(1.0, 1)
EndEvent

Event Actor.OnPlayerLoadGame(Actor akSender)
    StartTimer(1.0, 1)
EndEvent

Event OnTimer(Int aiTimerID)
    If aiTimerID != 1 || !IsRunning() || !IsStageDone(100) || IsStageDone(1100)
        Return
    EndIf
    ; A transfer may have interrupted the hand-in after its collection stage latched.
    If IsStageDone(200) && !IsStageDone(300)
        Fragment_Stage_0200_Item_00()
    ElseIf IsStageDone(400) && !IsStageDone(500)
        Fragment_Stage_0400_Item_00()
    ElseIf IsStageDone(600) && !IsStageDone(700)
        Fragment_Stage_0600_Item_00()
    ElseIf IsStageDone(800) && !IsStageDone(900)
        Fragment_Stage_0800_Item_00()
    ElseIf IsStageDone(1000)
        Fragment_Stage_1000_Item_00()
    EndIf
EndEvent

Event OnQuestShutdown()
    CancelTimer(1)
    UnregisterForAllRemoteEvents()
    RemoveAllInventoryEventFilters()
EndEvent

Function Fragment_Stage_0150_Item_00()
    SetObjectiveCompleted(45)
EndFunction

Function GiveClipping(Int aiFormID)
    DefaultCollectableQuestScript collection = (Self as Quest) as DefaultCollectableQuestScript
    Form clipping = Game.GetFormFromFile(aiFormID, "SeventySix.esm")
    If collection != None && clipping != None && IsStageDone(100)
        collection.GiveReward(clipping)
    EndIf
EndFunction

Function UpdateCounter(String asName, Float afValue)
    B21:QuestVariables counters = (Self as Quest) as B21:QuestVariables
    If counters != None
        counters.SetVariable(asName, afValue)
    EndIf
EndFunction

Function Fragment_Stage_0200_Item_00()
    GiveClipping(0x008F15A8)
EndFunction

Function Fragment_Stage_0300_Item_00()
    UpdateCounter("CipherCount", 1.0)
EndFunction

Function Fragment_Stage_0400_Item_00()
    GiveClipping(0x008F15A6)
EndFunction

Function Fragment_Stage_0500_Item_00()
    UpdateCounter("CipherCount", 2.0)
EndFunction

Function Fragment_Stage_0600_Item_00()
    GiveClipping(0x008F15A9)
EndFunction

Function Fragment_Stage_0700_Item_00()
    UpdateCounter("CipherCount", 3.0)
EndFunction

Function Fragment_Stage_0800_Item_00()
    GiveClipping(0x008F15A5)
EndFunction

Function Fragment_Stage_0900_Item_00()
    UpdateCounter("CipherCount", 4.0)
EndFunction

Function Fragment_Stage_1000_Item_00()
    DefaultCollectableQuestScript collection = (Self as Quest) as DefaultCollectableQuestScript
    ReferenceAlias finalAlias = GetAlias(28) as ReferenceAlias
    Book finalPage = Game.GetFormFromFile(0x00900A76, "SeventySix.esm") as Book
    If collection == None || finalAlias == None || finalPage == None || !IsStageDone(100) || IsStageDone(1100) || finalAlias.GetReference() != None
        Return
    EndIf
    ObjectReference pageRef = Game.GetPlayer().PlaceAtMe(finalPage, 1, True)
    If pageRef != None
        finalAlias.ForceRefTo(pageRef)
        If !collection.GiveReward(pageRef)
            If finalAlias.GetReference() == pageRef
                finalAlias.Clear()
            EndIf
            pageRef.Delete()
        EndIf
    EndIf
EndFunction

Function Fragment_Stage_1100_Item_00()
    UpdateCounter("CipherCount", 5.0)
    SetObjectiveCompleted(20)
    SetObjectiveCompleted(40)
    SetObjectiveDisplayed(30)
EndFunction

Function Fragment_Stage_1200_Item_00()
    SetObjectiveCompleted(30)
    SetObjectiveDisplayed(50)
    SetObjectiveDisplayed(70)
    ObjectReference kennel = Alias_Container_MeatPile.GetReference()
    If kennel != None && Alias_Note_EncryptedMessage.GetReference() == None && kennel.GetItemCount(FinalMessage) == 0 && Game.GetPlayer().GetItemCount(FinalMessage) == 0
        ObjectReference note = kennel.PlaceAtMe(FinalMessage, 1, True)
        If note != None
            Alias_Note_EncryptedMessage.ForceRefTo(note)
            kennel.AddItem(note, 1, True)
        EndIf
    EndIf
EndFunction

Function Fragment_Stage_1250_Item_00()
    SetObjectiveCompleted(50)
    SetObjectiveDisplayed(70, False)
    If !IsStageDone(1300)
        SetObjectiveDisplayed(60)
    EndIf
EndFunction

Function Fragment_Stage_1300_Item_00()
    SetObjectiveCompleted(50)
    SetObjectiveCompleted(60)
    SetObjectiveDisplayed(45, False)
    SetObjectiveDisplayed(70, False)
    SetStage(9000)
EndFunction

Function Fragment_Stage_9000_Item_00()
    ; Let the separate reward listener finish the preceding stage before shutdown.
    Utility.Wait(1.0)
    If Week2 != None && Week2.GetValue() >= 1.0 && MQ02 != None
        Actor playerRef = Game.GetPlayer()
        MQ02.SendStoryEvent(None, playerRef, playerRef)
    EndIf
    Stop()
EndFunction
