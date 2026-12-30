Function Fragment_Stage_0001_Item_00()
    ; FO76 instanced-participant initialization has no local FO4 world mutation.
    Return
EndFunction

Function Fragment_Stage_0002_Item_00()
    ; FO76 instanced-participant shutdown has no local FO4 world mutation.
    Return
EndFunction

Function Fragment_Stage_0011_Item_00()
    ; FO76 participant bookkeeping has no single-player FO4 equivalent.
    Return
EndFunction

Function Fragment_Stage_0012_Item_00()
    ChangeRaRaOpinion(-1.0)
EndFunction

Function Fragment_Stage_0013_Item_00()
    ChangeRaRaOpinion(1.0)
EndFunction

Function Fragment_Stage_0014_Item_00()
    ChangeRaRaOpinion(-1.0)
EndFunction

Function Fragment_Stage_0015_Item_00()
    ChangeRaRaOpinion(1.0)
EndFunction

Function Fragment_Stage_0016_Item_00()
    ChangeRaRaOpinion(-1.0)
EndFunction

Function Fragment_Stage_0017_Item_00()
    ChangeRaRaOpinion(-1.0)
EndFunction

Function Fragment_Stage_0018_Item_00()
    ChangeRaRaOpinion(-1.0)
EndFunction

Function Fragment_Stage_0019_Item_00()
    ChangeRaRaOpinion(-1.0)
EndFunction

Function Fragment_Stage_0020_Item_00()
    ChangeRaRaOpinion(-1.0)
EndFunction

Function Fragment_Stage_0021_Item_00()
    ChangeRaRaOpinion(-1.0)
EndFunction

Function Fragment_Stage_0022_Item_00()
    ChangeRaRaOpinion(-1.0)
EndFunction

Function Fragment_Stage_0023_Item_00()
    ChangeRaRaOpinion(1.0)
EndFunction

Function Fragment_Stage_0024_Item_00()
    ; FO76 participant bookkeeping has no single-player FO4 equivalent.
    Return
EndFunction

Function Fragment_Stage_0025_Item_00()
    ChangeRaRaOpinion(-1.0)
EndFunction

Function Fragment_Stage_0026_Item_00()
    ChangeRaRaOpinion(1.0)
EndFunction

Function Fragment_Stage_0027_Item_00()
    ChangeRaRaOpinion(1.0)
EndFunction

Function Fragment_Stage_0028_Item_00()
    ChangeRaRaOpinion(-1.0)
EndFunction

Function Fragment_Stage_0100_Item_00()
    Actor player = Game.GetPlayer()
    player.SetValue(W05_MQR_202P_TempRaRaRelationshipValue, player.GetValue(W05_MQR_RaRaRelationshipValue))
    SetObjectiveDisplayed(100)
EndFunction

Function Fragment_Stage_0200_Item_00()
    If IsObjectiveDisplayed(100) && !IsObjectiveCompleted(100)
        SetObjectiveCompleted(100, True)
    EndIf
    SetObjectiveDisplayed(200)
EndFunction

Function Fragment_Stage_0300_Item_00()
    If IsObjectiveDisplayed(200) && !IsObjectiveCompleted(200)
        SetObjectiveCompleted(200, True)
    EndIf
    SetObjectiveDisplayed(300)
EndFunction

Function Fragment_Stage_0301_Item_00()
    If IsStageDone(310)
        Return
    EndIf
    SetObjectiveDisplayed(310)
    If Alias_InitialRobots != None
        Alias_InitialRobots.EnableAll()
        If Alias_InitialRobots.GetCount() == 0 && !IsStageDone(310)
            SetStage(310)
        EndIf
    ElseIf !IsStageDone(310)
        SetStage(310)
    EndIf
EndFunction

Function Fragment_Stage_0310_Item_00()
    If IsObjectiveDisplayed(300) && !IsObjectiveCompleted(300)
        SetObjectiveCompleted(300, True)
    EndIf
    If IsObjectiveDisplayed(310) && !IsObjectiveCompleted(310)
        SetObjectiveCompleted(310, True)
    EndIf
    Actor raRaRef = Alias_RaRa.GetActorReference()

    If raRaRef != None && W05_MQR_202P_RaRaVent_0310_ExitVent != None && !W05_MQR_202P_RaRaVent_0310_ExitVent.IsPlaying()
        W05_MQR_202P_RaRaVent_0310_ExitVent.Start()
        W05_MQR_202P_QuestScript controller = (Self as Quest) as W05_MQR_202P_QuestScript
        If controller != None
            controller.MoveRaRaToExitVent(controller.RaRaVent0310Exit, W05_MQR_202P_RaRaVent_0310_ExitVent)
        EndIf
    EndIf
