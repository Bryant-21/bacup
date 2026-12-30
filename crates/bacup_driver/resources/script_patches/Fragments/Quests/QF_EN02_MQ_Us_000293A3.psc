Function EN02_MarkPlayer(ReferenceAlias akAlias)
    Actor playerRef = Game.GetPlayer()
    If akAlias != None && playerRef != None && akAlias.GetRef() != playerRef
        akAlias.ForceRefTo(playerRef)
    EndIf
EndFunction

; MODUS' tape, the decrypter instructions and the uplink module are created in a holding cell no player can enter;
; FO76's server moved each one to the player when its dispenser was used.
Function EN02_GiveAliasItem(ReferenceAlias akItemAlias)
    Actor playerRef = Game.GetPlayer()
    ObjectReference itemRef = akItemAlias.GetRef()
    If playerRef != None && itemRef != None && playerRef.GetItemCount(itemRef.GetBaseObject()) <= 0
        playerRef.AddItem(itemRef, 1, False)
    EndIf
EndFunction

Function EN02_TakeAliasItem(ReferenceAlias akItemAlias)
    Actor playerRef = Game.GetPlayer()
    ObjectReference itemRef = akItemAlias.GetRef()
    If playerRef != None && itemRef != None
        Form itemBase = itemRef.GetBaseObject()
        If itemBase != None && playerRef.GetItemCount(itemBase) > 0
            playerRef.RemoveItem(itemBase, 1, True, None)
        EndIf
    EndIf
EndFunction

Function Fragment_Stage_0400_Item_00()
    Actor playerRef = Game.GetPlayer()
    If playerRef != None
        If EN02_JoinedEnclaveValue != None
            playerRef.SetValue(EN02_JoinedEnclaveValue, 1.0)
        EndIf
        If EnclaveFaction != None && !playerRef.IsInFaction(EnclaveFaction)
            playerRef.AddToFaction(EnclaveFaction)
        EndIf
    EndIf
    SetObjectiveCompleted(360, True)
    CompleteQuest()
    If playerRef != None
        If EN05_Basic != None && EN05_Basic.IsCompleted()
            If EN05_FinishedBasicEarly != None
                playerRef.SetValue(EN05_FinishedBasicEarly, 1.0)
            EndIf
            If EN05_MQ_QuestStartKeyword != None
                EN05_MQ_QuestStartKeyword.SendStoryEvent(None, playerRef, playerRef)
            EndIf
        ElseIf EN05_IntroMisc_QuestStartKeyword != None
            EN05_IntroMisc_QuestStartKeyword.SendStoryEventAndWait(None, playerRef, playerRef)
            If EN05_Basic != None && EN05_Basic.IsRunning() && EN05_Basic.GetStage() < 4
                EN05_Basic.SetStage(4)
            EndIf
        EndIf
    EndIf
EndFunction

Function Fragment_Stage_0005_Item_00()
    If Alias_currentPlayer.GetRef() == None
        Alias_currentPlayer.ForceRefTo(Game.GetPlayer())
    EndIf
    SetObjectiveDisplayed(5, True, True)
EndFunction

Function Fragment_Stage_0007_Item_00()
    EN02_MQ_Us_0007_IDCardUsed.Start()
EndFunction

Function Fragment_Stage_0008_Item_00()
    If !IsStageDone(9)
        EN02_MQ_Us_Intro.Start()
    EndIf
EndFunction

Function Fragment_Stage_0010_Item_00()
    Actor playerRef = Game.GetPlayer()
    If playerRef != None && EN02_PlayerTriggeredGreetingSceneValue != None
        playerRef.SetValue(EN02_PlayerTriggeredGreetingSceneValue, 1.0)
    EndIf
    If !IsStageDone(9)
        EN02_MQ_Us_Intro.Start()
    EndIf
EndFunction

Function Fragment_Stage_0015_Item_00()
    SetObjectiveCompleted(5, True)
    SetObjectiveDisplayed(20, True, True)
EndFunction

Function Fragment_Stage_0020_Item_00()
    EN02_MarkPlayer(Alias_PlayerCanAccessInitialElevators)
EndFunction

Function Fragment_Stage_0025_Item_00()
    EN02_MQ_Us_Welcome.Start()
EndFunction

Function Fragment_Stage_0030_Item_00()
    SetObjectiveCompleted(20, True)
    SetObjectiveDisplayed(30, True, True)
EndFunction

Function Fragment_Stage_0035_Item_00()
    EN02_MQ_Us_0035_DeconScene.Start()
EndFunction

Function Fragment_Stage_0040_Item_00()
    EN02_MarkPlayer(Alias_PlayerCanActivateCamera)
    SetObjectiveCompleted(30, True)
    SetObjectiveDisplayed(42, True, True)
    EN02_MQ_Us_0040_CollectUniform.Start()
