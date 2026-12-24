; SQ_TrackingDart_QTManager's Victims collection carries FO4's reconMarkedEnemy keyword, so
; membership draws the same enemy marker FO4's ReconScopeScript gives. Both bound quests leave
; UseQTforTargetMarking unset, so the objective-10 quest-target path stays off.
TrackingDartQTManagerScript Function TrackedTargetsQuest()
    TrackingDartScript dartQuest = SQ_TrackingDart as TrackingDartScript
    If dartQuest == None
        Return None
    EndIf
    Return dartQuest.SQ_TrackingDart_QTManager as TrackingDartQTManagerScript
EndFunction

Event OnEffectStart(Actor akTarget, Actor akCaster)
    Actor player = Game.GetPlayer()
    ; The scan grenade's effect is not Hostile, so it also lands on companions; never mark them as enemies.
    If !AllowStandardTrackingDartFunctionality || akTarget == None || akTarget == player || akTarget.IsDead() || akTarget.IsPlayerTeammate()
        Return
    EndIf
    If akCaster != None && akCaster != player
        Return
    EndIf
    TrackingDartQTManagerScript tracked = TrackedTargetsQuest()
    If tracked == None || tracked.Victims == None
        Return
    EndIf
    ; RunOnce manager: start it once and keep it running, it has no stage that stops it.
    If !tracked.IsRunning() && !tracked.Start()
        Return
    EndIf
    tracked.Victims.AddRef(akTarget)
EndEvent

; shortcut: every dart expires with its effect (the scan grenade's UseEffectDurationForExpiration
; contract) and the first of two overlapping dart types to end clears the mark; the plain dart's own
; expiry and SQ_TrackingDartMaxDistance culling lived in the hollow manager and are not reproduced.
Event OnEffectFinish(Actor akTarget, Actor akCaster)
    TrackingDartQTManagerScript tracked = TrackedTargetsQuest()
    If akTarget != None && tracked != None && tracked.Victims != None
        tracked.Victims.RemoveRef(akTarget)
    EndIf
EndEvent
