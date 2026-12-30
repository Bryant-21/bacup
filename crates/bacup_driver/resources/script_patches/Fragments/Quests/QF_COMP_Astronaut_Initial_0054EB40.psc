Function Fragment_Stage_0100_Item_00()
    SetStageOnce(200)
EndFunction

Function Fragment_Stage_0200_Item_00()
    DisplayObjectiveOnce(100)
EndFunction

Function Fragment_Stage_0225_Item_00()
    CompleteObjectiveOnce(100)
    Actor player = GetPlayerActor()
    ; INFO 55F671 and the player's InventoryManagementC both require a plain Stimpak.
    If player && Stimpak && player.GetItemCount(Stimpak) > 0
        SetStageOnce(230)
    Else
        ; Stage 229 tracks this specific reference, created at the flight recorder marker.
        ObjectReference questStimpak = Alias_Stimpak.GetReference()
        ObjectReference bunkerSafe = Alias_Safe.GetReference()
        If questStimpak && bunkerSafe && !IsStageDone(229) && !questStimpak.GetContainer()
            bunkerSafe.AddItem(questStimpak, 1, True)
        EndIf
        SetStageOnce(224)
        DisplayObjectiveOnce(225)
    EndIf
EndFunction

Function Fragment_Stage_0226_Item_00()
    ObjectReference medStash = Alias_MedStash.GetReference()
    If medStash && Stimpak && medStash.GetItemCount(Stimpak) <= 0
        SetStageOnce(227)
    EndIf
EndFunction

Function Fragment_Stage_0230_Item_00()
    CompleteObjectiveOnce(225)
    DisplayObjectiveOnce(230)
EndFunction

Function Fragment_Stage_0300_Item_00()
    CompleteObjectiveOnce(100)
EndFunction

Function Fragment_Stage_0305_Item_00()
    Game.GetPlayer().SetValue(AV_PlayerGave_MedKit, 1.0)
    Actor player = GetPlayerActor()
    If player
        RemoveOneStimpak(player)
    EndIf
    CompleteObjectiveOnce(100)
    CompleteObjectiveOnce(225)
    CompleteObjectiveOnce(230)
    DisplayObjectiveOnce(305)
EndFunction

Function Fragment_Stage_1000_Item_00()
    CompleteObjectiveOnce(305)
    DisplayObjectiveOnce(1000)
EndFunction

Function Fragment_Stage_1190_Item_00()
    CompleteObjectiveOnce(1000)
    CompleteObjectiveOnce(1100)
    DisplayObjectiveOnce(1190)
    If ALLY_Astronaut_Scene_Intro_RecorderScene && !ALLY_Astronaut_Scene_Intro_RecorderScene.IsPlaying()
        ALLY_Astronaut_Scene_Intro_RecorderScene.Start()
    EndIf
    ; FO76 ran the flight recorder download on a hollowed timer; nothing else sets 1191,
    ; and the collect activator (DefaultAliasOnActivateC) requires it. Two minutes per the
    ; quest's documented download countdown.
    StartTimer(120.0, 1191)
    If COMP_Keyword_QuestStart_Astronaut_Intro_SpawnQuest != None
        COMP_Keyword_QuestStart_Astronaut_Intro_SpawnQuest.SendStoryEventAndWait()
    EndIf
    ; The spawn quest is not event-scoped, so start it directly when its Story Manager
    ; node declines the keyword event (players report no attackers at this stage).
    If COMP_Quest_Intro_Astronaut_CrashSpawnQuest != None && !COMP_Quest_Intro_Astronaut_CrashSpawnQuest.IsRunning() && !COMP_Quest_Intro_Astronaut_CrashSpawnQuest.IsCompleted()
        COMP_Quest_Intro_Astronaut_CrashSpawnQuest.Start()
    EndIf
EndFunction

Function Fragment_Stage_1191_Item_00()
    CancelTimer(1191)
    CompleteObjectiveOnce(1190)
    DisplayObjectiveOnce(1195)
EndFunction

Function Fragment_Stage_1192_Item_00()
    If !IsStageDone(1191) && ALLY_Astronaut_Scene_Intro_RecorderProcessingScene && !ALLY_Astronaut_Scene_Intro_RecorderProcessingScene.IsPlaying()
        ALLY_Astronaut_Scene_Intro_RecorderProcessingScene.Start()
    EndIf
EndFunction

