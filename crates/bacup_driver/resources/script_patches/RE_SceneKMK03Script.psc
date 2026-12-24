; RE_SceneKMK03 hidden stump stash. The encounter's Stump is swapped for the same-model stump container from
; ContainerSwaps (formToFind -> matchingContainer), which fills Alias_Container; the critter then leads the player to
; it. Shutdown restores the stump.
Event OnQuestInit()
    stump = Alias_Stump.GetReference()
    If stump == None || ContainerSwaps == None
        Return
    EndIf
    Int index = ContainerSwaps.FindStruct("formToFind", stump.GetBaseObject())
    If index < 0 || ContainerSwaps[index].matchingContainer == None
        Return
    EndIf
    containerRef = stump.PlaceAtMe(ContainerSwaps[index].matchingContainer)
    If containerRef == None
        Return
    EndIf
    containerRef.SetAngle(stump.GetAngleX(), stump.GetAngleY(), stump.GetAngleZ())
    stump.Disable()
    Alias_Container.ForceRefTo(containerRef)
    DefaultQuestAddPlayersDistanceCheck check = (Self as Quest) as DefaultQuestAddPlayersDistanceCheck
    If check == None || check.Alias_DistanceCheck == None || check.DistanceToAddPlayers <= 0.0
        Return
    EndIf
    ObjectReference critter = check.Alias_DistanceCheck.GetReference()
    If critter != None
        Actor player = Game.GetPlayer()
        If critter.GetDistance(player) < check.DistanceToAddPlayers
            BeginTrail(player)
        Else
            RegisterForDistanceLessThanEvent(player, critter, check.DistanceToAddPlayers)
        EndIf
    EndIf
EndEvent

Event OnDistanceLessThan(ObjectReference akObj1, ObjectReference akObj2, Float afDistance)
    If IsRunning() && !IsStopping() && akObj1 == Game.GetPlayer()
        BeginTrail(Game.GetPlayer())
    EndIf
EndEvent

Function BeginTrail(Actor player)
    If !IsStageDone(50) && Alias_Container.GetReference() == containerRef
        Alias_TargetPlayer.ForceRefIfEmpty(player)
        If Alias_TargetPlayer.GetReference() == player
            SetStage(50)
        EndIf
    EndIf
EndFunction

Event OnQuestShutdown()
    If stump != None
        stump.Enable()
    EndIf
    If containerRef != None
        containerRef.Disable()
        containerRef.Delete()
        containerRef = None
    EndIf
EndEvent
