; The 120-second travel objective must not start when the caravan event is refused.
Function Fragment_End(ObjectReference akSpeakerRef)
    If E05_Caravan_StartKeyword == None
        Return
    EndIf

    Actor player = Game.GetPlayer()
    If player == None
        Return
    EndIf

    Quest caravanQuest = Game.GetFormFromFile(0x00560B13, "SeventySix.esm") as Quest
    If caravanQuest != None && caravanQuest.IsRunning()
        Return
    EndIf

    Location eventLocation = player.GetCurrentLocation()
    If E05_Caravan_StartKeyword.SendStoryEventAndWait(eventLocation, player, akSpeakerRef)
        If E05_Caravan_Misc_StartKeyword && caravanQuest && caravanQuest.IsRunning()
            E05_Caravan_Misc_StartKeyword.SendStoryEvent(eventLocation, player, akSpeakerRef)
        EndIf
    EndIf
EndFunction
