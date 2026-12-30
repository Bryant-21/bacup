Function Fragment_Terminal_01(ObjectReference akTerminalRef)
    (MSilo as MSiloQuestScript_Residential).FabricateIDCard(akTerminalRef)
EndFunction

Function Fragment_Terminal_02(ObjectReference akTerminalRef)
    (MSilo as MSiloQuestScript_Residential).BeginBiometricEnrollment()
EndFunction
