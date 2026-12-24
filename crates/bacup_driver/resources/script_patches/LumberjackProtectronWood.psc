; The lumberjack protectron stores one more wood every woodGainInverval, up to maximumWoodAmount;
; its hello lines (LumberjackGiveWood) hand the stored wood to the player.
; shortcut: wood only accrues while the protectron is loaded (FO76's server ticked it always); store a
; timestamp if players need the backlog.
Event OnLoad()
    If woodGainInverval > 0.0
        StartTimer(woodGainInverval)
    EndIf
EndEvent

Event OnUnload()
    CancelTimer()
EndEvent

Event OnTimer(Int aiTimerID)
    If IsDead() || LumberjackWoodAmount == None
        Return
    EndIf
    Float stored = GetValue(LumberjackWoodAmount)
    If stored < maximumWoodAmount as Float
        SetValue(LumberjackWoodAmount, stored + 1.0)
    EndIf
    If Is3DLoaded() && woodGainInverval > 0.0
        StartTimer(woodGainInverval)
    EndIf
EndEvent