EndFunction

Function Fragment_Stage_0045_Item_00()
    EN02_MQ_Us_0045_CollectUniform.Start()
EndFunction

Function Fragment_Stage_0047_Item_00()
    Alias_PlayerCanCollectUniform.ForceRefTo(Game.GetPlayer())
    SetObjectiveCompleted(42, True)
    SetObjectiveDisplayed(47, True, True)
EndFunction

Function Fragment_Stage_0050_Item_00()
    Actor playerRef = Game.GetPlayer()
    If playerRef != None
        If playerRef.GetValue(EN02_PlayerCollectedUniformValue) <= 0.0
            playerRef.AddItem(LL_Armor_EnclaveUnderarmor, 1, False)
        EndIf
        playerRef.SetValue(EN02_PlayerCollectedUniformValue, 1.0)
        playerRef.SetValue(EN02_PlayerReceivedUniform, 1.0)
    EndIf
    EN02_MarkPlayer(Alias_PlayerCanMeetModus)
    SetObjectiveCompleted(47, True)
    SetObjectiveDisplayed(60, True, True)
    EN02_MQ_Us_0050_ComeToMODUS.Start()
    If !IsStageDone(55)
        SetStage(55)
    EndIf
EndFunction

Function Fragment_Stage_0070_Item_00()
    SetObjectiveCompleted(60, True)
    SetObjectiveDisplayed(90, True, True)
    EN02_MQ_Us_0070_MeetingMODUS.Start()
EndFunction

Function Fragment_Stage_0080_Item_00()
    ObjectReference revealRef = Alias_MODUSRevealManager.GetRef()
    If revealRef != None
        revealRef.Enable(False)
        LC080_MODUSRevealManagerScript manager = revealRef as LC080_MODUSRevealManagerScript
        If manager != None
            manager.StartMODUSRevealClient()
        EndIf
    EndIf
EndFunction

Function Fragment_Stage_0090_Item_00()
    EN02_MarkPlayer(Alias_PlayerProceedToLounge)
    SetObjectiveCompleted(60, True)
    SetObjectiveDisplayed(90, True, True)
    If !IsStageDone(95)
        SetStage(95)
    EndIf
EndFunction

Function Fragment_Stage_0110_Item_00()
    SetObjectiveCompleted(90, True)
    SetObjectiveDisplayed(115, True, False)
    SetObjectiveDisplayed(130, True, True)
    EN02_MQ_Us_0110_LoungeScene.Start()
EndFunction

Function Fragment_Stage_0120_Item_00()
    EN02_MarkPlayer(Alias_PlayerCollectedFood)
    If IsObjectiveDisplayed(115) && !IsObjectiveCompleted(115)
        SetObjectiveCompleted(115, True)
    EndIf
    EN02_MQ_Us_0120_HandscanComplete.Start()
EndFunction

; The refreshments (stage 120) are optional; entering the exam room (stage 140) is what ends "Proceed to the next room".
Function Fragment_Stage_0140_Item_00()
    SetObjectiveCompleted(130, True)
    SetObjectiveDisplayed(140, True, True)
    SetObjectiveDisplayed(145, True, False)
    EN02_MQ_Us_0140_ExamScene.Start()
EndFunction

Function Fragment_Stage_0160_Item_00()
    EN02_MQ_Us_0160_ExamComplete.Start()
EndFunction

Function Fragment_Stage_0170_Item_00()
    SetObjectiveCompleted(140, True)
    SetObjectiveCompleted(145, True)
    ; The questionnaire can still be taken after the talk with MODUS.
    If !IsStageDone(186)
        SetObjectiveDisplayed(170, True, True)
    EndIf
EndFunction

Function Fragment_Stage_0185_Item_00()
    If Alias_ModuleDispenserCloser != None && Alias_ModuleDispenserCloser.GetReference() == None && Alias_ModuleDispenser != None
        ObjectReference dispenser = Alias_ModuleDispenser.GetReference()
        If dispenser != None
            Alias_ModuleDispenserCloser.ForceRefTo(dispenser)
        EndIf
    EndIf
    SetObjectiveDisplayed(185, True, True)
EndFunction

Function Fragment_Stage_0186_Item_00()
    SetObjectiveCompleted(170, True)
EndFunction

Function Fragment_Stage_0187_Item_00()
    SetObjectiveCompleted(140, True)
    SetObjectiveCompleted(145, True)
    SetObjectiveDisplayed(170, True, True)
EndFunction

Function Fragment_Stage_0190_Item_00()
    SetObjectiveCompleted(170, True)
    SetObjectiveDisplayed(190, True, True)
EndFunction

