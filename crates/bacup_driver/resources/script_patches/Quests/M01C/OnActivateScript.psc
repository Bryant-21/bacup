; Pioneer Scout badge activity stations (Roboticist, Swimming, Athletics, Archery...): a player whose PioneerScoutRank
; reaches ScoutRankToCheck (and who wears Armor_Required, the swimsuit, where bound) starts the activity by sending its
; StartKeyword story event. An already-running Swimming activity is not restarted.
Event OnActivate(ObjectReference akActionRef)
    Actor player = Game.GetPlayer()
    If akActionRef != player || StartKeyword == None
        Return
    EndIf
    If M01C_Swimming != None && M01C_Swimming.IsRunning()
        Return
    EndIf
    If PioneerScoutRank != None && player.GetValue(PioneerScoutRank) < ScoutRankToCheck
        Return
    EndIf
    If Armor_Required != None && !player.IsEquipped(Armor_Required)
        Return
    EndIf
    ; The three course stations carry child keywords. The instructor's scene selects the child at master stage 150.
    If StartKeyword == Game.GetFormFromFile(0x004266C9, "SeventySix.esm") || StartKeyword == Game.GetFormFromFile(0x004270FA, "SeventySix.esm") || StartKeyword == Game.GetFormFromFile(0x004270F9, "SeventySix.esm")
        Keyword athleticsStart = Game.GetFormFromFile(0x004266CA, "SeventySix.esm") as Keyword
        If athleticsStart != None
            athleticsStart.SendStoryEvent(GetCurrentLocation(), Self, player)
            Return
        EndIf
    EndIf
    StartKeyword.SendStoryEvent(GetCurrentLocation(), Self, player)
EndEvent
