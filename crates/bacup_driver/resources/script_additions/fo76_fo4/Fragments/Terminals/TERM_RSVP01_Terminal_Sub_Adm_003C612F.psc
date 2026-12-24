Scriptname Fragments:Terminals:TERM_RSVP01_Terminal_Sub_Adm_003C612F Extends Terminal Hidden

ActorValue Property GotHolotape Auto Mandatory
Holotape Property KeshaHolotape Auto Mandatory

Function Fragment_Terminal_05(ObjectReference akTerminalRef)
    Actor playerRef = Game.GetPlayer()
    If !playerRef || !GotHolotape || !KeshaHolotape || playerRef.GetValue(GotHolotape) != 0.0
        Return
    EndIf
    If playerRef.GetItemCount(KeshaHolotape) == 0
        playerRef.AddItem(KeshaHolotape, 1, False)
    EndIf
    If playerRef.GetItemCount(KeshaHolotape) > 0
        playerRef.SetValue(GotHolotape, 1.0)
    EndIf
EndFunction
