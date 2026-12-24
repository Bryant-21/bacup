; The trigger behind the Vault 79 entrance laser grid opens its linked mech door (5673C6) for the
; player; from outside, the entrance keypad opens the same door.
Event OnTriggerEnter(ObjectReference akActionRef)
    ObjectReference door = GetLinkedRef()
    If door && akActionRef == Game.GetPlayer()
        door.SetOpen(True)
    EndIf
EndEvent