Function Fragment_Stage_1195_Item_00()
    If COMP_Quest_Intro_Astronaut_CrashSpawnQuest != None && COMP_Quest_Intro_Astronaut_CrashSpawnQuest.IsRunning()
        COMP_Quest_Intro_Astronaut_CrashSpawnQuest.SetStage(9000)
    EndIf
    Actor player = GetPlayerActor()
    ObjectReference flightRecorder = Alias_FlightRecorder.GetReference()
    If player && flightRecorder && flightRecorder.GetContainer() != player
        player.AddItem(flightRecorder, 1)
    EndIf
    If player && COMP_AV_Astronaut_Intro_PlayerCollectedFlightRecorder
        player.SetValue(COMP_AV_Astronaut_Intro_PlayerCollectedFlightRecorder, 1.0)
    EndIf
    CompleteObjectiveOnce(1195)
    SetStageOnce(1200)
EndFunction

Function Fragment_Stage_1200_Item_00()
    DisplayObjectiveOnce(1200)
EndFunction

Function Fragment_Stage_1290_Item_00()
    CompleteObjectiveOnce(1200)
EndFunction

Function Fragment_Stage_1300_Item_00()
    If !IsRunning() || IsCompleted() || GetStage() >= 2000
        Return
    EndIf
    ReferenceAlias holdingAlias = GetAlias(36) as ReferenceAlias
    If Alias_USSABot && Alias_XMarker_Spawn_Assaultron && holdingAlias
        Actor robot = Alias_USSABot.GetActorReference()
        ObjectReference spawnMarker = Alias_XMarker_Spawn_Assaultron.GetReference()
        ObjectReference holdingMarker = holdingAlias.GetReference()
        If robot && spawnMarker && holdingMarker && !robot.IsDead() && !robot.IsInCombat()
            Cell holdingCell = holdingMarker.GetParentCell()
            If holdingCell && robot.GetParentCell() == holdingCell
                robot.MoveTo(spawnMarker)
                robot.Enable()
                robot.EvaluatePackage()
            EndIf
        EndIf
    EndIf
    CompleteObjectiveOnce(1200)
    DisplayObjectiveOnce(1300)
EndFunction

Function Fragment_Stage_1310_Item_00()
    Actor player = GetPlayerActor()
    If player && AV_PlayerKnows_BlueSunset
        player.SetValue(AV_PlayerKnows_BlueSunset, 1.0)
    EndIf
EndFunction

Function Fragment_Stage_1330_Item_00()
    ; The Charisma payment line answers "Here." - the documented payout is 50 pre-War money.
    Actor player = GetPlayerActor()
    If player && Money
        player.AddItem(Money, 50)
    EndIf
EndFunction

Function Fragment_Stage_1350_Item_00()
    Actor player = GetPlayerActor()
    Actor robot = Alias_USSABot.GetActorReference()
    If !robot || robot.IsDead()
        Return
    EndIf
    If Alias_Actor_Assaultron_Invulnerable.GetActorReference() == robot
        Alias_Actor_Assaultron_Invulnerable.Clear()
    EndIf
    If COMP_Astronaut_Intro_AssaultronEnemyFaction
        robot.AddToFaction(COMP_Astronaut_Intro_AssaultronEnemyFaction)
    EndIf
    If player
        robot.StartCombat(player)
    EndIf
EndFunction

Function Fragment_Stage_1380_Item_00()
    SetStageOnce(2000)
EndFunction

Function Fragment_Stage_1385_Item_00()
    Actor player = GetPlayerActor()
    If player && EncryptionKey && player.GetItemCount(EncryptionKey) <= 0
        Actor robot = Alias_USSABot.GetActorReference()
        If robot && robot.GetItemCount(EncryptionKey) > 0
            robot.RemoveItem(EncryptionKey, 1, True, player)
        Else
            player.AddItem(EncryptionKey, 1)
        EndIf
    EndIf
    SetStageOnce(2000)
EndFunction

Function Fragment_Stage_1390_Item_00()
    SetStageOnce(1385)
EndFunction

Function Fragment_Stage_2000_Item_00()
    CompleteObjectiveOnce(1300)
    DisplayObjectiveOnce(2001)
EndFunction

Function Fragment_Stage_3000_Item_00()
    ; TODO(recipes): FO76 teaches RecipeAstronaut at this stage (Server76 2026-10-09). Tales leaves quest-only recipes ungated today; teach them here once recipes are learn-gated.
    CompleteObjectiveOnce(2000)
    CompleteObjectiveOnce(2001)
    DisplayObjectiveOnce(3000)
