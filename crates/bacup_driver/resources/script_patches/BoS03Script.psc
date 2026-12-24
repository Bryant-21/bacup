Function ShowTransponderSignalStrength()
    If !IsRunning() || !IsStageDone(200) || GetStage() >= 300 || pCurrentTransponder == None || pBoS03_SignalStrengthMessage == None
        Return
    EndIf
    Actor playerRef = Game.GetPlayer()
    If pPlayer != None && pPlayer.GetActorReference() != None
        playerRef = pPlayer.GetActorReference()
    EndIf
    ObjectReference transponder = pCurrentTransponder.GetReference()
    If playerRef == None || transponder == None
        Return
    EndIf
    Float distance = playerRef.GetDistance(transponder)
    ; The radio scene loops back to its first phase after every line, so a band's phase begins
    ; again every few seconds. Read out once per distance band (the scene's phase bands) per
    ; transponder; the band last shown sits on the transponder in BoS03_QuestTrackerValue,
    ; which nothing else in the conversion uses.
    Float band = 6.0
    If distance < 500.0
        band = 1.0
    ElseIf distance < 800.0
        band = 2.0
    ElseIf distance < 1000.0
        band = 3.0
    ElseIf distance < 1500.0
        band = 4.0
    ElseIf distance < 2000.0
        band = 5.0
    EndIf
    ActorValue shownBand = Game.GetFormFromFile(0x004FDF17, "SeventySix.esm") as ActorValue
    If shownBand != None
        If transponder.GetValue(shownBand) == band
            Return
        EndIf
        transponder.SetValue(shownBand, band)
    EndIf
    ; The server formula is stripped; the radio scene's outer band is 13000 units.
    Float strength = 100.0 * (1.0 - distance / 13000.0)
    If strength < 0.0
        strength = 0.0
    ElseIf strength > 100.0
        strength = 100.0
    EndIf
    pBoS03_SignalStrengthMessage.Show(strength)
EndFunction
