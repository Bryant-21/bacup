; FO76 counted Blackeye's Mirelurk turn-ins server side. The reward INFOs (57CF59/5A/5B/5C)
; fire on HowManyTurnInsAVRef == 2/5/7/10, and the products prompt is gated on
; OncePerDayAVRef < SQ_TimestampToday ("== today" answers "filled up today's shipments"),
; so a turn-in bumps the counter and stamps today, guarded like DefaultDailyQuestScript.
Function RecordTurnIn(Actor akPlayer)
	If akPlayer == None
		Return
	EndIf
	If HowManyTurnInsAVRef != None
		akPlayer.SetValue(HowManyTurnInsAVRef, akPlayer.GetValue(HowManyTurnInsAVRef) + 1.0)
	EndIf
	If OncePerDayAVRef != None && TimeStampRef != None && TimeStampRef.GetValueInt() > 0
		akPlayer.SetValue(OncePerDayAVRef, TimeStampRef.GetValue())
	EndIf
EndFunction
