Function Fragment_Terminal_01(ObjectReference akTerminalRef)
    ; FO76 keeps this terminal behind the laser grids until stage 1750 (registered); without that
    ; gate a player who reaches the top floor early would skip the whole DMV chain.
    If pBoS02 != None && pBoS02.IsStageDone(1750) && !pBoS02.IsStageDone(1900)
        pBoS02.SetStage(1900)
    EndIf
    If pBoS03 != None && !pBoS03.IsStageDone(200)
        pBoS03.SetStage(200)
    EndIf
EndFunction
