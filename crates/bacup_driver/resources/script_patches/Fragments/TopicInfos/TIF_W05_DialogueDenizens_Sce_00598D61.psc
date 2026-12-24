Function Fragment_End(ObjectReference akSpeakerRef)
    Actor playerRef = Game.GetPlayer()
    If !RemoveRef || !RewardRef1 || playerRef.GetItemCount(RemoveRef) < 1
        Return
    EndIf
    playerRef.RemoveItem(RemoveRef, 1)
    playerRef.AddItem(RewardRef1, 1)
EndFunction
