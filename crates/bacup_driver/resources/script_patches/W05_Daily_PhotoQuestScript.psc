Weapon Function PhotoCamera()
	Return Game.GetFormFromFile(0x0046F481, "SeventySix.esm") as Weapon
EndFunction

Function RegisterPhotoTarget(PhotoTargetsAndStages targetData)
	If targetData == None || targetData.TriggerAlias == None || targetData.StageToSet < 5
		Return
	EndIf
	If !IsStageDone(targetData.StageToSet - 5) || IsStageDone(targetData.StageToSet)
		Return
	EndIf
	ObjectReference targetRef = targetData.TriggerAlias.GetReference()
	Weapon camera = PhotoCamera()
	If targetRef != None && myPlayer != None && myPlayer.GetReference() != None && camera != None
		RegisterForHitEvent(targetRef, myPlayer, camera)
	EndIf
EndFunction

Function RefreshPhotoTargetRegistrations()
	UnregisterForAllHitEvents()
	If !IsRunning() || PhotoTargets == None
		Return
	EndIf
	Int targetIndex = 0
	While targetIndex < PhotoTargets.Length
		RegisterPhotoTarget(PhotoTargets[targetIndex])
		targetIndex += 1
	EndWhile
EndFunction

Ammo Function PhotoFilm()
	Return Game.GetFormFromFile(0x003F1211, "SeventySix.esm") as Ammo
EndFunction

Bool Function IsOpenPhotoTarget(PhotoTargetsAndStages targetData)
	Return targetData != None && targetData.TriggerAlias != None && targetData.StageToSet >= 5 && IsStageDone(targetData.StageToSet - 5) && !IsStageDone(targetData.StageToSet)
EndFunction

; FO4 projectiles never hit trigger volumes, and Tales' Snap-Matic takes a screenshot
; and spends one film instead of firing, so each spent film is scored as a shot here.
Function RegisterFilmWatch()
	Ammo film = PhotoFilm()
	If PlayerRef != None && film != None
		RemoveAllInventoryEventFilters()
		AddInventoryEventFilter(film)
		RegisterForRemoteEvent(PlayerRef, "OnItemRemoved")
	EndIf
EndFunction

Function ScorePhotoShot()
	If PhotoTargets == None || PlayerRef == None
		Return
	EndIf
	Int bestStage = -1
	Float bestAngle = 25.0
	Int targetIndex = 0
	While targetIndex < PhotoTargets.Length
		PhotoTargetsAndStages targetData = PhotoTargets[targetIndex]
		If IsOpenPhotoTarget(targetData)
			ObjectReference targetRef = targetData.TriggerAlias.GetReference()
			If targetRef != None && targetRef.Is3DLoaded()
				Float distance = PlayerRef.GetDistance(targetRef)
				Float insideRadius = Math.Max(256.0, Math.Max(targetRef.GetWidth(), targetRef.GetLength()) / 2.0)
				Float angle = Math.Abs(PlayerRef.GetHeadingAngle(targetRef))
				If distance <= insideRadius
					angle = 0.0
				ElseIf distance > 4096.0
					angle = 999.0
				EndIf
				If angle <= bestAngle
					bestAngle = angle
					bestStage = targetData.StageToSet
				EndIf
			EndIf
		EndIf
		targetIndex += 1
	EndWhile
	If bestStage >= 0
		SetStage(bestStage)
	EndIf
EndFunction

Event ObjectReference.OnItemRemoved(ObjectReference akSender, Form akBaseItem, Int aiItemCount, ObjectReference akItemReference, ObjectReference akDestContainer)
	If akSender == PlayerRef && akBaseItem == PhotoFilm() && akDestContainer == None && PlayerRef.GetEquippedWeapon() == PhotoCamera()
		ScorePhotoShot()
	EndIf
EndEvent

Event OnQuestInit()
	PlayerRef = myPlayer.GetActorReference()
	If PlayerRef != None
		RegisterForRemoteEvent(PlayerRef, "OnPlayerLoadGame")
	EndIf
	RegisterFilmWatch()
	RefreshPhotoTargetRegistrations()
EndEvent

Event OnStageSet(Int auiStageID, Int auiItemID)
	RefreshPhotoTargetRegistrations()
EndEvent

Event OnHit(ObjectReference akTarget, ObjectReference akAggressor, Form akSource, Projectile akProjectile, Bool abPowerAttack, Bool abSneakAttack, Bool abBashAttack, Bool abHitBlocked, String apMaterial)
	If akTarget != None && akAggressor == PlayerRef && akSource == PhotoCamera() && PhotoTargets != None
		Int targetIndex = 0
		While targetIndex < PhotoTargets.Length
			PhotoTargetsAndStages targetData = PhotoTargets[targetIndex]
			If targetData != None && targetData.TriggerAlias != None && targetData.TriggerAlias.GetReference() == akTarget && targetData.StageToSet >= 5 && IsStageDone(targetData.StageToSet - 5) && !IsStageDone(targetData.StageToSet)
				SetStage(targetData.StageToSet)
				RefreshPhotoTargetRegistrations()
				Return
			EndIf
			targetIndex += 1
		EndWhile
	EndIf
	RefreshPhotoTargetRegistrations()
EndEvent

Event Actor.OnPlayerLoadGame(Actor akSender)
	If akSender == PlayerRef
		RegisterFilmWatch()
		RefreshPhotoTargetRegistrations()
	EndIf
EndEvent

Event OnQuestShutdown()
	UnregisterForAllHitEvents()
	If PlayerRef != None
		UnregisterForRemoteEvent(PlayerRef, "OnPlayerLoadGame")
		UnregisterForRemoteEvent(PlayerRef, "OnItemRemoved")
	EndIf
	PlayerRef = None
EndEvent
