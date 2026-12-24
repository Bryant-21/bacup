RefCollectionAlias Function LocalTargets()
	Burn:Burn_Bounty:Burn_BountyHunt_QuestScript huntScript = (Self as Quest) as Burn:Burn_Bounty:Burn_BountyHunt_QuestScript
	If huntScript == None
		Return None
	EndIf
	Return huntScript.BountyTargetCollection
EndFunction

Function PrepareLocalTargets()
	RefCollectionAlias targets = LocalTargets()
	If targets == None || targets.GetCount() == 0
		If !IsStageDone(9990)
			SetStage(9990)
		EndIf
		Return
	EndIf

	Int livingTargets = 0
	Int index = 0
	While index < targets.GetCount()
		Actor target = targets.GetAt(index) as Actor
		If target != None && !target.IsDead()
			RegisterForRemoteEvent(target, "OnDeath")
			target.Enable()
			target.EvaluatePackage()
			livingTargets += 1
		EndIf
		index += 1
	EndWhile
	If livingTargets == 0 && !IsStageDone(9990)
		SetStage(9990)
	EndIf
EndFunction

Function EngageLocalTargets()
	Burn:Burn_Bounty:Burn_BountyHunt_QuestScript huntScript = (Self as Quest) as Burn:Burn_Bounty:Burn_BountyHunt_QuestScript
	Actor targetPlayer = None
	If huntScript != None && huntScript.Alias_Player != None
		targetPlayer = huntScript.Alias_Player.GetActorReference()
	EndIf
	If targetPlayer == None
		targetPlayer = Game.GetPlayer()
	EndIf
	RefCollectionAlias targets = LocalTargets()
	If targetPlayer == None || targets == None
		Return
	EndIf

	Int index = 0
	While index < targets.GetCount()
		Actor target = targets.GetAt(index) as Actor
		If target != None && !target.IsDead()
			target.StartCombat(targetPlayer)
		EndIf
		index += 1
	EndWhile
EndFunction

; FO76 dropped Burn_Bounty_HandleOnDying from the target collection; the spawn script now owns the kill stage.
Event Actor.OnDeath(Actor akSender, Actor akKiller)
	If !IsStageDone(GruntKilledStageToSet)
		SetStage(GruntKilledStageToSet)
	EndIf
EndEvent
