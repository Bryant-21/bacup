Actor Function MTNL01_GetPlayer()
    Actor playerRef = Alias_CurrentPlayer.GetActorReference()
    If playerRef == None
        playerRef = Game.GetPlayer()
    EndIf
    Return playerRef
EndFunction

Function MTNL01_SayRoseTopic(Topic akTopic)
    If akTopic == None
        Return
    EndIf

    Actor roseRef = Alias_Rose.GetActorReference()
    If roseRef == None
        roseRef = RDR_Contact_Rose
    EndIf
    If roseRef != None
        roseRef.Say(akTopic, None, True, MTNL01_GetPlayer())
    EndIf
EndFunction

Function MTNL01_MoveAliasItem(ReferenceAlias akItemAlias, ObjectReference akDestination)
    If akItemAlias == None
        Return
    EndIf

    ObjectReference itemRef = akItemAlias.GetReference()
    ObjectReference destinationRef = akDestination
    If itemRef != None && destinationRef != None && destinationRef.GetItemCount(itemRef) == 0
        destinationRef.AddItem(itemRef, 1, True)
    EndIf
EndFunction

Function MTNL01_RemoveAliasItem(ReferenceAlias akItemAlias)
    Actor playerRef = MTNL01_GetPlayer()
    If playerRef == None || akItemAlias == None
        Return
    EndIf

    ObjectReference itemRef = akItemAlias.GetReference()
    If itemRef != None
        Int itemCount = playerRef.GetItemCount(itemRef)
        If itemCount > 0
            playerRef.RemoveItem(itemRef, itemCount, True)
        EndIf
    EndIf
EndFunction

Function Fragment_Stage_0100_Item_00()
    Actor playerRef = MTNL01_GetPlayer()
    If playerRef != None
        PlayerSpeakToRose.ForceRefTo(playerRef)
    EndIf
    SetObjectiveDisplayed(100, True)
    If MTNL01_Raiders_Rose_Intro != None && !MTNL01_Raiders_Rose_Intro.IsPlaying()
        MTNL01_Raiders_Rose_Intro.Start()
    EndIf
EndFunction

Function Fragment_Stage_0150_Item_00()
    Actor playerRef = MTNL01_GetPlayer()
    If playerRef != None
        PlayerSpeakToRose.ForceRefTo(playerRef)
    EndIf
    SetObjectiveDisplayed(100, True)
    If MTNL01_Raiders_Rose_Intro != None && !MTNL01_Raiders_Rose_Intro.IsPlaying()
        MTNL01_Raiders_Rose_Intro.Start()
    EndIf
EndFunction

Function Fragment_Stage_0200_Item_00()
    SetObjectiveCompleted(100, True)
    SetObjectiveDisplayed(200, True)
EndFunction

Function Fragment_Stage_0205_Item_00()
    MTNL01_SayRoseTopic(MTNL01_Raiders_EBSTopic_LeavingRose)
EndFunction

Function Fragment_Stage_0210_Item_00()
    SetObjectiveCompleted(200, True)
    SetObjectiveDisplayed(210, True)
    MTNL01_SayRoseTopic(MTNL01_Raiders_EBSTopic_BlackwaterMine)
EndFunction

Function Fragment_Stage_0211_Item_00()
    MTNL01_StartBossWave(0, 25, 211, 250)
EndFunction

Function Fragment_Stage_0220_Item_00()
    MTNL01_MoveAliasItem(Alias_BlackwaterBanditsKey, Alias_BlackwaterMineGlowingOne.GetAt(0))
EndFunction

Function Fragment_Stage_0250_Item_00()
    SetObjectiveCompleted(210, True)
    SetObjectiveDisplayed(250, True)
EndFunction

Function Fragment_Stage_0300_Item_00()
    SetObjectiveCompleted(250, True)
    SetObjectiveDisplayed(300, True)
    ObjectReference dispenserRef = Alias_TrappersNoteDispenser.GetReference()
    If dispenserRef != None
        dispenserRef.EnableNoWait()
    EndIf
    If !IsStageDone(303)
        SetStage(303)
    EndIf
    MTNL01_SayRoseTopic(MTNL01_Raiders_EBSTopic_Blackwater02)
EndFunction