EndFunction

Function Fragment_Stage_0400_Item_00()
    SetObjectiveDisplayed(400)
EndFunction

Function Fragment_Stage_0500_Item_00()
    If IsObjectiveDisplayed(400) && !IsObjectiveCompleted(400)
        SetObjectiveCompleted(400, True)
    EndIf
    SetObjectiveDisplayed(500)
EndFunction

Function Fragment_Stage_0550_Item_00()
    If !IsStageDone(600)
        SetStage(600)
    EndIf
EndFunction

Function Fragment_Stage_0600_Item_00()
    If IsObjectiveDisplayed(500) && !IsObjectiveCompleted(500)
        SetObjectiveCompleted(500, True)
    EndIf
    SetObjectiveDisplayed(600)
EndFunction

Function Fragment_Stage_0605_Item_00()
    Actor raRaRef = Alias_RaRa.GetActorReference()

    If raRaRef != None
        raRaRef.EvaluatePackage()
    EndIf
EndFunction

Function Fragment_Stage_0610_Item_00()
    If IsObjectiveDisplayed(600) && !IsObjectiveCompleted(600)
        SetObjectiveCompleted(600, True)
    EndIf
    Actor raRaRef = Alias_RaRa.GetActorReference()

    If raRaRef != None
        raRaRef.EvaluatePackage()
    EndIf
EndFunction

Function Fragment_Stage_0620_Item_00()
    ; The Sector Alpha robots start disabled under this enable parent, and the scene waits for their deaths (630).
    ObjectReference robotsEnableMarker = Alias_SectorAlphaRobotsEnableMarker.GetReference()
    If robotsEnableMarker != None
        robotsEnableMarker.Enable()
    EndIf
    SetObjectiveDisplayed(620)
    If Alias_RobotsDoor01 == None || Alias_RobotsDoor01.GetCount() == 0
        If !IsStageDone(630)
            SetStage(630)
        EndIf
    EndIf
EndFunction

Function Fragment_Stage_0630_Item_00()
    If IsObjectiveDisplayed(620) && !IsObjectiveCompleted(620)
        SetObjectiveCompleted(620, True)
    EndIf
    DefaultQuestEncounterWaveScript waveController = (Self as Quest) as DefaultQuestEncounterWaveScript

    If waveController != None
        waveController.StartLocalEncounterWave(0)
    EndIf
EndFunction

Function Fragment_Stage_0650_Item_00()
    ObjectReference sectorAlphaDoor

    If Alias_SectorAlphaDoor01 != None
        sectorAlphaDoor = Alias_SectorAlphaDoor01.GetReference()
    EndIf
    If sectorAlphaDoor != None
        sectorAlphaDoor.Lock(False)
        sectorAlphaDoor.SetOpen(True)
    EndIf
EndFunction

Function Fragment_Stage_0700_Item_00()
    SetObjectiveDisplayed(700)
EndFunction

Function Fragment_Stage_0750_Item_00()
    If IsObjectiveDisplayed(700) && !IsObjectiveCompleted(700)
        SetObjectiveCompleted(700, True)
    EndIf
    ObjectReference securityRoomDoor

    If Alias_SectorAlphaDoor02 != None
        securityRoomDoor = Alias_SectorAlphaDoor02.GetReference()
    EndIf
    If securityRoomDoor != None
        securityRoomDoor.Lock(False)
        securityRoomDoor.SetOpen(True)
    EndIf
EndFunction

Function Fragment_Stage_0800_Item_00()
    Actor raRaRef = Alias_RaRa.GetActorReference()

    SetObjectiveDisplayed(800)
    If raRaRef != None && W05_MQR_202P_RaRaVent_0800_EnterAndExitVent != None && !W05_MQR_202P_RaRaVent_0800_EnterAndExitVent.IsPlaying()
        W05_MQR_202P_RaRaVent_0800_EnterAndExitVent.Start()
    EndIf
EndFunction

Function Fragment_Stage_0900_Item_00()
    If IsObjectiveDisplayed(800) && !IsObjectiveCompleted(800)
        SetObjectiveCompleted(800, True)
    EndIf
    SetObjectiveDisplayed(900)
EndFunction