Function Fragment_Stage_0200_Item_00()
    EN02_GiveAliasItem(Alias_MODUSHolotape)
    EN02_MarkPlayer(Alias_PlayerCanUploadTape)
    SetObjectiveCompleted(185, True)
    SetObjectiveCompleted(190, True)
    SetObjectiveDisplayed(210, True, True)
    EN02_MQ_Us_200_ToSugarGrove.Start()
EndFunction

Function Fragment_Stage_0230_Item_00()
    EN02_TakeAliasItem(Alias_MODUSHolotape)
    Utility.Wait(1.0)
    If !IsStageDone(240)
        SetStage(240)
    EndIf
EndFunction

Function Fragment_Stage_0240_Item_00()
    ObjectReference klaxonRef = Alias_AlarmKlaxon.GetRef()
    If klaxonRef != None && Alias_ActiveAlarmKlaxon.GetRef() == None
        Alias_ActiveAlarmKlaxon.ForceRefTo(klaxonRef)
    EndIf
    If klaxonRef != None
        klaxonRef.Enable(False)
    EndIf
    EN02_MarkPlayer(Alias_PlayerCanCollectInstructions)
    SetObjectiveCompleted(210, True)
    SetObjectiveDisplayed(240, True, True)
EndFunction

Function EN02_StopAlarm()
    If Alias_AlarmKlaxon != None && Alias_AlarmKlaxon.GetReference() != None
        Alias_AlarmKlaxon.GetReference().Disable(False)
    EndIf
    If Alias_ActiveAlarmKlaxon != None
        Alias_ActiveAlarmKlaxon.Clear()
    EndIf
EndFunction

Function Fragment_Stage_0250_Item_00()
    EN02_StopAlarm()
EndFunction

Function Fragment_Stage_0265_Item_00()
    EN02_StopAlarm()
EndFunction

Function Fragment_Stage_0012_Item_00()
    If Alias_VaultDoor == None
        Return
    EndIf
    LC080_WhitespringBunkerGearDoorScript gearDoor = Alias_VaultDoor.GetReference() as LC080_WhitespringBunkerGearDoorScript
    If gearDoor != None
        gearDoor.SetOpen(True)
    EndIf
EndFunction

Function EN02_SetModusState(ReferenceAlias akTerminalAlias, String asState)
    If akTerminalAlias == None
        Return
    EndIf
    DefaultMultiStateClientSideActivator terminalRef = akTerminalAlias.GetReference() as DefaultMultiStateClientSideActivator
    If terminalRef != None
        terminalRef.StartStateName = asState
        terminalRef.ClientPlayAnimation(asState)
    EndIf
EndFunction

Function Fragment_Stage_0245_Item_00()
    If IsStageDone(247) && !IsStageDone(250)
        SetStage(250)
    EndIf
EndFunction

Function Fragment_Stage_0247_Item_00()
    If IsStageDone(245) && !IsStageDone(250)
        SetStage(250)
    EndIf
EndFunction

Function Fragment_Stage_0260_Item_00()
    ; The terminal hands the loaded tape back when the player closes it, after stage 230 took it.
    EN02_TakeAliasItem(Alias_MODUSHolotape)
    EN02_GiveAliasItem(Alias_DecrypterInstructions)
    SetObjectiveCompleted(240, True)
    SetObjectiveDisplayed(260, True, True)
    EN02_MQ_Us_0260_ReturnInstructions.Start()
    If !IsStageDone(261)
        SetStage(261)
    EndIf
EndFunction

Function Fragment_Stage_0267_Item_00()
    EN02_MQ_Us_0260_ReturnInstructions.Start()
EndFunction

Function Fragment_Stage_0270_Item_00()
    EN02_MarkPlayer(PlayerCanDepositInstructions)
    SetObjectiveCompleted(260, True)
    SetObjectiveDisplayed(270, True, True)
    EN02_MQ_Us_0270_DepositInstructions.Start()
EndFunction

Function Fragment_Stage_0280_Item_00()
    EN02_TakeAliasItem(Alias_DecrypterInstructions)
    SetObjectiveCompleted(270, True)
    SetObjectiveDisplayed(290, True, True)
    EN02_MQ_Us_0280_InstructionProvided.Start()
EndFunction

Function Fragment_Stage_0290_Item_00()
    Alias_PlayerCanCollectModule.ForceRefTo(Game.GetPlayer())
    SetObjectiveDisplayed(290, True, True)
EndFunction

Function Fragment_Stage_0300_Item_00()
    EN02_GiveAliasItem(Alias_OverrideModule)
    ObjectReference consoleRef = Alias_RadarConsole.GetRef()
    If consoleRef != None && Alias_RadarConsoleActive.GetRef() == None
        Alias_RadarConsoleActive.ForceRefTo(consoleRef)
    EndIf
    EN02_MarkPlayer(Alias_PlayerCanActivateRadarArray)
    SetObjectiveCompleted(290, True)
    SetObjectiveDisplayed(310, True, True)
    EN02_MQ_Us_0300_UsingOverride.Start()
