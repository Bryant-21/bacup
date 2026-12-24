; TODO
; Deferred: no FO4 replacement for the nearby-players message receiver list.

Function ShowTimeStamps()
	; FO4 Debug.Trace takes (text, severity) only; the FO76 trace-channel argument
	; is dropped and TraceChannel is folded into the message text instead.
	debug.Trace(TraceChannel + ": " + Self as String + " ShowTimeStamps()| ShowActorTimeStampList :: CurrentRealTime == " + utility.GetCurrentRealTime() as String + " Next OccupiedRespawnTime == " + (LastTriggeredTime + fOccupiedResetTimeMinutes * 60.0) as String, 0)
	Int index = 0
	Int Count = TrackedPlayers.Length
	If Count > 0
		While index < Count
			debug.Trace(TraceChannel + ": " + Self as String + " ShowTimeStamps()| Player " + TrackedPlayers[index].TrackedPlayerID as String + " Next Valid TriggerTime == " + (TrackedPlayers[index].TimeStamp + fResetTimeMinutes * 60.0) as String, 0)
			index = index + 1
		EndWhile
	Else
		debug.Trace(TraceChannel + ": " + Self as String + " ShowTimeStamps()| No Actors currently in Timestamp List", 0)
	EndIf
EndFunction

Function ShowSpawnNotification(actor[] LinkedActors)
	; FO76 sent this message to the set of players inside 6000 units
	; (Message.Show(Actor[] receivers, ...)). FO4's Message.Show has no receiver
	; list and always targets the single player, so the radius filter is applied
	; directly and the extra FO76 argument slots are dropped.
	Actor thePlayer = Game.GetPlayer()
	If InCellRespawnMsg == None || thePlayer == None || Self.GetDistance(thePlayer) > 6000.0
		Return
	EndIf
	InCellRespawnMsg.Show(LinkedActors.Length as Float)
EndFunction

; FO76 respawned the group server-side when a player entered (the client .pex is hollow). Dead or
; disabled actors linked here by LinkActorRespawnTrigger, at least the min distance from the player,
; come back at their editor spot at most once per reset period; a quest VIP player skips the period.
; shortcut: GetCurrentRealTime restarts with the game while LastTriggeredTime is saved, so a clock below it
; counts as elapsed (a relaunch may respawn early); upgrade to game time if early respawns ever matter.
Event OnTriggerEnter(ObjectReference akActionRef)
	Actor thePlayer = Game.GetPlayer()
	If akActionRef != thePlayer || lock_TriggerEvent || LinkActorRespawnTrigger == None
		Return
	EndIf
	Bool isVIP = bVIP_Support && VIP_Players != None && VIP_Players.Find(thePlayer) >= 0
	Float resetMinutes = fResetTimeMinutes
	If resetMinutes < 0.0 && fTriggeredActorRespawnResetTimeMinutes != None
		resetMinutes = fTriggeredActorRespawnResetTimeMinutes.GetValue()
	EndIf
	Float now = Utility.GetCurrentRealTime()
	If !isVIP && LastTriggeredTime > 0.0 && now >= LastTriggeredTime && now - LastTriggeredTime < resetMinutes * 60.0
		Return
	EndIf
	lock_TriggerEvent = True
	LastTriggeredTime = now
	Float minDistance = fMinRespawnDistanceFromPlayers
	If minDistance < 0.0 && fTriggeredActorRespawnMinDistanceFromPlayers != None
		minDistance = fTriggeredActorRespawnMinDistanceFromPlayers.GetValue()
	EndIf
	ObjectReference[] linked = GetRefsLinkedToMe(LinkActorRespawnTrigger, LinkActorRespawnExcluded)
	Actor[] respawned = new Actor[0]
	Int index = 0
	While index < linked.Length
		Actor member = linked[index] as Actor
		If member != None && !member.IsDeleted() && (member.IsDead() || (bIncludeDisableActors && member.IsDisabled())) && member.GetDistance(thePlayer) >= minDistance
			member.Disable()
			member.MoveToMyEditorLocation()
			If member.IsDead()
				member.Resurrect()
			EndIf
			member.Enable()
			respawned.Add(member)
		EndIf
		index += 1
	EndWhile
	If bShowMessage && respawned.Length > 0
		ShowSpawnNotification(respawned)
	EndIf
	lock_TriggerEvent = False
EndEvent

Function AddPlayerAsVIP(Actor PlayerToAdd)
	If VIP_Players == None
		VIP_Players = new Actor[0]
	EndIf
	If PlayerToAdd == None || VIP_Players.Find(PlayerToAdd) >= 0
		Return
	EndIf
	VIP_Players.Add(PlayerToAdd)
EndFunction

Function RemovePlayerAsVIP(Actor PlayerToRemove)
	Int index = VIP_Players.Find(PlayerToRemove)
	If index < 0
		Return
	EndIf
	VIP_Players.Remove(index)
EndFunction
