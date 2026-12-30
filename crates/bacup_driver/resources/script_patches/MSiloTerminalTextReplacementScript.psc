; @extends ObjectReference
; A Terminal script first runs after a menu item was chosen, when the page with the tokens is already on screen.
; On the placed terminal the texts are there before the menu opens.
Event OnLoad()
    RefreshTerminal(Self)
EndEvent

Event OnActivate(ObjectReference akActionRef)
    If akActionRef == Game.GetPlayer()
        RegisterForRemoteEvent(GetBaseObject() as Terminal, "OnMenuItemRun")
        RefreshTerminal(Self)
    EndIf
EndEvent

Event Terminal.OnMenuItemRun(Terminal akSender, Int auiMenuItemID, ObjectReference akTerminalRef)
    If akTerminalRef == Self
        RefreshTerminal(Self)
    EndIf
EndEvent

Function RefreshTerminal(ObjectReference akTarget)
    If akTarget == None || MSilo == None
        Return
    EndIf
    SetTitleTokens(akTarget)
    If replaceControlValues || replaceControlRobotFabricatorValues
        MSiloQuestScript_Control control = MSilo as MSiloQuestScript_Control
        control.UpdateTerminal(akTarget)
        Fusion:FO76.AddTextReplacementValue(akTarget, "MSiloControlLaunchPrepPercent", control.Control_LaunchPrepPercent)
        Fusion:FO76.AddTextReplacementValue(akTarget, "LaunchPrepProgress", control.Control_LaunchPrepPercent)
        If replaceControlRobotFabricatorValues
            SetRobotTokens(akTarget, control)
        EndIf
    EndIf
    If replaceOperationsValues
        MSiloQuestScript_Operations operations = MSilo as MSiloQuestScript_Operations
        operations.UpdateTerminal(akTarget)
        Fusion:FO76.AddTextReplacementValue(akTarget, "MSiloOperationsValue", operations.Operations_SecurityLevelPercent)
    EndIf
    If replaceStorageValues
        MSiloQuestScript_Storage storage = MSilo as MSiloQuestScript_Storage
        storage.UpdateTerminal(akTarget)
        Fusion:FO76.AddTextReplacementValue(akTarget, "MSiloFacilitiesCoresCurrent", storage.Storage_MainframeCoresCurrent as Float)
        Fusion:FO76.AddTextReplacementValue(akTarget, "MSiloFacilitiesCoresTotal", storage.Storage_MainframeCoresMax as Float)
    EndIf
EndFunction

; By the terminal's own location, because the quest has not chosen its silo yet when the first cell loads.
Function SetTitleTokens(ObjectReference akTarget)
    MSiloQuestScript_Main main = MSilo as MSiloQuestScript_Main
    If main == None
        Return
    EndIf
    Int i = 0
    While i < main.MSiloLocationData.Length
        If akTarget.IsInLocation(main.MSiloLocationData[i].MSiloLocation)
            akTarget.AddTextReplacementData("MSiloTitleBar", main.MSiloLocationData[i].MSiloTerminalTitleBar)
            akTarget.AddTextReplacementData("MSiloTitleName", main.MSiloLocationData[i].MSiloTerminalTitleName)
            Return
        EndIf
        i += 1
    EndWhile
EndFunction

Function SetRobotTokens(ObjectReference akTarget, MSiloQuestScript_Control akControl)
    Int i = 0
    While i < akControl.LaunchControlRobotData.Length
        If akControl.LaunchControlRobotData[i].RobotFabricatorTerminal.GetReference() == akTarget
            Fusion:FO76.AddTextReplacementValue(akTarget, "MSiloControlRobotIndex", (i + 1) as Float)
            akTarget.AddTextReplacementData("MSiloControlRobotName", GetRobotName(i))
            akTarget.AddTextReplacementData("MSiloControlRobotState", akControl.LaunchControlRobotData[i].RobotState)
            Return
        EndIf
        i += 1
    EndWhile
EndFunction

; The quest's array arrives empty in the game and is rebuilt without the names.
Form Function GetRobotName(Int aiIndex)
    Int[] names = new Int[5]
    names[0] = 0x00530BDD
    names[1] = 0x00530BDE
    names[2] = 0x00530BE1
    names[3] = 0x00530BDF
    names[4] = 0x00530BE0
    Return Game.GetFormFromFile(names[aiIndex], "SeventySix.esm")
EndFunction
