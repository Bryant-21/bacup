Event OnTriggerEnter(ObjectReference akActionRef)
    If akActionRef != Game.GetPlayer()
        Return
    EndIf
    MSiloPersonalQuestScript personal = MSiloPersonal as MSiloPersonalQuestScript
    If !MSiloPersonal.IsRunning()
        personal.EnsureSiloStarted(Game.GetPlayer().GetCurrentLocation())
    EndIf
    If !MSiloPersonal.IsRunning()
        Return
    EndIf
    ReferenceAlias breadcrumb = (personal.MSilo as MSiloQuestScript_Main).GetControlRoomBreadcrumb(MyQuestTargetValue)
    If breadcrumb != None && breadcrumb.GetReference() != None
        personal.MSilo_Main_CurrentControlRoomQT.ForceRefTo(breadcrumb.GetReference())
    EndIf
EndEvent
