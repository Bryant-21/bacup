Function Fragment_Begin(ObjectReference akSpeakerRef)
    Actor player = Game.GetPlayer()
    If MirelurkMeatRef != None && player != None
        player.RemoveItem(MirelurkMeatRef, 10, True, akSpeakerRef)
        (GetOwningQuest() as W05_Com_RFC_Participants_QI).RecordTurnIn(player)
    EndIf
EndFunction
