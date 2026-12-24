Event OnQuestInit()
    PlayerRef = MyPlayer.GetActorReference()
    canStir = true
    If Activator_Ladle != None
        RegisterForRemoteEvent(Activator_Ladle, "OnActivate")
    EndIf
EndEvent

Event ReferenceAlias.OnActivate(ReferenceAlias akSender, ObjectReference akActionRef)
    If akSender != Activator_Ladle || akActionRef != PlayerRef || !IsStageDone(308) || IsStageDone(370) || IsStageDone(375)
        Return
    EndIf

    If canStir
        canStir = false
        If XPD_Fuel_Recipe_StirMessage != None
            XPD_Fuel_Recipe_StirMessage.Show()
        EndIf
        StartTimer(stirCooldown, 2)
    ElseIf XPD_Fuel_Recipe_CantStir != None
        XPD_Fuel_Recipe_CantStir.Show()
    EndIf
EndEvent

Event OnTimer(Int aiTimerID)
    If aiTimerID == 2 && IsRunning()
        canStir = true
    EndIf
EndEvent

Function AdvanceKitchen()
    If IsStageDone(450) || IsStageDone(380)
        If IsStageDone(530) || IsStageDone(580)
            If !IsStageDone(9000)
                SetStage(9000)
            EndIf
        Else
            SetObjectiveCompleted(50)
            SetObjectiveDisplayed(60)
            SetObjectiveDisplayed(70)
        EndIf
    EndIf
EndFunction

Function CheckIngredientCollection()
    If IsStageDone(310) && IsStageDone(320) && IsStageDone(330) && !IsStageDone(340)
        SetStage(340)
    EndIf
EndFunction

Function CheckIngredientPreparation()
    If IsStageDone(345) && IsStageDone(350) && IsStageDone(355) && !IsStageDone(360)
        SetStage(360)
    EndIf
EndFunction

Function CheckSpices()
    If IsStageDone(362) && IsStageDone(364) && !IsStageDone(366)
        SetStage(366)
    EndIf
EndFunction

Event OnStageSet(Int auiStageID, Int auiItemID)
    If auiStageID >= 308 && auiStageID < 370 && (IsStageDone(370) || IsStageDone(375))
        Return
    EndIf
    If auiStageID == 100
        SetObjectiveDisplayed(20)
    ElseIf auiStageID == 300
        SetObjectiveCompleted(20)
        If !IsStageDone(305)
            SetObjectiveDisplayed(25)
        EndIf
    ElseIf auiStageID == 305
        SetObjectiveCompleted(25)
        If !IsStageDone(308)
            SetObjectiveDisplayed(28)
        EndIf
    ElseIf auiStageID == 308
        SetObjectiveCompleted(28)
        SetObjectiveDisplayed(TimerObjective)
        SetObjectiveDisplayed(StirObjective)
    ElseIf auiStageID == 309
        SetObjectiveDisplayed(31)
        SetObjectiveDisplayed(32)
        SetObjectiveDisplayed(33)
    ElseIf auiStageID == 310
        SetObjectiveCompleted(33)
        CheckIngredientCollection()
    ElseIf auiStageID == 320
        SetObjectiveCompleted(32)
        CheckIngredientCollection()
    ElseIf auiStageID == 330
        SetObjectiveCompleted(31)
        CheckIngredientCollection()
    ElseIf auiStageID == 340
        SetObjectiveDisplayed(34)
        SetObjectiveDisplayed(35)
        SetObjectiveDisplayed(36)
    ElseIf auiStageID == 345
        SetObjectiveCompleted(34)
        CheckIngredientPreparation()
    ElseIf auiStageID == 350
        SetObjectiveCompleted(35)
        CheckIngredientPreparation()
    ElseIf auiStageID == 355
        SetObjectiveCompleted(36)
        CheckIngredientPreparation()
    ElseIf auiStageID == 360
        SetObjectiveDisplayed(37)
    ElseIf auiStageID == 361
        SetObjectiveCompleted(37)
        SetObjectiveDisplayed(40)
        SetObjectiveDisplayed(41)
    ElseIf auiStageID == 362
        SetObjectiveCompleted(41)
        CheckSpices()
    ElseIf auiStageID == 364
        SetObjectiveCompleted(40)
        CheckSpices()
    ElseIf auiStageID == 366
        SetObjectiveDisplayed(42)
    ElseIf auiStageID == 368
        SetObjectiveCompleted(42)
        If !IsStageDone(370)
            SetStage(370)
        EndIf
    ElseIf auiStageID == 370 || auiStageID == 375
        CancelTimer(2)
        SetObjectiveCompleted(TimerObjective)
        SetObjectiveCompleted(StirObjective)
        If auiStageID == 375
            Int step = 31
            While step <= 42
                If (step <= 37 || step >= 40) && IsObjectiveDisplayed(step) && !IsObjectiveCompleted(step)
                    SetObjectiveDisplayed(step, false)
                EndIf
                step += 1
            EndWhile
        EndIf
        SetObjectiveDisplayed(50)
    ElseIf auiStageID == 380 || auiStageID == 450 || auiStageID == 530 || auiStageID == 580
        AdvanceKitchen()
    ElseIf auiStageID == 9000
        CompleteAllObjectives()
    EndIf
EndEvent

Event OnQuestShutdown()
    CancelTimer(2)
    If Activator_Ladle != None
        UnregisterForRemoteEvent(Activator_Ladle, "OnActivate")
    EndIf
EndEvent
