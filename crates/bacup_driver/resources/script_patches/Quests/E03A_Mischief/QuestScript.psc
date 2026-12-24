Event OnQuestInit()
    StartEventSetup()
    RegisterForCustomEvent((Self as Quest) as Quests:_Default:ProgressBar:MasterScript, "ProgressBarFull")
EndEvent

Event OnQuestShutdown()
    CleanupEvent()
EndEvent

Event OnStageSet(Int auiStageID, Int auiItemID)
    Quests:_Default:ProgressBar:MasterScript meter = (Self as Quest) as Quests:_Default:ProgressBar:MasterScript
    If auiStageID == 200
        StartPhase(0)
    ElseIf auiStageID == 300
        StartPhase(1)
        ResetMeter(meter, 32)
    ElseIf auiStageID == 400
        StartPhase(2)
        ResetMeter(meter, 34)
    EndIf
EndEvent

; The meter script is configured for objective 30 only; each later area needs its own objective and an empty bar.
Function ResetMeter(Quests:_Default:ProgressBar:MasterScript akMeter, Int aiObjective)
    If akMeter != None
        akMeter.SetObjectiveIndex(aiObjective)
        akMeter.SetProgress(0.0)
    EndIf
EndFunction

Function StartEventSetup()
    ; E03A_Mischief_Misc is event-scoped, so only its Story Manager keyword can start it.
    If E03A_Mischief_Misc_StartKeyword != None
        E03A_Mischief_Misc_StartKeyword.SendStoryEventAndWait()
    EndIf
    EnableEventRefs()
EndFunction

; Bonfires and pyres are left alone: the stage fragments reveal one bonfire per area.
Function EnableEventRefs()
    Alias_Activators_Graffiti.EnableAll()
    Alias_Activators_Forks.EnableAll()
    Alias_Activators_SmokeMachines.EnableAll()
    Alias_Statics_ExplodableCars01.EnableAll()
    Alias_Statics_ExplodableCars02.EnableAll()
EndFunction

Event Quests:_Default:ProgressBar:MasterScript.ProgressBarFull(Quests:_Default:ProgressBar:MasterScript akSender, Var[] akArgs)
    If IsStageDone(200) && !IsStageDone(280)
        SetStage(280)
        SetStage(290)
    ElseIf IsStageDone(300) && !IsStageDone(380)
        SetStage(380)
        SetStage(390)
    ElseIf IsStageDone(400) && !IsStageDone(480)
        SetStage(480)
        SetStage(490)
    EndIf
EndEvent

Function StartPhase(Int aiPhaseIndex)
    Actor eyebot = Alias_Actor_Eyebot.GetActorReference()
    If eyebot != None
        eyebot.EvaluatePackage()
    EndIf
    StartTimer(EyebotPathingFailsafeTimer, aiPhaseIndex)
EndFunction

Event OnTimer(Int aiTimerID)
    If aiTimerID == 0 && !IsStageDone(270)
        SetStage(270)
    ElseIf aiTimerID == 1 && !IsStageDone(370)
        SetStage(370)
    ElseIf aiTimerID == 2 && !IsStageDone(470)
        SetStage(470)
    EndIf
EndEvent

Function CleanupEvent()
    Alias_Activators_AllPyres.DisableAll()
    Alias_Activators_Bonfires.DisableAll()
    Alias_Activators_Graffiti.DisableAll()
    Alias_Activators_Forks.DisableAll()
    Alias_Activators_SmokeMachines.DisableAll()
    Alias_Statics_PaintSplats.DisableAll()
    If Dialogue_E03A_Mischief_Eyebot != None
        Dialogue_E03A_Mischief_Eyebot.Stop()
    EndIf
    If E03A_Mischief_Misc != None
        E03A_Mischief_Misc.Stop()
    EndIf
EndFunction
