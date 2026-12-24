Scriptname Fragments:Terminals:TERM_NPE_BoS_TangoTerminal_0072B580 Extends Fragments:Terminals:TERM_BoS_TaggerdyTerminal_0034B443 Hidden

; This copy shares Taggerdy's menu and properties but is not the terminal behind her ID gate.
Function Fragment_Terminal_01(ObjectReference akTerminalRef)
    If pBoS03 && pBoS03.IsRunning() && pBoS03.IsStageDone(500)
        Parent.Fragment_Terminal_01(akTerminalRef)
    EndIf
EndFunction

Function Fragment_Terminal_05(ObjectReference akTerminalRef)
    Parent.Fragment_Terminal_05(akTerminalRef)
EndFunction
