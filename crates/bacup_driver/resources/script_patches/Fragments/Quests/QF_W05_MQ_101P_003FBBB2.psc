Function Fragment_Stage_0005_Item_00()
    If W05_MQ_101P_Started
        Game.GetPlayer().SetValue(W05_MQ_101P_Started, 1.0)
    EndIf
    If OverseersHome01 && Game.GetPlayer().GetParentCell() == OverseersHome01
        SetStage(110)
    ElseIf !IsStageDone(10) && !IsStageDone(20)
        SetStage(10)
    EndIf
EndFunction

Function Fragment_Stage_0010_Item_00()
    SetObjectiveDisplayed(10)
    ObjectReference playerRef = Alias_currentPlayer.GetReference()
    W05_MQ_101P_Radio_QuestStartKeyword.SendStoryEvent(None, playerRef, playerRef)
EndFunction

Function Fragment_Stage_0013_Item_00()
    SetObjectiveCompleted(10)
    SetObjectiveCompleted(15)
    SetObjectiveCompleted(21)
    SetObjectiveDisplayed(13)
    If !IsStageDone(155)
        SetStage(155)
    EndIf
EndFunction

Function Fragment_Stage_0015_Item_00()
    SetObjectiveCompleted(13)
    SetObjectiveDisplayed(14)
    SetStage(156)
EndFunction

Function Fragment_Stage_0020_Item_00()
    SetObjectiveCompleted(10)
    If !IsStageDone(110) && !IsStageDone(13) && !IsStageDone(30) && !IsStageDone(100)
        SetObjectiveDisplayed(15)
    EndIf
EndFunction

Function Fragment_Stage_0030_Item_00()
    SetObjectiveCompleted(14)
    SetObjectiveCompleted(21)
    SetObjectiveDisplayed(22)
    SetStage(157)
    ObjectReference playerRef = Alias_currentPlayer.GetReference()
    RS03_Inoculation_Keyword.SendStoryEvent(None, playerRef, playerRef)
EndFunction

Function Fragment_Stage_0040_Item_00()
    SetObjectiveCompleted(22)
    SetObjectiveDisplayed(25)
    SetStage(158)
EndFunction

Function Fragment_Stage_0050_Item_00()
    Game.GetPlayer().SetValue(W05_MQ_101P_TrackCapsBonus_Meg, 2.0)
EndFunction

Function Fragment_Stage_0051_Item_00()
    Game.GetPlayer().SetValue(W05_MQ_101P_TrackCapsBonus_Meg, 1.0)
EndFunction

Function Fragment_Stage_0052_Item_00()
    Game.GetPlayer().SetValue(W05_MQ_101P_TrackCapsBonus_Paige, 1.0)
EndFunction

Function Fragment_Stage_0100_Item_00()
    SetObjectiveCompleted(14)
    SetObjectiveCompleted(21)
    SetObjectiveCompleted(25)
    SetObjectiveDisplayed(30)
    SetObjectiveDisplayed(40)
    SetStage(160)
    ObjectReference playerRef = Alias_currentPlayer.GetReference()
    ; Davenport's Photo Opportunity daily (SM node W05_Daily_Photo_Initial) requires this
    ; AV; the stripped 101P fragments were its only writer (property bound here).
    Actor playerActor = playerRef as Actor
    If playerActor && W05_Daily_PhotoCanStartAV
        playerActor.SetValue(W05_Daily_PhotoCanStartAV, 1.0)
        If Camera_SnapMatic && W05_Daily_Photo_MiscPointerKeyword && playerActor.GetItemCount(Camera_SnapMatic) == 0
            W05_Daily_Photo_MiscPointerKeyword.SendStoryEvent(None, playerRef, playerRef)
        EndIf
    EndIf
    If W05_MQ_101P_A && !W05_MQ_101P_A.IsRunning() && !W05_MQ_101P_A.IsCompleted()
        W05_MQ_101P_A_QuestStartKeyword.SendStoryEvent(None, playerRef, playerRef)
    EndIf
    If W05_MQ_101P_B && !W05_MQ_101P_B.IsRunning() && !W05_MQ_101P_B.IsCompleted()
        W05_MQ_101P_B_QuestStartKeyword.SendStoryEvent(None, playerRef, playerRef)
    EndIf
EndFunction

