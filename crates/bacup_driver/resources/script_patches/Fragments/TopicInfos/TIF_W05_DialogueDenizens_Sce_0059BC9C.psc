Function Fragment_End(ObjectReference akSpeakerRef)
    Actor playerRef = Game.GetPlayer()
    If !CapsRef || !RewardRef || playerRef.GetItemCount(CapsRef) < 20
        Return
    EndIf
    playerRef.RemoveItem(CapsRef, 20)
    playerRef.AddItem(RewardRef, 1)
EndFunction
