; The MTNM04_Guest robot aliases are CreateRefTemp, so a destroyed robot's wreck is removed
; after CleanupTimerLength; the next run of the event creates fresh robots.
Event OnDeath(Actor akKiller)
    StartTimer(CleanupTimerLength)
EndEvent

Event OnTimer(Int aiTimerID)
    If IsDead()
        Disable()
        Delete()
    EndIf
EndEvent
