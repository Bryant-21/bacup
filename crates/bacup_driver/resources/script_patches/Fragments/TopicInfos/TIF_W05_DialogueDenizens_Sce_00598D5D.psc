Function Fragment_End(ObjectReference akSpeakerRef)
    Actor playerRef = Game.GetPlayer()
    If !RemoveRef || !RewardRef1 || !RewardRef2 || playerRef.GetItemCount(RemoveRef) < 20
        Return
    EndIf
    playerRef.RemoveItem(RemoveRef, 20)
    playerRef.AddItem(RewardRef1, 1)
    playerRef.AddItem(RewardRef2, 1)
EndFunction
