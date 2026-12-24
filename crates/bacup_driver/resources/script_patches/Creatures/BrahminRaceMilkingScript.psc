Event OnEffectStart(Actor akTarget, Actor akCaster)
	; A cooldown keyword left on the ref by an effect that ended mid-timer would block milking for good.
	GetCasterActor().RemoveKeyword(MilkingDisabledKeyword)
	RegisterForRemoteEvent(MilkingPerk, "OnEntryRun")
EndEvent

Event Perk.OnEntryRun(Perk akSender, Int auiEntryID, ObjectReference akTarget, Actor akOwner)
EndEvent

Event OnTimer(Int aiTimerID)
EndEvent

; FO4 has no curve tables: these are CT_BrahminMilkChance_Large / _Small, percent by Charisma 1-15.
Int Function MilkLargeChance(Int aiCharisma)
	Return 15 + 5 * (aiCharisma - 1)
EndFunction

Int Function MilkSmallChance(Int aiCharisma)
	If aiCharisma <= 1
		Return 50
	ElseIf aiCharisma <= 9
		Return 51 - 2 * aiCharisma
	EndIf
	Return 60 - 3 * aiCharisma
EndFunction

Function Milk(Actor akBrahmin)
	Int playerCharisma = Math.Floor(milkingPlayer.GetValue(Charisma))
	If playerCharisma < 1
		playerCharisma = 1
	ElseIf playerCharisma > 15
		playerCharisma = 15
	EndIf
	Int large = MilkLargeChance(playerCharisma)
	Int roll = Utility.RandomInt(0, 99)
	Int count = 0
	Sound feedback = MilkFailSound
	If roll < large
		count = Utility.RandomInt(MilkLargeQuantityMin, MilkLargeQuantityMax)
		feedback = MilkLargeSound
	ElseIf roll < large + MilkSmallChance(playerCharisma)
		count = Utility.RandomInt(MilkSmallQuantityMin, MilkSmallQuantityMax)
		feedback = MilkSmallSound
	EndIf
	If feedback
		feedback.Play(akBrahmin)
	EndIf
	If count <= 0
		akBrahmin.PlayIdle(MilkingFailedKick)
		GoToState("MilkingEnabled")
		Return
	EndIf
	Potion milk = BrahminMilk
	If ChallyMilk && akBrahmin.HasKeyword(ChallyKeyword)
		milk = ChallyMilk
	EndIf
	milkingPlayer.AddItem(milk, count)
	GoToState("milkingdisabled")
	StartTimer(Utility.RandomFloat(MilkingDisabledTimeMin, MilkingDisabledTimeMax), milkingDisabledTimerID)
EndFunction

State milkingdisabled
	Event OnTimer(Int aiTimerID)
		If aiTimerID == milkingDisabledTimerID
			GoToState("MilkingEnabled")
		EndIf
	EndEvent
EndState

Auto State MilkingEnabled
	Event Perk.OnEntryRun(Perk akSender, Int auiEntryID, ObjectReference akTarget, Actor akOwner)
		Actor brahmin = GetCasterActor()
		If akSender != MilkingPerk || akTarget != brahmin || !akOwner || brahmin.IsDead()
			Return
		EndIf
		GoToState("milking")
		milkingPlayer = akOwner
		Milk(brahmin)
	EndEvent
EndState
