Event OnQuestInit()
    Initialize()
EndEvent

Function Initialize()
    Quest siloQuest = Self as Quest
    MSiloMain = Self
    MSiloControl = siloQuest as MSiloQuestScript_Control
    MSiloOperations = siloQuest as MSiloQuestScript_Operations
    MSiloStorage = siloQuest as MSiloQuestScript_Storage
    MSiloReactor = siloQuest as MSiloQuestScript_Reactor
    MSiloResidential = siloQuest as MSiloQuestScript_Residential
    MSiloControl.Initialize()
    MSiloOperations.Initialize()
    MSiloStorage.Initialize()
    MSiloReactor.Initialize()
    MSiloResidential.Initialize()
    RegisterSiloEvents()
EndFunction

; Also called when a saved game already has the quest running.
Function RegisterSiloEvents()
    Quest siloQuest = Self as Quest
    RegisterForRemoteEvent((siloQuest as MSiloQuestScript_Residential).MSilo_Residential_AreaEntryTriggers, "OnTriggerEnter")
    RegisterForRemoteEvent((siloQuest as MSiloQuestScript_Reactor).MSilo_Reactor_AreaEntryTriggers, "OnTriggerEnter")
    RegisterForRemoteEvent((siloQuest as MSiloQuestScript_Operations).MSilo_Operations_AreaEntryTriggers, "OnTriggerEnter")
    RegisterForRemoteEvent((siloQuest as MSiloQuestScript_Storage).MSilo_Storage_AreaEntryTriggers, "OnTriggerEnter")
    RegisterForRemoteEvent((siloQuest as MSiloQuestScript_Control).MSilo_Control_AreaEntryTriggers, "OnTriggerEnter")
    (siloQuest as MSiloQuestScript_Residential).RegisterStations()
    (siloQuest as MSiloQuestScript_Storage).RegisterTerminals()
EndFunction

Event RefCollectionAlias.OnTriggerEnter(RefCollectionAlias akSender, ObjectReference akSenderRef, ObjectReference akActionRef)
    MSiloPersonalQuestScript personal = MSiloPersonal as MSiloPersonalQuestScript
    If akActionRef != Game.GetPlayer() || personal == None || !personal.IsRunning()
        Return
    EndIf
    Quest siloQuest = Self as Quest
    If akSender == (siloQuest as MSiloQuestScript_Residential).MSilo_Residential_AreaEntryTriggers
        personal.TryToSetStage(100)
    ElseIf akSender == (siloQuest as MSiloQuestScript_Reactor).MSilo_Reactor_AreaEntryTriggers
        personal.TryToSetStage(200)
    ElseIf akSender == (siloQuest as MSiloQuestScript_Operations).MSilo_Operations_AreaEntryTriggers
        personal.TryToSetStage(300)
    ElseIf akSender == (siloQuest as MSiloQuestScript_Storage).MSilo_Storage_AreaEntryTriggers
        personal.TryToSetStage(400)
    ElseIf akSender == (siloQuest as MSiloQuestScript_Control).MSilo_Control_AreaEntryTriggers
        personal.TryToSetStage(500)
    EndIf
EndEvent

ReferenceAlias Function GetControlRoomBreadcrumb(Int aiIndex)
    If aiIndex == 0
        Return MSilo_Main_ControlRoomQT_Breadcrumb0
    ElseIf aiIndex == 1
        Return MSilo_Main_ControlRoomQT_Breadcrumb1
    ElseIf aiIndex == 2
        Return MSilo_Main_ControlRoomQT_Breadcrumb2
    ElseIf aiIndex == 3
        Return MSilo_Main_ControlRoomQT_Breadcrumb3
    ElseIf aiIndex == 4
        Return MSilo_Main_ControlRoomQT_Breadcrumb4
    ElseIf aiIndex == 5
        Return MSilo_Main_ControlRoomQT_Breadcrumb5
    ElseIf aiIndex == 6
        Return MSilo_Main_ControlRoomQT_Breadcrumb6
    ElseIf aiIndex == 7
        Return MSilo_Main_ControlRoomQT_Breadcrumb7
    ElseIf aiIndex == 8
        Return MSilo_Main_ControlRoomQT_Breadcrumb8
    EndIf
    Return None
EndFunction

; A script's Disable, SetOpen and SetValue outlast a cell reset, so a used silo has to be put back
; by hand while the aliases still hold its objects.
Function RestoreSilo()
    Quest siloQuest = Self as Quest
    (siloQuest as MSiloQuestScript_Residential).RestoreArea()
    (siloQuest as MSiloQuestScript_Reactor).RestoreArea()
    (siloQuest as MSiloQuestScript_Operations).RestoreArea()
    (siloQuest as MSiloQuestScript_Storage).RestoreArea()
    (siloQuest as MSiloQuestScript_Control).RestoreArea()
EndFunction

Function SelectLocation(Location akLocation)
    If akLocation == None
        Return
    EndIf

    Int i = 0
    While i < MSiloLocationData.Length
        MSiloLocationDatum locationData = MSiloLocationData[i]
        If locationData.MSiloLocation == akLocation || locationData.MSiloLocation.IsChild(akLocation)
            myMSiloLocationData = locationData
            MSilo_Location.ForceLocationTo(locationData.MSiloLocation)
            MSilo_ExteriorLocation.ForceLocationTo(locationData.MSiloExteriorLocation)
            Return
        EndIf
        i += 1
    EndWhile
EndFunction