EndFunction

Function Fragment_Stage_3500_Item_00()
    CompleteObjectiveOnce(3000)
    SetStageOnce(9000)
EndFunction

Function Fragment_Stage_9000_Item_00()
    CompleteQuest()
    Stop()
EndFunction

Function Fragment_Stage_9990_Item_00()
    FailAllObjectives()
    Stop()
EndFunction

; Speech-check stages whose notes name a bonus amount ("[BONUS +1]", "+2"). AV_ExtraCredit is
; bound only on this script; FO76 read it server side for the ally reward.
Function Fragment_Stage_1010_Item_00()
    AddExtraCredit(1.0)
EndFunction

Function Fragment_Stage_1020_Item_00()
    AddExtraCredit(1.0)
EndFunction

Function Fragment_Stage_1340_Item_00()
    AddExtraCredit(2.0)
EndFunction

Function Fragment_Stage_2010_Item_00()
    AddExtraCredit(1.0)
EndFunction

Function AddExtraCredit(Float amount)
    Actor player = GetPlayerActor()
    If player && AV_ExtraCredit
        player.ModValue(AV_ExtraCredit, amount)
    EndIf
EndFunction

; Section headers, *RESTORE debug stages, FO76 instance load/shutdown, OBSOLETE med-kit
; stages and conversation markers with no recorded effect (unnamed "[Reward Bonus]",
; camp payment 2020/2030 with no amount on record): bound by VMAD, nothing to reproduce.
Function Fragment_Stage_0050_Item_00()
EndFunction

Function Fragment_Stage_0060_Item_00()
EndFunction

Function Fragment_Stage_0099_Item_00()
EndFunction

Function Fragment_Stage_0199_Item_00()
EndFunction

Function Fragment_Stage_0250_Item_00()
EndFunction

Function Fragment_Stage_0320_Item_00()
EndFunction

Function Fragment_Stage_0330_Item_00()
EndFunction

Function Fragment_Stage_0340_Item_00()
EndFunction

Function Fragment_Stage_0345_Item_00()
EndFunction

Function Fragment_Stage_0350_Item_00()
EndFunction

Function Fragment_Stage_0351_Item_00()
EndFunction

Function Fragment_Stage_0999_Item_00()
EndFunction

Function Fragment_Stage_1351_Item_00()
EndFunction

Function Fragment_Stage_1360_Item_00()
EndFunction

Function Fragment_Stage_1400_Item_00()
EndFunction

Function Fragment_Stage_1490_Item_00()
EndFunction

Function Fragment_Stage_1495_Item_00()
EndFunction

Function Fragment_Stage_2020_Item_00()
EndFunction

Function Fragment_Stage_2030_Item_00()
EndFunction

Function Fragment_Stage_2900_Item_00()
EndFunction

Function Fragment_Stage_8999_Item_00()
EndFunction

Event OnTimer(Int aiTimerID)
    If aiTimerID == 1191 && IsRunning() && IsStageDone(1190)
        SetStageOnce(1191)
    EndIf
EndEvent

Actor Function GetPlayerActor()
    Actor player = Alias_Player.GetActorReference()
    If !player
        player = Game.GetPlayer()
        If player
            Alias_Player.ForceRefIfEmpty(player)
        EndIf
    EndIf
    Return player
EndFunction

Function SetStageOnce(Int stage)
    If !IsStageDone(stage)
        SetStage(stage)
    EndIf
EndFunction

Function DisplayObjectiveOnce(Int objective)
    If !IsObjectiveDisplayed(objective) && !IsObjectiveCompleted(objective) && !IsObjectiveFailed(objective)
        SetObjectiveDisplayed(objective)
    EndIf
EndFunction

Function CompleteObjectiveOnce(Int objective)
    If IsObjectiveDisplayed(objective) && !IsObjectiveCompleted(objective) && !IsObjectiveFailed(objective)
        SetObjectiveCompleted(objective)
    EndIf
EndFunction

Function RemoveOneStimpak(Actor player)
    If Stimpak && player.GetItemCount(Stimpak) > 0
        player.RemoveItem(Stimpak, 1, True)
    ElseIf DilutedStimpak && player.GetItemCount(DilutedStimpak) > 0
        player.RemoveItem(DilutedStimpak, 1, True)
    ElseIf SuperStimpak && player.GetItemCount(SuperStimpak) > 0
        player.RemoveItem(SuperStimpak, 1, True)
    EndIf
EndFunction