Function Fragment_Stage_0310_Item_00()
    SetObjectiveCompleted(300, True)
    SetObjectiveDisplayed(310, True)
    MTNL01_MoveAliasItem(Alias_TrappersKey, Alias_TrappersKeyContainer.GetReference())
    MTNL01_SayRoseTopic(MTNL01_Raiders_EBSTopic_Huntersville)
EndFunction

Function Fragment_Stage_0400_Item_00()
    SetObjectiveCompleted(310, True)
    SetObjectiveDisplayed(400, True)
    ObjectReference dispenserRef = Alias_MargieHolotapeDispenser.GetReference()
    If dispenserRef != None
        dispenserRef.EnableNoWait()
    EndIf
    If !IsStageDone(403)
        SetStage(403)
    EndIf
    MTNL01_CheckMargieTape()
EndFunction

Function MTNL01_CheckMargieTape()
    If IsStageDone(400) && GetStage() < 405 && MTNL01_MargieHolotape != None
        Actor playerRef = MTNL01_GetPlayer()
        If playerRef != None && playerRef.GetItemCount(MTNL01_MargieHolotape) > 0
            SetStage(405)
        EndIf
    EndIf
EndFunction

Function Fragment_Stage_0405_Item_00()
    SetObjectiveCompleted(400, True)
    SetObjectiveDisplayed(405, True)
EndFunction

Function Fragment_Stage_0406_Item_00()
    SetObjectiveCompleted(405, True)
    SetObjectiveDisplayed(406, True)
EndFunction

Function Fragment_Stage_0408_Item_00()
    SetObjectiveCompleted(406, True)
    SetObjectiveDisplayed(408, True)
    MTNL01_MoveAliasItem(Alias_AdminPassword, Alias_PalaceAdminPasswordContainer.GetReference())
    MTNL01_SayRoseTopic(MTNL01_Raiders_EBSTopic_PalaceOfTheWindingPath)
EndFunction

Function Fragment_Stage_0410_Item_00()
    SetObjectiveCompleted(408, True)
    SetObjectiveDisplayed(410, True)
EndFunction

Function Fragment_Stage_0500_Item_00()
    SetObjectiveCompleted(410, True)
    SetObjectiveDisplayed(500, True)
    MTNL01_MoveAliasItem(Alias_DiehardsKey, MTNL01_GetPlayer())
    ObjectReference dispenserRef = Alias_GourmandsNoteDispenser.GetReference()
    If dispenserRef != None
        dispenserRef.EnableNoWait()
    EndIf
    If !IsStageDone(503)
        SetStage(503)
    EndIf
EndFunction

Function Fragment_Stage_0510_Item_00()
    SetObjectiveCompleted(500, True)
    SetObjectiveDisplayed(510, True)
    MTNL01_SayRoseTopic(MTNL01_Raiders_EBSTopic_WendigoCave)
EndFunction

Function Fragment_Stage_0511_Item_00()
    MTNL01_StartBossWave(1, 26, 511, 600)
EndFunction

Function Fragment_Stage_0520_Item_00()
    MTNL01_MoveAliasItem(Alias_GourmandsKey, Alias_ProgenitorWendigo.GetAt(0))
EndFunction

Function Fragment_Stage_0600_Item_00()
    SetObjectiveCompleted(510, True)
    SetObjectiveDisplayed(600, True)
    If !IsStageDone(603)
        SetStage(603)
    EndIf
EndFunction

Function Fragment_Stage_0610_Item_00()
    MTNL01_MoveAliasItem(Alias_CutthroatsKey, Alias_DavidScorched.GetAt(0))
EndFunction

Function Fragment_Stage_0611_Item_00()
    MTNL01_StartBossWave(2, 35, 611, 700)
EndFunction

Function Fragment_Stage_0700_Item_00()
    SetObjectiveCompleted(600, True)
    SetObjectiveDisplayed(700, True)
    If !IsStageDone(703)
        SetStage(703)
    EndIf
EndFunction

