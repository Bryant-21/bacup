Event OnTriggerEnter(ObjectReference akActionRef)
	Actor player = PlayerRef.GetActorReference()
	Quest owner = GetOwningQuest()
	If player == None || akActionRef != player || owner == None || !owner.IsStageDone(FightMarcsStage) || owner.IsStageDone(KilledMarcsStage) || owner.IsStageDone(3600)
		Return
	EndIf
	Actor opponent = Marcs.GetActorReference()
	If opponent != None && !opponent.IsDead()
		opponent.StartCombat(player)
	EndIf
	Int index = 0
	While index < Turrets.GetCount()
		Actor turret = Turrets.GetAt(index) as Actor
		If turret != None && !turret.IsDead()
			turret.StartCombat(player)
		EndIf
		index += 1
	EndWhile
EndEvent