Function Fragment_Stage_0110_Item_00()
    SetObjectiveCompleted(10)
    SetObjectiveCompleted(15)
    SetObjectiveDisplayed(20)
    ; The Overseer starts in the basement behind the RequiresKey door and must walk up for scene phase 5
    ; (which sets 120 and unlocks it); FO4 NPCs cannot pass a key-locked door without the key.
    Actor overseerRef = Alias_OverseerSutton.GetActorReference()
    If overseerRef && W05_MQ_101P_OverseerHomeKey && overseerRef.GetItemCount(W05_MQ_101P_OverseerHomeKey) == 0
        overseerRef.AddItem(W05_MQ_101P_OverseerHomeKey, 1, True)
    EndIf
    If W05_MQ_101P_000_HouseScene && !W05_MQ_101P_000_HouseScene.IsPlaying()
        W05_MQ_101P_000_HouseScene.Start()
    EndIf
EndFunction

Function Fragment_Stage_0120_Item_00()
    ObjectReference homeDoor = Alias_OverseerHomeDoor01.GetReference()
    If homeDoor
        homeDoor.Unlock()
        homeDoor.SetOpen(True)
    EndIf
EndFunction

Function Fragment_Stage_0150_Item_00()
    SetObjectiveCompleted(20)
    ; Greeting 4286D6 needs 150 and not 100. The conversation selects 30 or 100.
    If !IsStageDone(13) && !IsStageDone(30) && !IsStageDone(100)
        SetObjectiveDisplayed(21)
    EndIf
EndFunction

Function Fragment_Stage_0200_Item_00()
    SetObjectiveCompleted(30)
    If !IsStageDone(300)
        SetStage(350)
    ElseIf !IsStageDone(400)
        SetStage(400)
    EndIf
EndFunction

Function Fragment_Stage_0300_Item_00()
    SetObjectiveCompleted(40)
    If !IsStageDone(200)
        SetStage(351)
    ElseIf !IsStageDone(400)
        SetStage(400)
    EndIf
EndFunction

Function Fragment_Stage_0400_Item_00()
    SetObjectiveCompleted(30)
    SetObjectiveCompleted(40)
    SetObjectiveDisplayed(50)
    Actor overseerRef = Alias_OverseerSutton.GetActorReference()
    If overseerRef
        overseerRef.EvaluatePackage()
    EndIf
EndFunction

Function Fragment_Stage_0500_Item_00()
    SetObjectiveCompleted(50)
    SetObjectiveDisplayed(60)
    Actor overseerRef = Alias_OverseerSutton.GetActorReference()
    If overseerRef
        overseerRef.EvaluatePackage()
    EndIf
EndFunction

Function Fragment_Stage_0550_Item_00()
    SetObjectiveCompleted(60)
    SetObjectiveDisplayed(70)
EndFunction

Function Fragment_Stage_0600_Item_00()
    SetObjectiveCompleted(60)
    SetObjectiveDisplayed(70)
    If W05_MQ_101P_003_ColaPlantEntranceScene && !W05_MQ_101P_003_ColaPlantEntranceScene.IsPlaying()
        W05_MQ_101P_003_ColaPlantEntranceScene.Start()
    EndIf
EndFunction

Function Fragment_Stage_0700_Item_00()
    SetObjectiveCompleted(70)
    If !IsStageDone(805) && !IsStageDone(1000)
        SetObjectiveDisplayed(75)
    EndIf
    If !IsStageDone(1100) && !IsStageDone(1400)
        SetObjectiveDisplayed(110)
    EndIf
    Actor overseerRef = Alias_OverseerColaPlant.GetActorReference()
    If overseerRef
        overseerRef.EvaluatePackage()
    EndIf
EndFunction

Function Fragment_Stage_0800_Item_00()
    If W05_MQ_101P_004_ReactorScene && !W05_MQ_101P_004_ReactorScene.IsPlaying()
        W05_MQ_101P_004_ReactorScene.Start()
    EndIf
EndFunction

Function Fragment_Stage_0805_Item_00()
    B21:QuestObjects.Refresh(Self)
    SetObjectiveCompleted(75)
    If IsStageDone(1000)
        Return
    EndIf
    If !IsStageDone(900)
        SetObjectiveDisplayed(80)
    EndIf
    SetObjectiveDisplayed(90)
    ObjectReference coupling01 = Alias_PowerCoupling01.GetReference()
    ObjectReference coupling02 = Alias_PowerCoupling02.GetReference()
    ObjectReference coupling03 = Alias_PowerCoupling03.GetReference()
    If coupling01
        coupling01.Enable()
    EndIf
    If coupling02
        coupling02.Enable()
    EndIf
    If coupling03
        coupling03.Enable()
    EndIf
