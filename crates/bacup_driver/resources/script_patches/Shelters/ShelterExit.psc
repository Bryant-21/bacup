; FO76 ran the way out of a shelter server-side, so the shipped client script is
; a bodiless stub with no properties at all — the "Exit to Appalachia" prompt
; fires OnActivate and nothing happens.
;
; Shelters:ShelterEntrance stamps the entrance the player walked in through onto
; the player under PlayerShelterEntranceKeyword. Read it back here and return
; them to it.

Keyword Function GetShelterEntranceLink()
    Return Game.GetFormFromFile(0x005B70F1, "SeventySix.esm") as Keyword
EndFunction

Event OnActivate(ObjectReference akActionRef)
    If akActionRef != Game.GetPlayer()
        Return
    EndIf

    ObjectReference entrance = None
    Keyword entranceLink = GetShelterEntranceLink()
    If entranceLink != None
        entrance = akActionRef.GetLinkedRef(entranceLink)
    EndIf

    If !IsStanding(entrance)
        ObjectReference refuge = GetRefuge(entrance)
        If refuge != None
            ; Beside it, not inside its collision.
            akActionRef.MoveTo(refuge, 120.0, 0.0, 0.0, abMatchRotation = False)
        EndIf
        Return
    EndIf

    Cell shelter = akActionRef.GetParentCell()
    akActionRef.MoveTo(entrance, abMatchRotation = False)

    ; The move is only queued here, and nothing around the entrance is solid before the player is there.
    Int attempts = 0
    While attempts < 100 && (akActionRef.GetParentCell() == shelter || !akActionRef.Is3DLoaded())
        Utility.WaitMenuMode(0.1)
        attempts += 1
    EndWhile

    ; An entrance built in mid-air leaves the player held inside its collision or on its roof;
    ; FO76 put them on the ground instead.
    If !HasGroundAround(entrance)
        akActionRef.MoveToNearestNavmeshLocation()
        Utility.WaitMenuMode(0.5)
        ; The game leaves the load's black fade up for good when the player is moved again while it still shows.
        Game.FadeOutGame(False, True, 0.0, 1.0)
    EndIf
EndEvent

Bool Function IsStanding(ObjectReference akRef)
    Return akRef != None && !akRef.IsDeleted() && !akRef.IsDisabled()
EndFunction

; Where to go when the entrance was scrapped or stored, or the player never came in through one.
ObjectReference Function GetRefuge(ObjectReference akEntrance)
    If akEntrance != None
        Keyword workshopItem = Game.GetFormFromFile(0x00054BA6, "Fallout4.esm") as Keyword
        ObjectReference ownWorkshop = akEntrance.GetLinkedRef(workshopItem)
        If IsStanding(ownWorkshop)
            Return ownWorkshop
        EndIf
    EndIf

    WorkshopParentScript workshopParent = Game.GetFormFromFile(0x0002058E, "Fallout4.esm") as WorkshopParentScript
    If workshopParent != None && workshopParent.CurrentWorkshop != None
        ObjectReference lastWorkshop = workshopParent.CurrentWorkshop.GetReference()
        ; A shelter has a workshop of its own, which would keep the player inside.
        If IsStanding(lastWorkshop) && lastWorkshop.GetWorldSpace() != None
            Return lastWorkshop
        EndIf
    EndIf

    ObjectReference vault76 = Game.GetFormFromFile(0x000B1051, "SeventySix.esm") as ObjectReference
    If vault76 != None && vault76.GetLinkedRef() != None
        Return vault76.GetLinkedRef()
    EndIf
    Return vault76
EndFunction

; Looks for ground beside the entrance on all four sides, as a ray through the middle would hit the entrance itself.
Bool Function HasGroundAround(ObjectReference akEntrance)
    ObjectReference probe = akEntrance.PlaceAtMe(Game.GetFormFromFile(0x0000003B, "Fallout4.esm"))
    If probe == None
        Return True
    EndIf
    Float heading = akEntrance.GetAngleZ()
    Float across = akEntrance.GetWidth() / 2.0 + 16.0
    Float along = akEntrance.GetLength() + 16.0
    Float start = akEntrance.GetPositionZ() + 64.0
    Bool found = False
    Int side = 0
    While side < 4 && !found
        Float sideX = across * Math.Cos(side * 90.0)
        Float sideY = along * Math.Sin(side * 90.0)
        probe.MoveTo(akEntrance, sideX * Math.Cos(heading) + sideY * Math.Sin(heading), sideY * Math.Cos(heading) - sideX * Math.Sin(heading), 64.0)
        found = HitsBelow(probe, -90.0, start) || HitsBelow(probe, 90.0, start)
        side += 1
    EndWhile
    probe.Delete()
    Return found
EndFunction

; Which pitch aims Fusion:JIP's ray down depends on whether the marker has its model loaded, so callers try both.
Bool Function HitsBelow(ObjectReference akProbe, Float afPitch, Float afStart)
    akProbe.SetAngle(afPitch, 0.0, 0.0)
    ; Layer 1 is world geometry only, so actors are not hit.
    Float[] hit = Fusion:JIP.GetRayCastPos(akProbe, 0.0, 1, "", 192.0)
    Return hit.Length == 3 && hit[2] < afStart
EndFunction
