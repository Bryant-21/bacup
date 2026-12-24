Function Fragment_Begin(ObjectReference akSpeakerRef)
    Actor player = Game.GetPlayer()
    If MirelurkQueenMeatRef != None && player != None
        player.RemoveItem(MirelurkQueenMeatRef, 1, True, akSpeakerRef)
        (GetOwningQuest() as W05_Com_RFC_Participants_QI).RecordTurnIn(player)
    EndIf
EndFunction