EndFunction

Function Fragment_Stage_0315_Item_00()
    EN02_TakeAliasItem(Alias_OverrideModule)
    EN02_MarkPlayer(Alias_PlayerCanActivateRadarArray)
    EN02_MQ_Us_0310_OverrideComplete.Start()
EndFunction

Function Fragment_Stage_0320_Item_00()
    SetObjectiveCompleted(310, True)
EndFunction

Function Fragment_Stage_0330_Item_00()
    SetObjectiveCompleted(310, True)
    EN02_MQ_Us_0330_ConnectionEstablished.Start()
EndFunction

Function Fragment_Stage_0340_Item_00()
    SetObjectiveDisplayed(350, True, True)
EndFunction

Function Fragment_Stage_0350_Item_00()
    SetObjectiveDisplayed(350, True, True)
EndFunction

Function Fragment_Stage_0360_Item_00()
    SetObjectiveCompleted(350, True)
    SetObjectiveDisplayed(360, True, True)
    If !IsStageDone(361)
        SetStage(361)
    EndIf
EndFunction

Function Fragment_Stage_0405_Item_00()
    If Alias_currentPlayer.GetRef() == None
        Alias_currentPlayer.ForceRefTo(Game.GetPlayer())
    EndIf
EndFunction

Function Fragment_Stage_0407_Item_00()
    Stop()
EndFunction

Function Fragment_Stage_0410_Item_00()
    Stop()
EndFunction

Function Fragment_Stage_0998_Item_00()
    Stop()
EndFunction
Function Fragment_Stage_0075_Item_00()
    EN02_SetModusState(Alias_MODUSIntroTerminal, "ON")
EndFunction

Function Fragment_Stage_0081_Item_00()
    EN02_SetModusState(Alias_MODUSIntroTerminal, "Angry")
EndFunction

Function Fragment_Stage_0082_Item_00()
    EN02_SetModusState(Alias_MODUSIntroTerminal, "Pleased")
EndFunction

Function Fragment_Stage_0083_Item_00()
    EN02_SetModusState(Alias_MODUSIntroTerminal, "Neutral")
EndFunction

Function Fragment_Stage_0175_Item_00()
    EN02_SetModusState(Alias_ConfontationMODUSTerminal, "Angry")
EndFunction

Function Fragment_Stage_0180_Item_00()
    EN02_SetModusState(Alias_ConfontationMODUSTerminal, "Neutral")
EndFunction

Function Fragment_Stage_0188_Item_00()
    EN02_SetModusState(Alias_ConfontationMODUSTerminal, "Pleased")
EndFunction

Function Fragment_Stage_0301_Item_00()
    EN02_SetModusState(Alias_ConfontationMODUSTerminal, "Angry")
EndFunction

Function Fragment_Stage_0302_Item_00()
    EN02_SetModusState(Alias_ConfontationMODUSTerminal, "Neutral")
EndFunction

Function Fragment_Stage_0395_Item_00()
    EN02_SetModusState(Alias_ConfontationMODUSTerminal, "Pleased")
EndFunction

Function Fragment_Stage_0397_Item_00()
    EN02_SetModusState(Alias_ConfontationMODUSTerminal, "Neutral")
EndFunction
Function Fragment_Stage_0011_Item_00()
    Actor player = Game.GetPlayer()
    If player != None && LC080_SpotlightTriggerActorValue != None
        player.SetValue(LC080_SpotlightTriggerActorValue, 1.0)
    EndIf
    If Alias_SpotlightManager != None
        LC080_SpotlightManagerScript manager = Alias_SpotlightManager.GetReference() as LC080_SpotlightManagerScript
        If manager != None
            manager.ToggleSpotlightLightSystemClient(True, True)
        EndIf
    EndIf
EndFunction

Function Fragment_Stage_0317_Item_00()
    EN02_MQ_QuestScript controller = (Self as Quest) as EN02_MQ_QuestScript
    If controller != None
        controller.EN02_HandleModuleStep(317)
    EndIf
EndFunction

Function Fragment_Stage_0318_Item_00()
    EN02_MQ_QuestScript controller = (Self as Quest) as EN02_MQ_QuestScript
    If controller != None
        controller.EN02_HandleModuleStep(318)
    EndIf
EndFunction

Function Fragment_Stage_0358_Item_00()
    EN02_MQ_QuestScript controller = (Self as Quest) as EN02_MQ_QuestScript
    If controller != None
        controller.CheckOrbitalRewards()
    EndIf
EndFunction

Function Fragment_Stage_0359_Item_00()
    EN02_MQ_QuestScript controller = (Self as Quest) as EN02_MQ_QuestScript
    If controller != None
        controller.CheckOrbitalRewards()
    EndIf
EndFunction
