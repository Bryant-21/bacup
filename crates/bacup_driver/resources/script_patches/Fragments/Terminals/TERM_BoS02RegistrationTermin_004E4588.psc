Function Fragment_Terminal_01(ObjectReference akTerminalRef)
    ; Registering counts even if the elevator door was never tried (stage 200), so a player who goes
    ; straight to the terminal is not stuck; 250 completes the elevator objectives itself.
    If pBoS02 != None && pBoS02.IsRunning() && !pBoS02.GetStageDone(250) && pBoS02.GetStage() < 300
        pBoS02.SetStage(250)
    EndIf
EndFunction
