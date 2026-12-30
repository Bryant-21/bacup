Event OnQuestInit()
    EWS = (Self as Quest) as defaultquestencounterwavescript
    ReferenceAlias bossFurnitureAlias = GetAlias(14) as ReferenceAlias
    ObjectReference bossFurniture
    If bossFurnitureAlias != None
        bossFurniture = bossFurnitureAlias.GetReference()
    EndIf
    Actor activeBoss = Boss.GetReference() as Actor
    If activeBoss == None && bossFurniture != None && Assaultron != None
        activeBoss = bossFurniture.PlaceActorAtMe(Assaultron, 3)
        If activeBoss != None
            ; Only the fallback belongs to this script's shutdown cleanup.
            SpawnedBossActor = activeBoss
            Boss.ForceRefTo(activeBoss)
        EndIf
    EndIf

    If activeBoss != None
        If BossCollection != None && BossCollection.Find(activeBoss) < 0
            BossCollection.AddRef(activeBoss)
        EndIf
        If bossFurniture != None && LinkAmbushFurniture != None
            activeBoss.SetLinkedRef(bossFurniture, LinkAmbushFurniture)
        EndIf
        If AmbushRelease != None
            activeBoss.SetValue(AmbushRelease, 1.0)
        EndIf
        activeBoss.Enable(False)
        Actor playerRef = Game.GetPlayer()
        ; The quest can start while the player is far away; the boss must not hunt him from there.
        If playerRef != None && activeBoss.Is3DLoaded() && !activeBoss.IsDead()
            activeBoss.StartCombat(playerRef)
        EndIf
    EndIf
EndEvent

Event OnQuestShutdown()
    If SpawnedBossActor != None && !SpawnedBossActor.IsDead()
        SpawnedBossActor.StopCombat()
        SpawnedBossActor.Disable(False)
        SpawnedBossActor.Delete()
    EndIf
    SpawnedBossActor = None
    EWS = None
EndEvent