Function Fragment_Stage_0910_Item_00()
    If IsObjectiveDisplayed(900) && !IsObjectiveCompleted(900)
        SetObjectiveCompleted(900, True)
    EndIf
    Actor raRaRef = Alias_RaRa.GetActorReference()

    If raRaRef != None
        raRaRef.EvaluatePackage()
    EndIf
EndFunction

Function Fragment_Stage_0920_Item_00()
    SetObjectiveDisplayed(920)
EndFunction

Function Fragment_Stage_0930_Item_00()
    ChangeRaRaOpinion(1.0)
    If IsObjectiveDisplayed(920) && !IsObjectiveCompleted(920)
        SetObjectiveCompleted(920, True)
    EndIf
    If W05_MQR_202P_RaRa_004C_SnackEnd != None && !W05_MQR_202P_RaRa_004C_SnackEnd.IsPlaying()
        W05_MQR_202P_RaRa_004C_SnackEnd.Start()
    EndIf
EndFunction

Function Fragment_Stage_0940_Item_00()
    If IsObjectiveDisplayed(900) && !IsObjectiveCompleted(900)
        SetObjectiveCompleted(900, True)
    EndIf
    If IsObjectiveDisplayed(920) && !IsObjectiveCompleted(920)
        SetObjectiveDisplayed(920, False)
    EndIf
    SetObjectiveDisplayed(940)
    SetObjectiveCompleted(940)
    If W05_MQR_202P_RaRa_004C_SnackEnd != None && !W05_MQR_202P_RaRa_004C_SnackEnd.IsPlaying()
        W05_MQR_202P_RaRa_004C_SnackEnd.Start()
    EndIf
EndFunction

Function Fragment_Stage_0970_Item_00()
    Actor raRaRef = Alias_RaRa.GetActorReference()

    SetObjectiveDisplayed(970)
    If raRaRef != None
        raRaRef.EvaluatePackage()
    EndIf
EndFunction

Function Fragment_Stage_1000_Item_00()
    If IsObjectiveDisplayed(970) && !IsObjectiveCompleted(970)
        SetObjectiveCompleted(970, True)
    EndIf
    SetObjectiveDisplayed(1000)
EndFunction

Function Fragment_Stage_1010_Item_00()
    If IsObjectiveDisplayed(1000) && !IsObjectiveCompleted(1000)
        SetObjectiveCompleted(1000, True)
    EndIf
    Actor raRaRef = Alias_RaRa.GetActorReference()

    If raRaRef != None
        raRaRef.EvaluatePackage()
    EndIf
EndFunction

Function Fragment_Stage_1017_Item_00()
    ObjectReference powerArmor
    ObjectReference powerArmorHelmet

    If Alias_PowerArmor != None
        powerArmor = Alias_PowerArmor.GetReference()
    EndIf
    If Alias_PowerArmorHelmet != None
        powerArmorHelmet = Alias_PowerArmorHelmet.GetReference()
    EndIf
    If powerArmor != None && powerArmor.IsDisabled()
        powerArmor.Enable()
    EndIf
    If powerArmorHelmet != None && powerArmorHelmet.IsDisabled()
        powerArmorHelmet.Enable()
    EndIf
    If W05_MQR_202P_PA_SectorAlphaKeycard != None && !W05_MQR_202P_PA_SectorAlphaKeycard.IsPlaying()
        W05_MQR_202P_PA_SectorAlphaKeycard.Start()
    EndIf
EndFunction

Function Fragment_Stage_1020_Item_00()
    If IsObjectiveDisplayed(1000) && !IsObjectiveCompleted(1000)
        SetObjectiveCompleted(1000, True)
    EndIf
    Actor raRaRef = Alias_RaRa.GetActorReference()

    If raRaRef != None
        raRaRef.EvaluatePackage()
    EndIf
EndFunction

Function Fragment_Stage_1100_Item_00()
    SetObjectiveDisplayed(1100)
EndFunction

Function Fragment_Stage_1150_Item_00()
    If IsObjectiveDisplayed(1100) && !IsObjectiveCompleted(1100)
        SetObjectiveCompleted(1100, True)
    EndIf
    ; One turret of the second group is a wreck from the start. The death counter waits for every member of the group.
    Int turret = Alias_Turrets02.GetCount()
    While turret > 0
        turret -= 1
        Actor wreck = Alias_Turrets02.GetAt(turret) as Actor
        If wreck != None && wreck.IsDead()
            Alias_Turrets02.RemoveRef(wreck)
        EndIf
    EndWhile
    ObjectReference sectorBravoDoor

    If Alias_SectorBravoEntranceDoor != None
        sectorBravoDoor = Alias_SectorBravoEntranceDoor.GetReference()
    EndIf
    If sectorBravoDoor != None
        sectorBravoDoor.Lock(False)
        sectorBravoDoor.SetOpen(True)
    EndIf
