; Nuke_LaunchCardPatrol: SQ_AirDropMasterScript on the same quest flies the vertibot to
; TargetMarker and calls WatchLaunchCardCrate when the crate is down. FO76 started the patrol
; from its region manager; Tales and the tracking terminal call RequestLocalPatrol instead.

Bool Function RequestLocalPatrol()
    If IsRunning()
        Return True
    EndIf
    Keyword startKeyword = Game.GetFormFromFile(0x0016AF03, "SeventySix.esm") as Keyword
    Location appalachia = Game.GetFormFromFile(0x0001558C, "SeventySix.esm") as Location
    If startKeyword == None || appalachia == None
        Return False
    EndIf
    If IsCompleted() || IsStageDone(StartCountdownStage)
        Reset()
    EndIf
    ; The route aliases find no marker in Fallout 4, which keeps the quest from starting. The game skips
    ; that search when an alias is already filled, and a location alias is the only kind a script may
    ; fill on a stopped quest.
    (GetAlias(35) as LocationAlias).ForceLocationTo(appalachia)
    Bool sent = startKeyword.SendStoryEventAndWait(appalachia)
    Debug.Trace("[Nuke_LaunchCardPatrolScript] patrol requested sent=" + sent + " running=" + IsRunning())
    ; The quest reports itself as running only a moment later.
    Return sent
EndFunction

; Called by SQ_AirDropMasterScript before it looks for a drop point and a vertibot of its own.
Function PrepareLocalConvoy()
    ; The game does not save the aliases of a quest that was started with one already filled.
    Var[] keepArgs = new Var[1]
    keepArgs[0] = Self as Quest
    Utility.CallGlobalFunction("B21:B21_TFA_VertibotNative", "KeepAliasesInSave", keepArgs)
    If Vertibot.GetReference() != None
        Return
    EndIf
    ObjectReference origin = Game.GetPlayer()
    If origin.IsInInterior() || origin.GetWorldSpace() != Game.GetFormFromFile(0x0025DA15, "SeventySix.esm") as WorldSpace
        ; The Whitespring train station, above the bunker with the tracking terminals.
        origin = Game.GetFormFromFile(0x001A735A, "SeventySix.esm") as ObjectReference
    EndIf
    ObjectReference target = FindConvoyMarker(origin, 10000.0, 60000.0)
    If target == None
        Return
    EndIf
    ObjectReference exitMarker = FindConvoyMarker(target, 10000.0, 30000.0)
    TargetMarker.ForceRefTo(target)
    If exitMarker != None
        VertibirdEndMarker.ForceRefTo(exitMarker)
    EndIf
    PlaceConvoyMember(Vertibot, 0x003E1351, target, 2500.0)
    Int i = 0
    While i < Vertibirds.Length
        PlaceConvoyMember(Vertibirds[i], 0x003E1341, target, 3300.0 + 800.0 * i)
        i += 1
    EndWhile
EndFunction

ObjectReference Function FindConvoyMarker(ObjectReference akFrom, Float afMinDistance, Float afMaxDistance)
    Var[] args = new Var[4]
    args[0] = akFrom
    args[1] = afMinDistance
    args[2] = afMaxDistance
    args[3] = True
    Return Utility.CallGlobalFunction("B21:B21_TFA_VertibotNative", "FindAirDropMarker", args) as ObjectReference
EndFunction

Function PlaceConvoyMember(ReferenceAlias akAlias, Int aiBaseID, ObjectReference akTarget, Float afOffset)
    ActorBase memberBase = Game.GetFormFromFile(aiBaseID, "SeventySix.esm") as ActorBase
    Keyword orbitLink = Game.GetFormFromFile(0x001090F5, "Fallout4.esm") as Keyword
    Actor member = akTarget.PlaceActorAtMe(memberBase)
    If member == None
        Return
    EndIf
    member.SetPosition(akTarget.GetPositionX() + afOffset, akTarget.GetPositionY() + afOffset, akTarget.GetPositionZ() + 2500.0)
    member.SetLinkedRef(akTarget, orbitLink)
    member.SetLinkedRef(akTarget, SQLinkOrbit02)
    akAlias.ForceRefTo(member)
EndFunction

ObjectReference Function CurrentLaunchCardHolder()
    If !IsRunning()
        Return None
    EndIf
    ObjectReference crateRef = LaunchCardCrate.GetReference()
    If crateRef != None
        Return crateRef
    EndIf
    Return Vertibot.GetReference()
EndFunction

