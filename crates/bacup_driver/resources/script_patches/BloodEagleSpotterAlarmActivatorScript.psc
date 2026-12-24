; The spotter's alarm dummy switches on the alarm pieces linked through LinkCustom01-04 that start
; disabled, then switches those same pieces off after TurnOffAlarmTime. AlarmLights holds them.
Event OnActivate(ObjectReference akActionRef)
    GoToState("donothingstate")
    AlarmLights = new ObjectReference[0]
    TurnOnAlarmPart(LinkCustom01)
    TurnOnAlarmPart(LinkCustom02)
    TurnOnAlarmPart(LinkCustom03)
    TurnOnAlarmPart(LinkCustom04)
    StartTimer(TurnOffAlarmTime, TurnOffAlarmTimer)
EndEvent

Function TurnOnAlarmPart(Keyword akLink)
    ObjectReference part = None
    If akLink
        part = GetLinkedRef(akLink)
    EndIf
    If part && part.IsDisabled()
        part.Enable()
        AlarmLights.Add(part)
    EndIf
EndFunction

Event OnTimer(Int aiTimerID)
    If aiTimerID != TurnOffAlarmTimer
        Return
    EndIf
    If AlarmLights != None
        Int i = 0
        While i < AlarmLights.Length
            AlarmLights[i].Disable()
            i += 1
        EndWhile
    EndIf
    AlarmLights = None
    GoToState("waitingforactivate")
EndEvent

State donothingstate
    Event OnActivate(ObjectReference akActionRef)
    EndEvent
EndState
