Event OnEnd(ObjectReference akSpeakerRef, Bool abHasBeenSaid)
	Actor thePlayer = Game.GetPlayer()
	If thePlayer == None || HeadhuntWantedPoster == None || CapsCurrency == None || HeadHuntCapsPrice == None
		Return
	EndIf
	Int price = HeadHuntCapsPrice.GetValueInt()
	If thePlayer.GetItemCount(CapsCurrency) < price
		Return
	EndIf
	thePlayer.RemoveItem(CapsCurrency, price)
	thePlayer.AddItem(HeadhuntWantedPoster, 1)
EndEvent