EndFunction

Function Fragment_Stage_1210_Item_00()
    SetObjectiveDisplayed(1200)
    If Alias_Turrets01 != None
        Alias_Turrets01.EnableAll()
        If Alias_Turrets01.GetCount() == 0 && !IsStageDone(1215)
            SetStage(1215)
        EndIf
    ElseIf !IsStageDone(1215)
        SetStage(1215)
    EndIf
EndFunction

Function Fragment_Stage_1220_Item_00()
    If Alias_Turrets02 != None
        Alias_Turrets02.EnableAll()
        If Alias_Turrets02.GetCount() == 0 && !IsStageDone(1225)
            SetStage(1225)
        EndIf
    ElseIf !IsStageDone(1225)
        SetStage(1225)
    EndIf
EndFunction

Function Fragment_Stage_1300_Item_00()
    If IsObjectiveDisplayed(1200) && !IsObjectiveCompleted(1200)
        SetObjectiveCompleted(1200, True)
    EndIf
    Actor raRaRef = Alias_RaRa.GetActorReference()

    SetObjectiveDisplayed(1300)
    If raRaRef != None
        raRaRef.EvaluatePackage()
    EndIf
EndFunction

Function Fragment_Stage_1400_Item_00()
    If IsObjectiveDisplayed(1300) && !IsObjectiveCompleted(1300)
        SetObjectiveCompleted(1300, True)
    EndIf
    SetObjectiveDisplayed(1400)
EndFunction

Function Fragment_Stage_1500_Item_00()
    If IsObjectiveDisplayed(1400) && !IsObjectiveCompleted(1400)
        SetObjectiveCompleted(1400, True)
    EndIf
    Actor raRaRef = Alias_RaRa.GetActorReference()
    Actor playerRef = Game.GetPlayer()

    ; Ra-Ra's hand-off lines give the Sector Charlie keycard and her note; the Charlie reader is the only way on.
    If W05_MQR_202P_SectorCharlieKeycard != None && playerRef.GetItemCount(W05_MQR_202P_SectorCharlieKeycard) == 0
        playerRef.AddItem(W05_MQR_202P_SectorCharlieKeycard, 1)
    EndIf
    If W05_MQR_202P_VentNote != None && playerRef.GetItemCount(W05_MQR_202P_VentNote) == 0
        playerRef.AddItem(W05_MQR_202P_VentNote, 1)
    EndIf
    ObjectReference toyRef = Alias_Toy.GetReference()
    If toyRef != None
        toyRef.Enable()
    EndIf

    SetObjectiveDisplayed(1500)
    If raRaRef != None && W05_MQR_202P_RaRaVent_1500_PeekSequence != None && !W05_MQR_202P_RaRaVent_1500_PeekSequence.IsPlaying()
        W05_MQR_202P_RaRaVent_1500_PeekSequence.Start()
    EndIf
EndFunction

Function Fragment_Stage_1510_Item_00()
    SetObjectiveDisplayed(1510)
EndFunction

Function Fragment_Stage_1511_Item_00()
    W05_MQR_202P_QuestScript controller = (Self as Quest) as W05_MQR_202P_QuestScript
    If controller != None
        controller.DropEarlyPulseGrenade()
    EndIf
EndFunction

Function Fragment_Stage_1520_Item_00()
    If IsObjectiveDisplayed(1500) && !IsObjectiveCompleted(1500)
        SetObjectiveCompleted(1500, True)
    EndIf
    ObjectReference robotsEnableMarker

    If Alias_SectorCharlieRobotsEnableMarker != None
        robotsEnableMarker = Alias_SectorCharlieRobotsEnableMarker.GetReference()
    EndIf
    If robotsEnableMarker != None
        robotsEnableMarker.Enable()
    EndIf
    If W05_MQR_202P_PA_SectorCharlieRobots != None && !W05_MQR_202P_PA_SectorCharlieRobots.IsPlaying()
        W05_MQR_202P_PA_SectorCharlieRobots.Start()
    EndIf
    If Alias_RobotsSectorCharlie == None || Alias_RobotsSectorCharlie.GetCount() == 0
        If !IsStageDone(1530)
            SetStage(1530)
        EndIf
    EndIf
