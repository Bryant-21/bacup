; The barrier's collision is part of the model and no animation lifts it, so an open grid is disabled.
Function SetOpen(Bool abOpen = True)
    If isOpen == abOpen
        Return
    EndIf
    isOpen = abOpen
    If abOpen
        PlayAnimation("Play01")
        Utility.Wait(1.0)
        Disable()
    Else
        Enable()
    EndIf
EndFunction

Function RequestCollisionUpdate(Actor source)
    SetDefaultState()
EndFunction

State startsclosed
    Event OnLoad()
        parent.OnLoad()
    EndEvent
EndState

State closed
    Event OnLoad()
        parent.OnLoad()
    EndEvent
EndState

State startsopen
    Event OnLoad()
        parent.OnLoad()
    EndEvent
EndState

State open
    Event OnLoad()
        parent.OnLoad()
    EndEvent
EndState
