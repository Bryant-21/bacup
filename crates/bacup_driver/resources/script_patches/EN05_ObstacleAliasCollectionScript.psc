; Obstacle triggers (DefaultActivateSelfTriggerPlayerOnly) activate themselves,
; so the activator is the trigger ref; OnTriggerEnter covers them directly.
Event OnActivate(ObjectReference akSenderRef, ObjectReference akActionRef)
    If akActionRef != Game.GetPlayer() && akActionRef != akSenderRef
        Return
    EndIf
    EN05OAC_ClearObstacle(akSenderRef)
EndEvent

Event OnTriggerEnter(ObjectReference akSenderRef, ObjectReference akActionRef)
    If akActionRef == Game.GetPlayer()
        EN05OAC_ClearObstacle(akSenderRef)
    EndIf
EndEvent

Function EN05OAC_ClearObstacle(ObjectReference akSenderRef)
    If !bObstaclesActive || ActiveTargets == None || akSenderRef == None
        Return
    EndIf
    If ActiveTargets.Find(akSenderRef) < 0
        Return
    EndIf

    ActiveTargets.RemoveRef(akSenderRef)
    If ActiveTargets.GetCount() > 0
        Return
    EndIf

    bObstaclesActive = False
    EN05_ObstacleCourseQuestScript course = GetOwningQuest() as EN05_ObstacleCourseQuestScript
    If course != None && course.IsRunning()
        course.EN05OB_AdvanceTargetSet()
    EndIf
EndFunction
