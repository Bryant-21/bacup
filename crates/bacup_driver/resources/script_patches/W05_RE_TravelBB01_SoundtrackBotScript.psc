Event OnQuestInit()
    Actor kWanderer = Wanderer.GetReference() as Actor
    If kWanderer == None
        Return
    EndIf
    RegisterForRemoteEvent(kWanderer, "OnCombatStateChanged")
EndEvent

Event Actor.OnCombatStateChanged(Actor akSender, Actor akTarget, int aeCombatState)
    If !IsRunning() || IsStopping() || !akSender || akSender != Wanderer.GetReference() || akSender.IsDead() || IsStageDone(400)
        Return
    EndIf
    If aeCombatState == 1
        SetStage(200)
    ElseIf aeCombatState == 2
        SetStage(300)
    ElseIf aeCombatState == 0
        SetStage(100)
    EndIf
EndEvent
