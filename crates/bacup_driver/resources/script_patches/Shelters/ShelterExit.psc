; FO76 ran the way out of a shelter server-side, so the shipped client script is
; a bodiless stub with no properties at all — the "Exit to Appalachia" prompt
; fires OnActivate and nothing happens.
;
; Shelters:ShelterEntrance stamps the entrance the player walked in through onto
; the player under PlayerShelterEntranceKeyword. Read it back here and return
; them to it; without that stamp there is no way to know which of the shared
; shelter interior's entrances to send them out through.

Keyword Function GetShelterEntranceLink()
    Return Game.GetFormFromFile(0x005B70F1, "SeventySix.esm") as Keyword
EndFunction

Event OnActivate(ObjectReference akActionRef)
    If akActionRef != Game.GetPlayer()
        Return
    EndIf

    Keyword entranceLink = GetShelterEntranceLink()
    If entranceLink == None
        Return
    EndIf

    ObjectReference entrance = akActionRef.GetLinkedRef(entranceLink)
    If entrance != None
        akActionRef.MoveTo(entrance, abMatchRotation = False)
        ; An entrance built in mid-air leaves the player held inside its collision;
        ; FO76 put them on the ground instead.
        If !HasFootingBelow(akActionRef)
            akActionRef.MoveToNearestNavmeshLocation()
        EndIf
    EndIf
EndEvent

; Fusion:JIP's ray runs along a reference's heading, so a marker pitched 90 degrees
; aims it straight down from just above the player's feet.
Bool Function HasFootingBelow(ObjectReference akRef)
    Form xMarker = Game.GetFormFromFile(0x0000003B, "Fallout4.esm")
    ObjectReference probe = akRef.PlaceAtMe(xMarker)
    If probe == None
        Return True
    EndIf
    probe.MoveTo(akRef, 0.0, 0.0, 16.0)
    probe.SetAngle(90.0, 0.0, 0.0)
    ; Layer 1 is world geometry only, so the player's own capsule is not hit.
    Float[] hit = Fusion:JIP.GetRayCastPos(probe, 0.0, 1, "", 64.0)
    probe.Delete()
    Return hit.Length == 3
EndFunction
