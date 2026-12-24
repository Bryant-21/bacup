Function Fragment_Begin(ObjectReference akSpeakerRef)
    Actor player = Game.GetPlayer()
    If MirelurkEggRef != None && player != None
        player.RemoveItem(MirelurkEggRef, 15, True, akSpeakerRef)
        (GetOwningQuest() as W05_Com_RFC_Participants_QI).RecordTurnIn(player)
    EndIf
EndFunction
