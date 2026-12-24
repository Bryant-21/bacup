Function Fragment_Terminal_01(ObjectReference akTerminalRef)
    Game.GetPlayer().SetValue(W05_MQ_101P_NukaName, 0.0)
    FinishBranding()
EndFunction

Function Fragment_Terminal_02(ObjectReference akTerminalRef)
    Game.GetPlayer().SetValue(W05_MQ_101P_NukaName, 1.0)
    FinishBranding()
EndFunction

Function Fragment_Terminal_03(ObjectReference akTerminalRef)
    Game.GetPlayer().SetValue(W05_MQ_101P_NukaName, 2.0)
    FinishBranding()
EndFunction

Function FinishBranding()
    Quest arrivals = Game.GetFormFromFile(0x003FBBB2, "SeventySix.esm") as Quest
    If arrivals && arrivals.IsRunning() && arrivals.IsStageDone(1450) && !arrivals.IsStageDone(1500)
        arrivals.SetStage(1500)
    EndIf
EndFunction
