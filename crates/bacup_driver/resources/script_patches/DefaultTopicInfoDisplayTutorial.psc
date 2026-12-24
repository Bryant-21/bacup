; FO4 cannot show FO76 tutorial frames. Marking the tutorial seen still matters: recipes such as the Hideout
; leads are gated on HasSeenTutorialAV == 1.
Event OnEnd(ObjectReference akSpeakerRef, Bool abHasBeenSaid)
	Actor thePlayer = Game.GetPlayer()
	If HasSeenTutorialAV != None && thePlayer != None && thePlayer.GetValue(HasSeenTutorialAV) < 1.0
		thePlayer.SetValue(HasSeenTutorialAV, 1.0)
	EndIf
EndEvent
