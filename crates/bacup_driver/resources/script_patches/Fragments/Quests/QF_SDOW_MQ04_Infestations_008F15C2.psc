Function Fragment_Stage_0100_Item_00()
    UpdateCounter("ManifestoCount", 0.0)
    SetObjectiveDisplayed(10)
EndFunction

Function UpdateCounter(String asName, Float afValue)
    B21:QuestVariables counters = (Self as Quest) as B21:QuestVariables
    If counters != None
        counters.SetVariable(asName, afValue)
    EndIf
EndFunction

Function StartWave(Int aiWave)
    DefaultQuestEncounterWaveScript waves = (Self as Quest) as DefaultQuestEncounterWaveScript
    If waves != None
        waves.StartEncounterWave(aiWave)
    EndIf
EndFunction

Function Fragment_Stage_0101_Item_00()
    SetObjectiveDisplayed(20)
    PrepareOrders(Alias_Chest_BurningMine, Alias_Item_BMPackage)
    StartWave(0)
EndFunction

Function Fragment_Stage_0103_Item_00()
    SetObjectiveCompleted(20)
    OpenPackage(Alias_Item_BMPackage)
EndFunction

Function Fragment_Stage_0107_Item_00()
    SetObjectiveDisplayed(22)
    PrepareOrders(Alias_Chest_GauleyMine, Alias_Item_GMPackage)
    StartWave(1)
EndFunction

Function Fragment_Stage_0108_Item_00()
    If !IsStageDone(109)
        PrepareOrders(Alias_Chest_GauleyMine, Alias_Item_GMPackage)
    EndIf
EndFunction

Function Fragment_Stage_0109_Item_00()
    SetObjectiveCompleted(22)
    OpenPackage(Alias_Item_GMPackage)
EndFunction

Function PrepareOrders(ReferenceAlias akChest, ReferenceAlias akPackage)
    ObjectReference chest = akChest.GetReference()
    If chest == None || IsStageDone(300)
        Return
    EndIf
    AddInventoryEventFilter(Envelope)
    RegisterForRemoteEvent(chest, "OnItemRemoved")
    If akPackage.GetReference() != None || chest.GetItemCount(Manifesto02) > 0
        Return
    EndIf
    ObjectReference orders = chest.PlaceAtMe(Envelope, 1, True)
    If orders != None
        akPackage.ForceRefTo(orders)
        ; Converted 8F20EF stocks only the first page in both chests.
        If chest.GetItemCount(Manifesto01) > 0
            chest.RemoveItem(Manifesto01, 1, True)
        EndIf
        chest.AddItem(orders, 1, True)
    EndIf
EndFunction

Event ObjectReference.OnItemRemoved(ObjectReference akSender, Form akBaseItem, Int aiItemCount, ObjectReference akItemReference, ObjectReference akDestContainer)
    If !IsRunning() || akDestContainer != Game.GetPlayer()
        Return
    EndIf
    If akBaseItem != Envelope
        Return
    EndIf
    If akSender == Alias_Chest_BurningMine.GetReference() && !IsStageDone(103) && PlayerHoldsOrders(Alias_Item_BMPackage)
        SetStage(103)
    ElseIf akSender == Alias_Chest_GauleyMine.GetReference() && !IsStageDone(109) && PlayerHoldsOrders(Alias_Item_GMPackage)
        SetStage(109)
    EndIf
EndEvent

Bool Function PlayerHoldsOrders(ReferenceAlias akPackage)
    ObjectReference orders = akPackage.GetReference()
    Return orders != None && orders.GetContainer() == Game.GetPlayer()
EndFunction

Function OpenPackage(ReferenceAlias akPackage)
    Actor playerRef = Game.GetPlayer()
    ObjectReference orders = akPackage.GetReference()
    If orders == None || orders.GetContainer() != playerRef
        Return
    EndIf
    If playerRef.GetItemCount(Manifesto01) == 0 && !IsStageDone(200)
        GiveOrdersPage(Manifesto01, Alias_Note_Manifesto01, 200)
    ElseIf IsStageDone(103) && IsStageDone(109) && playerRef.GetItemCount(Manifesto02) == 0 && !IsStageDone(300)
        GiveOrdersPage(Manifesto02, Alias_Note_Manifesto02, 300)
    EndIf
EndFunction

Function GiveOrdersPage(Book akPage, ReferenceAlias akPageAlias, Int aiStage)
    Actor playerRef = Game.GetPlayer()
    ObjectReference pageRef = playerRef.PlaceAtMe(akPage, 1, True)
    If pageRef != None
        akPageAlias.ForceRefTo(pageRef)
        playerRef.AddItem(pageRef, 1, True)
        If pageRef.GetContainer() == playerRef && !IsStageDone(aiStage)
            SetStage(aiStage)
        EndIf
    EndIf
EndFunction

Function Fragment_Stage_0111_Item_00()
    StartWave(2)
EndFunction

Function Fragment_Stage_0112_Item_00()
    StartWave(3)
EndFunction

Function Fragment_Stage_0200_Item_00()
    If !IsStageDone(300)
        UpdateCounter("ManifestoCount", 1.0)
    EndIf
EndFunction

Function Fragment_Stage_0300_Item_00()
    UpdateCounter("ManifestoCount", 2.0)
    SetObjectiveCompleted(10)
    SetObjectiveDisplayed(25)
EndFunction

Function Fragment_Stage_0500_Item_00()
    SetObjectiveCompleted(25)
    SetObjectiveDisplayed(30)
EndFunction

Function Fragment_Stage_0510_Item_00()
    StartWave(4)
EndFunction

Function Fragment_Stage_0520_Item_00()
    SetObjectiveCompleted(30)
    If !IsStageDone(530)
        SetObjectiveDisplayed(40)
    EndIf
EndFunction

Function Fragment_Stage_0530_Item_00()
    SetObjectiveCompleted(30)
    SetObjectiveCompleted(40)
    If Alias_Enemies_BossPhantom.GetCount() > 0 && Alias_Item_Holotape.GetReference() == None
        ObjectReference boss = Alias_Enemies_BossPhantom.GetAt(0)
        If boss != None && boss.GetItemCount(Holotape00) == 0 && Game.GetPlayer().GetItemCount(Holotape00) == 0
            ObjectReference tape = boss.PlaceAtMe(Holotape00, 1, True)
            If tape != None
                Alias_Item_Holotape.ForceRefTo(tape)
                boss.AddItem(tape, 1, True)
            EndIf
        EndIf
    EndIf
    SetObjectiveDisplayed(50)
EndFunction

Function Fragment_Stage_0600_Item_00()
    SetObjectiveCompleted(50)
    SetObjectiveDisplayed(60)
EndFunction

Function Fragment_Stage_0700_Item_00()
    SetObjectiveCompleted(60)
    SetStage(9000)
EndFunction

Function Fragment_Stage_9000_Item_00()
    ; Let the separate reward listener finish the preceding stage before shutdown.
    Utility.Wait(1.0)
    If Week5 != None && Week5.GetValue() >= 1.0 && MQ05 != None
        Actor playerRef = Game.GetPlayer()
        MQ05.SendStoryEvent(None, playerRef, playerRef)
    EndIf
    Stop()
EndFunction

Event OnQuestShutdown()
    UnregisterForAllRemoteEvents()
    RemoveAllInventoryEventFilters()
EndEvent