Function Fragment_Stage_0800_Item_00()
    SetObjectiveCompleted(700, True)
    SetObjectiveDisplayed(800, True)
    MTNL01_RemoveAliasItem(Alias_BlackwaterBanditsKey)
    MTNL01_RemoveAliasItem(Alias_TrappersKey)
    MTNL01_RemoveAliasItem(Alias_DiehardsKey)
    MTNL01_RemoveAliasItem(Alias_GourmandsKey)
    MTNL01_RemoveAliasItem(Alias_CutthroatsKey)
    If !IsStageDone(803)
        SetStage(803)
    EndIf
EndFunction

Function Fragment_Stage_0801_Item_00()
    MTNL01_SayRoseTopic(MTNL01_Raiders_EBSTopic_LeavingRoseAgain)
EndFunction

Function Fragment_Stage_0805_Item_00()
    MTNL01_SayRoseTopic(MTNL01_Raiders_EBSTopic_EnterCharleston)
EndFunction

Function Fragment_Stage_0810_Item_00()
    SetObjectiveCompleted(800, True)
    SetObjectiveDisplayed(810, True)
    MTNL01_SayRoseTopic(MTNL01_Raiders_EBSTopic_Charleston)
EndFunction

Function Fragment_Stage_0900_Item_00()
    SetObjectiveCompleted(810, True)
    SetObjectiveDisplayed(900, True)
    If !IsStageDone(903)
        SetStage(903)
    EndIf
    MTNL01_SayRoseTopic(MTNL01_Raiders_EBSTopic_End)
    If !IsStageDone(950)
        SetStage(950)
    EndIf
EndFunction

Function Fragment_Stage_0950_Item_00()
    If !MTNL01_TryResumeMissingLink()
        StartTimer(5.0, 950)
    EndIf
EndFunction

Bool Function MTNL01_TryResumeMissingLink()
    If MTN_MQ_Missing == None
        Return False
    EndIf
    If MTN_MQ_Missing.IsCompleted() || MTN_MQ_Missing.IsStageDone(600) || MTN_MQ_Missing.IsStageDone(300)
        Return True
    EndIf
    If !MTN_MQ_Missing.IsRunning()
        Actor playerRef = MTNL01_GetPlayer()
        If playerRef != None && MTN_MQ_Missing_Quest_Keyword != None
            MTN_MQ_Missing_Quest_Keyword.SendStoryEventAndWait(None, playerRef, playerRef)
        EndIf
    EndIf
    If MTN_MQ_Missing.IsCompleted() || MTN_MQ_Missing.IsStageDone(300)
        Return True
    EndIf
    If MTN_MQ_Missing.IsRunning()
        Return MTN_MQ_Missing.SetStage(300)
    EndIf
    Return False
EndFunction

Event OnTimer(Int aiTimerID)
    If aiTimerID == 211 || aiTimerID == 511 || aiTimerID == 611
        MTNL01_RestoreBossWaves()
        Return
    EndIf
    If aiTimerID != 950 || !IsRunning() || !IsStageDone(950)
        Return
    EndIf
    If MTNL01_TryResumeMissingLink()
        If IsStageDone(1200)
            Stop()
        EndIf
    Else
        StartTimer(5.0, 950)
    EndIf
EndEvent

Function MTNL01_StartBossWave(Int aiWave, Int aiBossAlias, Int aiRetryStage, Int aiStopStage)
    If !IsRunning() || !IsStageDone(aiRetryStage) || GetStage() >= aiStopStage
        Return
    EndIf
    B21:LocalEncounterMaterializer materializer = (Self as Quest) as B21:LocalEncounterMaterializer
    If materializer != None
        materializer.PrepareEligibleWaves()
        If !materializer.HasPreparedWave(aiWave)
            StartTimer(5.0, aiRetryStage)
            Return
        EndIf
    EndIf
    RefCollectionAlias bossCollection = GetAlias(aiBossAlias) as RefCollectionAlias
    DefaultQuestEncounterWaveScript waveController = (Self as Quest) as DefaultQuestEncounterWaveScript
    If bossCollection == None || bossCollection.GetCount() == 0 || waveController == None
        StartTimer(5.0, aiRetryStage)
        Return
    EndIf
    waveController.StartLocalEncounterWave(aiWave)
    If aiWave == 2
        waveController.StartLocalEncounterWave(3)
    EndIf
EndFunction