EndFunction

Function Fragment_Stage_0810_Item_00()
    If IsStageDone(820) && IsStageDone(830) && !IsStageDone(900)
        SetStage(900)
    EndIf
EndFunction

Function Fragment_Stage_0820_Item_00()
    If IsStageDone(810) && IsStageDone(830) && !IsStageDone(900)
        SetStage(900)
    EndIf
EndFunction

Function Fragment_Stage_0830_Item_00()
    If IsStageDone(810) && IsStageDone(820) && !IsStageDone(900)
        SetStage(900)
    EndIf
EndFunction

Function Fragment_Stage_0900_Item_00()
    SetObjectiveCompleted(80)
    If !IsStageDone(1000)
        SetObjectiveDisplayed(100)
    EndIf
EndFunction

Function Fragment_Stage_1000_Item_00()
    SetObjectiveCompleted(75)
    SetObjectiveCompleted(80)
    SetObjectiveCompleted(90)
    SetObjectiveCompleted(100)
    If W05_MQ_101P_004B_ReactorStartScene && !W05_MQ_101P_004B_ReactorStartScene.IsPlaying()
        W05_MQ_101P_004B_ReactorStartScene.Start()
    EndIf
    If IsStageDone(1400) && !IsStageDone(1450)
        SetStage(1450)
    EndIf
EndFunction

Function Fragment_Stage_1100_Item_00()
    SetObjectiveCompleted(110)
    SetObjectiveDisplayed(120)
    If W05_MQ_101P_005_LabScene && !W05_MQ_101P_005_LabScene.IsPlaying()
        W05_MQ_101P_005_LabScene.Start()
    EndIf
EndFunction

Function Fragment_Stage_1200_Item_00()
    SetObjectiveCompleted(120)
    SetObjectiveDisplayed(130)
    If W05_MQ_101P_006_BloodScene && !W05_MQ_101P_006_BloodScene.IsPlaying()
        W05_MQ_101P_006_BloodScene.Start()
    EndIf
EndFunction

Function Fragment_Stage_1290_Item_00()
    If W05_MQ_101P_007_FlavorSequencer && !W05_MQ_101P_007_FlavorSequencer.IsPlaying()
        W05_MQ_101P_007_FlavorSequencer.Start()
    EndIf
EndFunction

Function Fragment_Stage_1300_Item_00()
    SetObjectiveCompleted(130)
    If !IsStageDone(1400)
        SetObjectiveDisplayed(140)
    EndIf
    If W05_MQ_101P_005b_OverseerHelps && !W05_MQ_101P_005b_OverseerHelps.IsPlaying()
        W05_MQ_101P_005b_OverseerHelps.Start()
    EndIf
EndFunction

Function Fragment_Stage_1310_Item_00()
    DefaultQuestEncounterWaveScript encounterController = (Self as Quest) as DefaultQuestEncounterWaveScript
    If encounterController
        encounterController.StartLocalEncounterWave(0)
    ElseIf !IsStageDone(1400)
        SetStage(1400)
    EndIf
EndFunction

Function Fragment_Stage_1400_Item_00()
    ; TODO(recipes): FO76 teaches W05_MQ_101P_NukaColaVaccinated_Recipe, W05_MQ_101P_NukaColaBlood_Recipe, W05_MQ_101P_NukaColaScorched_Recipe at this stage (Server76 2026-10-09). Tales leaves quest-only recipes ungated today; teach them here once recipes are learn-gated.
    SetObjectiveCompleted(120)
    SetObjectiveCompleted(130)
    SetObjectiveCompleted(140)
    If W05_MQ_101P_006_FlavorCompleted && !W05_MQ_101P_006_FlavorCompleted.IsPlaying()
        W05_MQ_101P_006_FlavorCompleted.Start()
    EndIf
    If IsStageDone(1000) && !IsStageDone(1450)
        SetStage(1450)
    EndIf
EndFunction

Function Fragment_Stage_1450_Item_00()
    SetObjectiveCompleted(75)
    SetObjectiveCompleted(120)
    SetObjectiveDisplayed(150)
    If W05_MQ_101P_09_BrandingComplete && !W05_MQ_101P_09_BrandingComplete.IsPlaying()
        W05_MQ_101P_09_BrandingComplete.Start()
    EndIf
