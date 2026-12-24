; Whitespring bunker robots come back after death: 30 s after dying the actor is resurrected into its
; LinkSpawnFurniture fabricator pod, where the pod's ambush furniture holds it. A pod that is busy is
; retried once a second for CONST_RespawnMaxWaitFailsafe seconds, then the robot returns at its own post.
; Actors without a pod link never respawn. HasRespawned marks a respawn in progress.
; Timer IDs 100..100+CONST_RespawnMaxWaitFailsafe count the remaining pod retries; timer 1 frees the pod.

Event OnDeath(Actor akKiller)
    StartRespawn()
EndEvent

; A timer pending on an unloaded, non-persistent actor can be lost, so a dead actor re-arms on load. A
; surviving older timer then finds the actor alive and only clears the flag.
Event OnLoad()
    If IsDead()
        HasRespawned = False
        StartRespawn()
    EndIf
EndEvent

Function StartRespawn()
    If HasRespawned || GetLinkedRef(LinkSpawnFurniture) == None
        Return
    EndIf
    HasRespawned = True
    StartTimer(30.0, 100 + CONST_RespawnMaxWaitFailsafe)
EndFunction

Event OnTimer(Int aiTimerID)
    If aiTimerID == 1
        ObjectReference releasedPod = GetLinkedRef(LinkSpawnFurniture)
        If releasedPod != None
            releasedPod.SetValue(LC060_WhitespringRespawnPodInUse, 0.0)
        EndIf
        Return
    EndIf
    If aiTimerID < 100 || !IsDead()
        HasRespawned = False
        Return
    EndIf

    ObjectReference pod = GetLinkedRef(LinkSpawnFurniture)
    Bool podReady = pod != None && pod.Is3DLoaded() && !pod.IsFurnitureInUse() && pod.GetValue(LC060_WhitespringRespawnPodInUse) == 0.0
    If !podReady && aiTimerID > 100
        StartTimer(1.0, aiTimerID - 1)
        Return
    EndIf

    Disable()
    If podReady
        pod.SetValue(LC060_WhitespringRespawnPodInUse, 1.0)
        MoveTo(pod)
    Else
        MoveToMyEditorLocation()
    EndIf
    Resurrect()
    Enable()
    If podReady
        SnapIntoInteraction(pod)
        ; LC060_WhitespringRespawnFurnScript's use delay.
        StartTimer(15.0, 1)
    EndIf
    HasRespawned = False
EndEvent
