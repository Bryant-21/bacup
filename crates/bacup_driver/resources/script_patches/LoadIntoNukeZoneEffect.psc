; The load-in radiation buffer lasts until RemoveSpellTime passes or the player moves more than
; PlayerRemoveSpellDistance from where it started, whichever comes first.
Event OnEffectStart(Actor akTarget, Actor akCaster)
    If akTarget == None || akTarget != Game.GetPlayer()
        Return
    EndIf
    TargetPlayer = akTarget
    PrevX = akTarget.GetPositionX()
    PrevY = akTarget.GetPositionY()
    PrevZ = akTarget.GetPositionZ()
    StartTimer(RemoveSpellTime, RemoveSpellTimerID)
    StartTimer(PlayerMovementCheckInterval, CheckForPlayerMovementTimerID)
EndEvent

Event OnTimer(Int aiTimerID)
    If TargetPlayer == None
        Return
    EndIf
    If aiTimerID == CheckForPlayerMovementTimerID
        Float dx = TargetPlayer.GetPositionX() - PrevX
        Float dy = TargetPlayer.GetPositionY() - PrevY
        Float dz = TargetPlayer.GetPositionZ() - PrevZ
        If dx * dx + dy * dy + dz * dz < PlayerRemoveSpellDistance * PlayerRemoveSpellDistance
            StartTimer(PlayerMovementCheckInterval, CheckForPlayerMovementTimerID)
            Return
        EndIf
    ElseIf aiTimerID != RemoveSpellTimerID
        Return
    EndIf
    StopTracking()
    Dispel()
EndEvent

Event OnEffectFinish(Actor akTarget, Actor akCaster)
    StopTracking()
EndEvent

Function StopTracking()
    TargetPlayer = None
    CancelTimer(RemoveSpellTimerID)
    CancelTimer(CheckForPlayerMovementTimerID)
EndFunction