Function MTNL01_RestoreBossWaves()
    MTNL01_StartBossWave(0, 25, 211, 250)
    MTNL01_StartBossWave(1, 26, 511, 600)
    MTNL01_StartBossWave(2, 35, 611, 700)
EndFunction

Event OnQuestInit()
    Actor playerRef = Game.GetPlayer()
    If playerRef != None
        RegisterForRemoteEvent(playerRef, "OnPlayerLoadGame")
    EndIf
EndEvent

Event Actor.OnPlayerLoadGame(Actor akSender)
    If akSender == Game.GetPlayer()
        MTNL01_CheckMargieTape()
        MTNL01_RestoreBossWaves()
    EndIf
EndEvent

Event OnQuestShutdown()
    UnregisterForAllRemoteEvents()
    CancelTimer(211)
    CancelTimer(511)
    CancelTimer(611)
EndEvent

Function Fragment_Stage_1000_Item_00()
    SetObjectiveCompleted(900, True)
    SetObjectiveDisplayed(1000, True)
    MTNL01_RegisterLaserKeycardReader()
EndFunction

; Stage 1075 (lower the laser grid; the grids' LaserGridScript also opens at
; MTNL01_KeycardReaderValue 2) had no setter: the lasers' card reader (alias 72)
; is a plain IDCardReaderScript with no quest stage or linked grid.
Function MTNL01_RegisterLaserKeycardReader()
    ReferenceAlias readerAlias = GetAlias(72) as ReferenceAlias
    ObjectReference readerRef
    If readerAlias != None
        readerRef = readerAlias.GetReference()
    EndIf
    If readerRef != None
        RegisterForRemoteEvent(readerRef, "OnActivate")
    EndIf
EndFunction

Event ObjectReference.OnActivate(ObjectReference akSender, ObjectReference akActionRef)
    Actor playerRef = Game.GetPlayer()
    If akActionRef != playerRef || IsStageDone(1075) || !IsStageDone(1000) || IsStageDone(1200)
        Return
    EndIf
    ReferenceAlias readerAlias = GetAlias(72) as ReferenceAlias
    If readerAlias == None || readerAlias.GetReference() != akSender
        Return
    EndIf
    If MTNL01_RaiderCacheKeycard != None && playerRef.GetItemCount(MTNL01_RaiderCacheKeycard) > 0
        SetStage(1075)
    EndIf
EndEvent

Function Fragment_Stage_1050_Item_00()
    Actor playerRef = MTNL01_GetPlayer()
    If playerRef != None && MTNL01_KeycardReaderValue != None
        playerRef.SetValue(MTNL01_KeycardReaderValue, 1.0)
    EndIf
EndFunction

Function Fragment_Stage_1075_Item_00()
    Actor playerRef = MTNL01_GetPlayer()
    If playerRef != None && MTNL01_KeycardReaderValue != None
        playerRef.SetValue(MTNL01_KeycardReaderValue, 2.0)
    EndIf
    ; Alias_LaserGrids names no alias of this quest; the grid is alias 77.
    ObjectReference gridRef = (GetAlias(77) as ReferenceAlias).GetReference()
    If gridRef != None
        gridRef.DisableNoWait(True)
    EndIf
EndFunction

Function Fragment_Stage_1100_Item_00()
    SetObjectiveCompleted(1000, True)
    SetObjectiveDisplayed(1100, True)
    ; The mat is an activator, which can hold no card.
    Actor playerRef = MTNL01_GetPlayer()
    If playerRef != None && MTNL01_RaiderCacheKeycard != None && playerRef.GetItemCount(MTNL01_RaiderCacheKeycard) == 0
        playerRef.AddItem(MTNL01_RaiderCacheKeycard)
    EndIf
    MTNL01_RegisterLaserKeycardReader()
EndFunction

Function Fragment_Stage_1200_Item_00()
    SetObjectiveCompleted(1100, True)
    MTNL01QuestScript questController = (Self as Quest) as MTNL01QuestScript
    If questController != None
        questController.GiveSinglePlayerFinalReward()
    EndIf
    CompleteQuest()
    If !IsStageDone(1300)
        SetStage(1300)
    EndIf
    If MTNL01_TryResumeMissingLink()
        Stop()
    Else
        StartTimer(5.0, 950)
    EndIf
EndFunction
