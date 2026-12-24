Scriptname B21_CircuitBreaker76 extends ObjectReference
{FO76 CircuitBreakerScript under its own name. FO4's same-named script blocks activation unless a lid
is linked through LinkCustom01, and FO76 breakers have no lid (BoS01CircuitBreakerREF 028349).}

Message Property CircuitBreakerDeniedMessage Auto
Bool Property LockToOnPosition = False Auto
Bool Property DenyOnPosition = False Auto
Keyword Property LinkCircuitBreakerOffTrigger Auto
Keyword Property LinkCircuitBreakerOnTrigger Auto
Keyword Property LinkCircuitBreakerLid Auto
Bool Property isOpen = False Auto

Function ResolveDefaultLinks()
    ; Breakers on the vanilla CircuitBreaker base keep only their placed VMAD: the base defaults are gone.
    If LinkCircuitBreakerLid == None
        LinkCircuitBreakerLid = Game.GetFormFromFile(0x002ECB80, "SeventySix.esm") as Keyword
    EndIf
    If LinkCircuitBreakerOnTrigger == None
        LinkCircuitBreakerOnTrigger = Game.GetFormFromFile(0x002ECB81, "SeventySix.esm") as Keyword
    EndIf
    If LinkCircuitBreakerOffTrigger == None
        LinkCircuitBreakerOffTrigger = Game.GetFormFromFile(0x002ECB82, "SeventySix.esm") as Keyword
    EndIf
EndFunction

ObjectReference Function GetLid()
    If LinkCircuitBreakerLid == None
        Return None
    EndIf
    Return GetLinkedRef(LinkCircuitBreakerLid)
EndFunction

Event OnLoad()
    ResolveDefaultLinks()
    ObjectReference lid = GetLid()
    If lid != None
        RegisterForRemoteEvent(lid, "OnOpen")
        RegisterForRemoteEvent(lid, "OnClose")
        BlockActivation(lid.GetOpenState() == 3, lid.GetOpenState() == 3)
    EndIf
    If isOpen
        PlayAnimation("Play01")
    EndIf
EndEvent

Event ObjectReference.OnOpen(ObjectReference akSender, ObjectReference akActionRef)
    If akSender == GetLid()
        BlockActivation(False, False)
    EndIf
EndEvent

Event ObjectReference.OnClose(ObjectReference akSender, ObjectReference akActionRef)
    If akSender == GetLid()
        BlockActivation(True, True)
    EndIf
EndEvent

Auto State WaitingForActivate
    Event OnActivate(ObjectReference akActionRef)
        If isOpen && LockToOnPosition
            Return
        EndIf
        GoToState("Busy")
        ResolveDefaultLinks()
        Bool turningOn = !isOpen
        PlayAnimationAndWait("Play01", "done")
        If turningOn && DenyOnPosition
            PlayAnimationAndWait("Play01", "done")
            If CircuitBreakerDeniedMessage != None
                CircuitBreakerDeniedMessage.Show()
            EndIf
        Else
            isOpen = turningOn
            Keyword triggerLink = LinkCircuitBreakerOffTrigger
            If turningOn
                triggerLink = LinkCircuitBreakerOnTrigger
            EndIf
            ObjectReference triggerRef = None
            If triggerLink != None
                triggerRef = GetLinkedRef(triggerLink)
            EndIf
            If triggerRef != None
                triggerRef.Activate(akActionRef)
            EndIf
        EndIf
        GoToState("WaitingForActivate")
    EndEvent
EndState

State Busy
EndState
