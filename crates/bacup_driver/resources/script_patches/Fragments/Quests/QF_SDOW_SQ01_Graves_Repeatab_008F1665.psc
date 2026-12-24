Function Fragment_Stage_0050_Item_00()
    Actor playerRef = Game.GetPlayer()
    If Week2 == None || Week2.GetValue() < 1.0 || playerRef.GetItemCount(Map) < 1
        Stop()
        Return
    EndIf
    If SDOW_MQ01_Bodies.IsCompleted() && !SDOW_MQ02_Graves.IsRunning() && !SDOW_MQ02_Graves.IsCompleted()
        MQ02Start.SendStoryEventAndWait(None, playerRef, playerRef)
    EndIf
    SetStage(100)
EndFunction

Function Fragment_Stage_0100_Item_00()
    SetStage(Utility.RandomInt(101, 118))
EndFunction

Function Fragment_Stage_0101_Item_00()
    PrepareGrave(1, Alias_Activator_Grave01, Alias_Marker_Skull01, Alias_Dispenser_Shovel01, Alias_Marker_EncSpawn01)
EndFunction

Function Fragment_Stage_0102_Item_00()
    PrepareGrave(2, Alias_Activator_Grave02, Alias_Marker_Skull02, Alias_Dispenser_Shovel02, Alias_Marker_EncSpawn02)
EndFunction

Function Fragment_Stage_0103_Item_00()
    PrepareGrave(3, Alias_Activator_Grave03, Alias_Marker_Skull03, Alias_Dispenser_Shovel03, Alias_Marker_EncSpawn03)
EndFunction

Function Fragment_Stage_0104_Item_00()
    PrepareGrave(4, Alias_Activator_Grave04, Alias_Marker_Skull04, Alias_Dispenser_Shovel04, Alias_Marker_EncSpawn04)
EndFunction

Function Fragment_Stage_0105_Item_00()
    PrepareGrave(5, Alias_Activator_Grave05, Alias_Marker_Skull05, Alias_Dispenser_Shovel05, Alias_Marker_EncSpawn05)
EndFunction

Function Fragment_Stage_0106_Item_00()
    PrepareGrave(6, Alias_Activator_Grave06, Alias_Marker_Skull06, Alias_Dispenser_Shovel06, Alias_Marker_EncSpawn06)
EndFunction

Function Fragment_Stage_0107_Item_00()
    PrepareGrave(7, Alias_Activator_Grave07, Alias_Marker_Skull07, Alias_Dispenser_Shovel07, Alias_Marker_EncSpawn07)
EndFunction

Function Fragment_Stage_0108_Item_00()
    PrepareGrave(8, Alias_Activator_Grave08, Alias_Marker_Skull08, Alias_Dispenser_Shovel08, Alias_Marker_EncSpawn08)
EndFunction

Function Fragment_Stage_0109_Item_00()
    PrepareGrave(9, Alias_Activator_Grave09, Alias_Marker_Skull09, Alias_Dispenser_Shovel09, Alias_Marker_EncSpawn09)
EndFunction

Function Fragment_Stage_0110_Item_00()
    PrepareGrave(10, Alias_Activator_Grave10, Alias_Marker_Skull10, Alias_Dispenser_Shovel10, Alias_Marker_EncSpawn10)
EndFunction

Function Fragment_Stage_0111_Item_00()
    PrepareGrave(11, Alias_Activator_Grave11, Alias_Marker_Skull11, Alias_Dispenser_Shovel11, Alias_Marker_EncSpawn11)
EndFunction

Function Fragment_Stage_0112_Item_00()
    PrepareGrave(12, Alias_Activator_Grave12, Alias_Marker_Skull12, Alias_Dispenser_Shovel12, Alias_Marker_EncSpawn12)
EndFunction

Function Fragment_Stage_0113_Item_00()
    PrepareGrave(13, Alias_Activator_Grave13, Alias_Marker_Skull13, Alias_Dispenser_Shovel13, Alias_Marker_EncSpawn13)
EndFunction

Function Fragment_Stage_0114_Item_00()
    PrepareGrave(14, Alias_Activator_Grave14, Alias_Marker_Skull14, Alias_Dispenser_Shovel14, Alias_Marker_EncSpawn14)
EndFunction

Function Fragment_Stage_0115_Item_00()
    PrepareGrave(15, Alias_Activator_Grave15, Alias_Marker_Skull15, Alias_Dispenser_Shovel15, Alias_Marker_EncSpawn15)
EndFunction

Function Fragment_Stage_0116_Item_00()
    PrepareGrave(16, Alias_Activator_Grave16, Alias_Marker_Skull16, Alias_Dispenser_Shovel16, Alias_Marker_EncSpawn16)
EndFunction

Function Fragment_Stage_0117_Item_00()
    PrepareGrave(17, Alias_Activator_Grave17, Alias_Marker_Skull17, Alias_Dispenser_Shovel17, Alias_Marker_EncSpawn17)
EndFunction

Function Fragment_Stage_0118_Item_00()
    PrepareGrave(18, Alias_Activator_Grave18, Alias_Marker_Skull18, Alias_Dispenser_Shovel18, Alias_Marker_EncSpawn18)
EndFunction

Function PrepareGrave(Int aiNumber, ReferenceAlias akGrave, ReferenceAlias akPile, ReferenceAlias akShovel, ReferenceAlias akSpawn)
    If IsStageDone(190)
        Return
    EndIf
    If akGrave.GetReference() == None || akPile.GetReference() == None || akShovel.GetReference() == None || akSpawn.GetReference() == None
        Stop()
        Return
    EndIf
    Alias_Activator_ChosenGrave.ForceRefTo(akGrave.GetReference())
    Alias_Marker_ChosenSkull.ForceRefTo(akPile.GetReference())
    Alias_Dispenser_ChosenShovel.ForceRefTo(akShovel.GetReference())
    Alias_Marker_ChosenSpawn.ForceRefTo(akSpawn.GetReference())
    Game.GetPlayer().SetValue(LastGrave, aiNumber as Float)
    SetStage(190)
