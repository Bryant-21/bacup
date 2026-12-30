Event OnActivate(ObjectReference akActionRef)
    If HallucinationSound != None && akActionRef != None
        Fusion:FO76.Play(HallucinationSound, akActionRef, "")
    EndIf
    If TriggerSpell != None && akActionRef != None
        TriggerSpell.Cast(akActionRef, akActionRef)
    EndIf
    If Whiteout != None
        Whiteout.Apply()
    EndIf
    ; Burn_Campfire shares the pipe effect but has no steam reference.
    If LinkCustom01 != None
        ObjectReference steam = GetLinkedRef(LinkCustom01)
        If steam != None
            steam.Disable()
        EndIf
    EndIf
    If Whiteout != None
        Utility.Wait(0.5)
        Whiteout.Remove()
    EndIf
    If Imod != None
        Imod.Apply()
        Utility.Wait(30.0)
        Imod.Remove()
    EndIf
EndEvent