EndFunction

Function Fragment_Stage_1500_Item_00()
    SetObjectiveCompleted(150)
    SetObjectiveDisplayed(160)
EndFunction

Function Fragment_Stage_1510_Item_00()
    If W05_MQ_101P_010_AssemblyLineScene && !W05_MQ_101P_010_AssemblyLineScene.IsPlaying()
        W05_MQ_101P_010_AssemblyLineScene.Start()
    EndIf
EndFunction

Function Fragment_Stage_1600_Item_00()
    SetObjectiveCompleted(160)
    ObjectReference conveyorRef = Alias_ConveyorBelt.GetReference()
    ObjectReference bottlesRef = Alias_ConveyorBottles.GetReference()
    ObjectReference audioRef = Alias_AudioConveyor.GetReference()
    If conveyorRef
        conveyorRef.Enable()
    EndIf
    If bottlesRef
        bottlesRef.Enable()
    EndIf
    If audioRef
        audioRef.Enable()
    EndIf
    If W05_MQ_101P_011_CasesScene && !W05_MQ_101P_011_CasesScene.IsPlaying()
        W05_MQ_101P_011_CasesScene.Start()
    EndIf
    If !IsStageDone(1700) && !IsStageDone(1610)
        SetStage(1610)
    EndIf
EndFunction

Function Fragment_Stage_1610_Item_00()
    B21:QuestObjects.Refresh(Self)
    SetObjectiveCompleted(150)
    SetObjectiveDisplayed(170)
    ObjectReference vaccineRef = NukaColaVaccine_QuestObject.GetReference()
    If vaccineRef
        vaccineRef.Enable()
    EndIf
EndFunction

Function Fragment_Stage_1700_Item_00()
    SetObjectiveCompleted(170)
    SetObjectiveDisplayed(180)
    SetObjectiveDisplayed(190)
    ; Stage 1750 carries the mid-quest XP/caps (B21:QuestRewards); FO76 granted it server side.
    If !IsStageDone(1750)
        SetStage(1750)
    EndIf
    ; FO76's server closes a finished quest. Left running, this one makes Paige ask about Aubrie again instead of taking the vaccine.
    If W05_MQ_101P_B && W05_MQ_101P_B.IsStageDone(9000)
        W05_MQ_101P_B.Stop()
    EndIf
EndFunction

Function Fragment_Stage_1800_Item_00()
    SetObjectiveCompleted(180)
    If IsStageDone(1900) && !IsStageDone(2000)
        SetStage(2000)
    EndIf
EndFunction

Function Fragment_Stage_1810_Item_00()
    Actor playerRef = Alias_currentPlayer.GetActorReference()
    If playerRef
        playerRef.AddItem(Caps001, 50, False)
    EndIf
EndFunction

Function Fragment_Stage_1820_Item_00()
    Actor playerRef = Alias_currentPlayer.GetActorReference()
    If playerRef
        playerRef.AddItem(Caps001, 50, False)
    EndIf
EndFunction

Function Fragment_Stage_1900_Item_00()
    SetObjectiveCompleted(190)
    If IsStageDone(1800) && !IsStageDone(2000)
        SetStage(2000)
    EndIf
EndFunction

Function Fragment_Stage_1910_Item_00()
    Actor playerRef = Alias_currentPlayer.GetActorReference()
    If playerRef
        playerRef.AddItem(Caps001, 50, False)
    EndIf
EndFunction

Function Fragment_Stage_1920_Item_00()
    Actor playerRef = Alias_currentPlayer.GetActorReference()
    If playerRef
        playerRef.AddItem(Caps001, 50, False)
    EndIf
EndFunction

Function Fragment_Stage_2000_Item_00()
    SetObjectiveCompleted(180)
    SetObjectiveCompleted(190)
    SetObjectiveDisplayed(200)
EndFunction

Function Fragment_Stage_9000_Item_00()
    SetObjectiveCompleted(200)
    ObjectReference playerRef = Alias_currentPlayer.GetReference()
    W05_MQ_102P_QuestStartKeyword.SendStoryEvent(None, playerRef, playerRef)
    ; Nothing else closes a finished quest in FO4; left running it keeps holding its people.
    Stop()
EndFunction