Event OnQuestInit()
    ; Vertibot's alias package orbits its SQLinkOrbit02 target, which the quest links to the
    ; exit marker. Aim it at the drop target until the crate is down.
    Actor vertibotRef = Vertibot.GetActorReference()
    ObjectReference target = TargetMarker.GetReference()
    If vertibotRef != None && target != None && SQLinkOrbit02 != None
        vertibotRef.SetLinkedRef(target, SQLinkOrbit02)
        vertibotRef.EvaluatePackage()
    EndIf
    ObjectReference crateRef = LaunchCardCrate.GetReference()
    If crateRef != None
        WatchLaunchCardCrate(crateRef)
    EndIf
EndEvent

Function WatchLaunchCardCrate(ObjectReference akCrate)
    If akCrate == None
        Return
    EndIf
    If LaunchCardCrate.GetReference() != akCrate
        LaunchCardCrate.ForceRefTo(akCrate)
    EndIf
    ; The container's own leveled list already carries the card; never add a second one.
    If Nuke_LaunchCard != None && akCrate.GetItemCount(Nuke_LaunchCard) == 0
        akCrate.AddItem(Nuke_LaunchCard, 1, True)
    EndIf
    RegisterForRemoteEvent(akCrate, "OnOpen")
    ; Quick loot takes the card without opening the crate.
    AddInventoryEventFilter(Nuke_LaunchCard)
    RegisterForRemoteEvent(akCrate, "OnItemRemoved")
    RetargetLaunchCardHunt(akCrate)

    Actor vertibotRef = Vertibot.GetActorReference()
    ObjectReference exitMarker = VertibirdEndMarker.GetReference()
    If vertibotRef != None && !vertibotRef.IsDead() && exitMarker != None && SQLinkOrbit02 != None
        vertibotRef.SetLinkedRef(exitMarker, SQLinkOrbit02)
        vertibotRef.EvaluatePackage()
    EndIf
    ; The escorts leave the world when the player is gone; nothing else would ever remove them.
    Int i = 0
    While i < Vertibirds.Length
        ObjectReference escort = Vertibirds[i].GetReference()
        If escort != None
            escort.CallFunctionNoWait("DeleteWhenAble", new Var[0])
        EndIf
        i += 1
    EndWhile
    StartTimer(ShutdownCheckSeconds, shutdownTimerID)
EndFunction

Function RetargetLaunchCardHunt(ObjectReference akCrate)
    ; A running tracking-terminal hunt follows the vertibot; move it onto the crate.
    Quest codeHunt = Game.GetFormFromFile(0x002D0F6A, "SeventySix.esm") as Quest
    If codeHunt == None || !codeHunt.IsRunning()
        Return
    EndIf
    ReferenceAlias huntTarget = codeHunt.GetAlias(0) as ReferenceAlias
    ReferenceAlias huntTarget02 = codeHunt.GetAlias(7) as ReferenceAlias
    ObjectReference vertibotRef = Vertibot.GetReference()
    If huntTarget != None && vertibotRef != None && huntTarget.GetReference() == vertibotRef
        huntTarget.ForceRefTo(akCrate)
        If huntTarget02 != None
            huntTarget02.ForceRefTo(akCrate)
        EndIf
    EndIf
EndFunction

Event ObjectReference.OnOpen(ObjectReference akSender, ObjectReference akActionRef)
    If akActionRef == Game.GetPlayer() && !IsStageDone(StartCountdownStage)
        SetStage(StartCountdownStage)
    EndIf
EndEvent

Event ObjectReference.OnItemRemoved(ObjectReference akSender, Form akBaseItem, Int aiItemCount, ObjectReference akItemReference, ObjectReference akDestContainer)
    If akDestContainer == Game.GetPlayer() && !IsStageDone(StartCountdownStage)
        SetStage(StartCountdownStage)
    EndIf
EndEvent

Event OnTimer(Int aiTimerID)
    If aiTimerID != shutdownTimerID || !IsRunning() || IsStageDone(StartCountdownStage)
        Return
    EndIf
    ; An unopened crate nobody is near or tracking ends the patrol so another can start elsewhere.
    ObjectReference crateRef = LaunchCardCrate.GetReference()
    Quest codeHunt = Game.GetFormFromFile(0x002D0F6A, "SeventySix.esm") as Quest
    Bool tracked = codeHunt != None && codeHunt.IsRunning()
    If crateRef != None && !crateRef.Is3DLoaded() && !tracked
        Debug.Trace("[Nuke_LaunchCardPatrolScript] unopened launch-card crate released")
        Stop()
    Else
        StartTimer(ShutdownCheckSeconds, shutdownTimerID)
    EndIf
EndEvent