EndFunction

Function Fragment_Stage_0190_Item_00()
    Actor playerRef = Game.GetPlayer()
    If playerRef.GetItemCount(Map) < 1
        Stop()
        Return
    EndIf
    playerRef.SetValue(HasReadMap, 1.0)
    If SDOW_MQ02_Graves.IsRunning() && !SDOW_MQ02_Graves.IsStageDone(250)
        If !SDOW_MQ02_Graves.IsStageDone(200)
            SDOW_MQ02_Graves.SetStage(200)
        EndIf
        SDOW_MQ02_Graves.SetStage(250)
    EndIf
    playerRef.RemoveItem(Map, 1, True)
    SetObjectiveDisplayed(10)
EndFunction

Function Fragment_Stage_0200_Item_00()
    SetObjectiveCompleted(10)
    If !IsStageDone(300)
        SetObjectiveDisplayed(20)
    EndIf
EndFunction

Function Fragment_Stage_0250_Item_00()
    If !IsStageDone(300)
        SetObjectiveDisplayed(15)
    EndIf
EndFunction

Function Fragment_Stage_0260_Item_00()
    SetObjectiveCompleted(15)
EndFunction

Function Fragment_Stage_0300_Item_00()
    ObjectReference marker = Alias_Marker_ChosenSkull.GetReference()
    ObjectReference pile = marker.PlaceAtMe(Skull, 1, True)
    If pile == None
        Return
    EndIf
    Alias_Item_Skull.ForceRefTo(pile)
    DefaultMultiStateClientSideActivator grave = Alias_Activator_ChosenGrave.GetReference() as DefaultMultiStateClientSideActivator
    If grave != None
        grave.ClientPlayAnimation("DirtMound")
    EndIf
    SetObjectiveCompleted(10)
    If IsObjectiveDisplayed(15)
        SetObjectiveCompleted(15)
    EndIf
    SetObjectiveCompleted(20)
    SetObjectiveDisplayed(30)
    DefaultQuestEncounterWaveScript waves = (Self as Quest) as DefaultQuestEncounterWaveScript
    If waves != None
        waves.StartEncounterWave(0)
    EndIf
EndFunction

Function Fragment_Stage_0400_Item_00()
    Actor playerRef = Game.GetPlayer()
    ObjectReference pile = Alias_Item_Skull.GetReference()
    If !IsStageDone(300) || pile == None || pile.GetContainer() != playerRef
        Return
    EndIf
    playerRef.RemoveItem(pile, 1, True)
    SetObjectiveCompleted(30)
    GiveNextJournalPage(playerRef)
    playerRef.SetValue(FirstCompletion, 1.0)
    SetStage(9000)
EndFunction

Function GiveNextJournalPage(Actor akPlayer)
    If !SDOW_MQ02_Graves.IsRunning() || !akPlayer.HasKeyword(MQ02) || !SDOW_MQ02_Graves.IsStageDone(250) || SDOW_MQ02_Graves.IsStageDone(600)
        Return
    EndIf
    ; Older plugins still pay the flattened page list through the shared reward listener.
    B21:QuestRewards rewards = (Self as Quest) as B21:QuestRewards
    Form oldList = Game.GetFormFromFile(0x008F2AFD, "SeventySix.esm")
    If rewards == None || rewards.RewardItems == None || rewards.RewardItems.Find(oldList) >= 0
        Return
    EndIf
    Int pages = akPlayer.GetValue(JournalPagesAV) as Int
    If pages == 0
        GivePage(akPlayer, Journal01, 25, 300)
    ElseIf pages == 1 && SDOW_MQ02_Graves.IsStageDone(300)
        GivePage(akPlayer, Game.GetFormFromFile(0x008F15E8, "SeventySix.esm") as Book, 26, 400)
    ElseIf pages == 2 && SDOW_MQ02_Graves.IsStageDone(400)
        GivePage(akPlayer, Game.GetFormFromFile(0x008F15E2, "SeventySix.esm") as Book, 27, 500)
    ElseIf pages == 3 && SDOW_MQ02_Graves.IsStageDone(500)
        GivePage(akPlayer, Game.GetFormFromFile(0x008F15E9, "SeventySix.esm") as Book, 28, 600)
    EndIf
EndFunction

Function GivePage(Actor akPlayer, Book akPage, Int aiAlias, Int aiStage)
    ReferenceAlias pageAlias = SDOW_MQ02_Graves.GetAlias(aiAlias) as ReferenceAlias
    If akPage == None || pageAlias == None || SDOW_MQ02_Graves.IsStageDone(aiStage)
        Return
    EndIf
    ObjectReference pageRef = akPlayer.PlaceAtMe(akPage, 1, True)
    If pageRef != None
        pageAlias.ForceRefTo(pageRef)
        akPlayer.AddItem(pageRef, 1, True)
        If pageRef.GetContainer() == akPlayer && !SDOW_MQ02_Graves.IsStageDone(aiStage)
            SDOW_MQ02_Graves.SetStage(aiStage)
        EndIf
    EndIf
EndFunction

Function Fragment_Stage_9000_Item_00()
    Utility.Wait(1.0)
    DefaultMultiStateClientSideActivator grave = Alias_Activator_ChosenGrave.GetReference() as DefaultMultiStateClientSideActivator
    If grave != None
        grave.ClientPlayAnimation("Start")
    EndIf
    Stop()
EndFunction
