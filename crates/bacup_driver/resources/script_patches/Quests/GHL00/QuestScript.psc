Event OnQuestInit()
    PlayerRef = Alias_Player.GetActorReference()
    If PlayerRef == None
        PlayerRef = Game.GetPlayer()
        Alias_Player.ForceRefIfEmpty(PlayerRef)
    EndIf
    RegisterForRemoteEvent(PlayerRef, "OnPlayerLoadGame")
    If GetStage() == Stage_StopCheckingForPA
        StartTimer(0.25, 2)
    EndIf
EndEvent

Event OnStageSet(Int auiStageID, Int auiItemID)
    If auiStageID == Stage_CheckForPA
        GHL00_UpdatePowerArmorObjective()
        StartTimer(TimeToCheckPAStatus, 1)
    ElseIf auiStageID >= Stage_StopCheckingForPA
        CancelTimer(1)
        If auiStageID == Stage_StopCheckingForPA
            StartTimer(0.25, 2)
        Else
            CancelTimer(2)
        EndIf
    EndIf
EndEvent

Event OnTimer(Int aiTimerID)
    If aiTimerID == 2
        GHL00_CheckTransformation()
        Return
    EndIf
    If aiTimerID != 1 || GetStage() < Stage_CheckForPA || GetStage() >= Stage_StopCheckingForPA
        Return
    EndIf

    GHL00_UpdatePowerArmorObjective()
    StartTimer(TimeToCheckPAStatus, 1)
EndEvent

Function GHL00_UpdatePowerArmorObjective()
    If PlayerRef == None
        PlayerRef = Game.GetPlayer()
    EndIf

    Bool inPowerArmor = PlayerRef.IsInPowerArmor()
    If inPowerArmor
        Alias_Player_NoPA.Clear()
    Else
        Alias_Player_NoPA.ForceRefIfEmpty(PlayerRef)
    EndIf
    SetObjectiveDisplayed(Obj_ExitPA, inPowerArmor)
    SetObjectiveDisplayed(Obj_EnterRadChamber, !inPowerArmor)
    If !inPowerArmor
        GHL00_SetChamberDoorOpen(True)
    EndIf
EndFunction

; The door has no switch and closes itself on load. The caller repeats every second, so older saves get it too.
Function GHL00_SetChamberDoorOpen(Bool abOpen)
    Default2StateActivator chamberDoor = Alias_Activator_RadChamberDoor.GetReference() as Default2StateActivator
    If chamberDoor != None && chamberDoor.isOpen != abOpen && !chamberDoor.isAnimating
        chamberDoor.SetOpenNoWait(abOpen)
    EndIf
EndFunction

Event Actor.OnPlayerLoadGame(Actor akSender)
    PlayerRef = akSender
    If GetStage() == Stage_StopCheckingForPA
        StartTimer(0.25, 2)
    ElseIf GetStage() >= Stage_CheckForPA && GetStage() < Stage_StopCheckingForPA
        StartTimer(TimeToCheckPAStatus, 1)
    EndIf
EndEvent

Function GHL00_CheckTransformation()
    If GetStage() != Stage_StopCheckingForPA || GetStageDone(9000)
        Return
    EndIf
    If PlayerRef == None
        PlayerRef = Game.GetPlayer()
    EndIf
    If PlayerRef.IsDead() || PlayerRef.IsInPowerArmor()
        StartTimer(0.25, 2)
        Return
    EndIf
    ; Between the threshold and death lies less than a second, and a busy game runs this timer later than that.
    If PlayerRef.GetValuePercentage(Game.GetHealthAV()) > Math.Max(BlackOutHealthPercentThreshold, 0.3)
        StartTimer(0.25, 2)
        Return
    EndIf
    ; The online character service is replaced by Tales' stage-driven controller.
    ; Mark completion before latent presentation so repeated timer events cannot re-enter.
    SetStage(9000)
    If BlackOutSpell != None
        BlackOutSpell.Cast(PlayerRef, PlayerRef)
    EndIf
    If TeleportMarker != None
        PlayerRef.MoveTo(TeleportMarker)
    EndIf
    GHL00_SetChamberDoorOpen(False)
    If GHL00_Quest_TransformPlayer_MaddoxAwakeningComment != None
        GHL00_Quest_TransformPlayer_MaddoxAwakeningComment.Start()
    EndIf
EndFunction