EndFunction

Function Fragment_Stage_1530_Item_00()
    If IsObjectiveDisplayed(1510) && !IsObjectiveCompleted(1510)
        SetObjectiveCompleted(1510, True)
    EndIf
    ObjectReference sectorCharlieDoor

    If Alias_SectorCharlieDoor != None
        sectorCharlieDoor = Alias_SectorCharlieDoor.GetReference()
    EndIf
    If sectorCharlieDoor != None
        sectorCharlieDoor.Lock(False)
        sectorCharlieDoor.SetOpen(True)
    EndIf
EndFunction

Function Fragment_Stage_1600_Item_00()
    DefaultQuestEncounterWaveScript waveController = (Self as Quest) as DefaultQuestEncounterWaveScript
    W05_MQR_202P_QuestScript bossVentController = (Self as Quest) as W05_MQR_202P_QuestScript

    SetObjectiveDisplayed(1600)
    If waveController != None
        waveController.StartLocalEncounterWave(1)
    EndIf
    If bossVentController != None
        bossVentController.StartBossVentCycle()
    EndIf
EndFunction

Function Fragment_Stage_1610_Item_00()
    SetObjectiveDisplayed(1610)
EndFunction

Function Fragment_Stage_1650_Item_00()
    If IsObjectiveDisplayed(1600) && !IsObjectiveCompleted(1600)
        SetObjectiveCompleted(1600, True)
    EndIf
    Actor raRaRef = Alias_RaRa.GetActorReference()

    If raRaRef != None && W05_MQR_202P_RaRaVent_1650_ExitVent != None && !W05_MQR_202P_RaRaVent_1650_ExitVent.IsPlaying()
        W05_MQR_202P_RaRaVent_1650_ExitVent.Start()
    EndIf
EndFunction

Function Fragment_Stage_1700_Item_00()
    SetObjectiveDisplayed(1700)
EndFunction

Function Fragment_Stage_1800_Item_00()
    ; Meg and the later raider quests read the lasting value, so it has to be set before her first line.
    Actor player = Game.GetPlayer()
    player.SetValue(W05_MQR_RaRaRelationshipValue, player.GetValue(W05_MQR_202P_TempRaRaRelationshipValue))
    player.SetValue(W05_MQR_202P_RaRaRescuedValue, 1.0)
    If IsObjectiveDisplayed(1700) && !IsObjectiveCompleted(1700)
        SetObjectiveCompleted(1700, True)
    EndIf
    SetObjectiveDisplayed(1800)
EndFunction

Function Fragment_Stage_1810_Item_00()
    ; FO76 account reputation mutation is intentionally omitted.
    If !IsStageDone(9000)
        SetStage(9000)
    EndIf
EndFunction

Function Fragment_Stage_1811_Item_00()
    ; FO76 account reputation mutation is intentionally omitted.
    If !IsStageDone(9000)
        SetStage(9000)
    EndIf
EndFunction

Function Fragment_Stage_9000_Item_00()
    ; TODO(recipes): FO76 teaches co_mod_PowerArmor_t51_Helmet_Material_Paint_SteelMill at this stage (Server76 2026-10-09). Tales leaves quest-only recipes ungated today; teach them here once recipes are learn-gated.
    If IsObjectiveDisplayed(1800) && !IsObjectiveCompleted(1800)
        SetObjectiveCompleted(1800, True)
    EndIf
    ObjectReference playerRef

    If Alias_currentPlayer != None
        playerRef = Alias_currentPlayer.GetReference()
    EndIf
    If playerRef == None
        playerRef = Game.GetPlayer()
    EndIf
    If W05_MQR_203P_QuestStart_Keyword != None && playerRef != None
        W05_MQR_203P_QuestStart_Keyword.SendStoryEvent(None, playerRef, playerRef)
    EndIf
    ; Nothing else closes a finished quest in FO4; left running it keeps holding its people.
    Stop()
EndFunction

Function Fragment_Stage_9999_Item_00()
    Stop()
EndFunction

; She starts at 2 and treats the player as a friend from 5 (W05_MQR_RaRaRelationship_Med_Global).
Function ChangeRaRaOpinion(Float afChange)
    Game.GetPlayer().ModValue(W05_MQR_202P_TempRaRaRelationshipValue, afChange)
EndFunction
