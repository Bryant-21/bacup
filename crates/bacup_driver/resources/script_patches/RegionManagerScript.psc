Function StartDailyQuestPulse()
	Float pulseHours = 1.0
	If SQ_RegionManagerPulseTimeSeconds != None
		Float pulseSeconds = SQ_RegionManagerPulseTimeSeconds.GetValue()
		If pulseSeconds > 0.0
			pulseHours = pulseSeconds / 3600.0
		EndIf
	EndIf

	StartTimerGameTime(pulseHours, pulseDelayTimerID)
	Debug.Trace("[B21 Daily] RegionManager armed game-time pulse hours=" + pulseHours as String + " timerID=" + pulseDelayTimerID as String, 0)
EndFunction

Function RegisterDailyQuestEvents()
	Actor playerRef = Game.GetPlayer()
	If playerRef != None
		RegisterForRemoteEvent(playerRef, "OnLocationChange")
		RegisterForRemoteEvent(playerRef, "OnPlayerLoadGame")
		Debug.Trace("[B21 Daily] RegionManager registered player events player=" + playerRef as String, 0)
	Else
		Debug.Trace("[B21 Daily] RegionManager could not register player events: Game.GetPlayer returned None", 0)
	EndIf

	StartDailyQuestPulse()
EndFunction

Function RunDailyQuestController(Location akPlayerLocation)
	Debug.Trace("[B21 Daily] RegionManager controller tick location=" + akPlayerLocation as String + " SQ_Master=" + SQ_Master as String + " keyword=" + SQ_RegionDailyQuestKeyword as String, 0)
	SQ_MasterScript masterController = SQ_Master as SQ_MasterScript
	If masterController != None
		masterController.UpdateDailyQuestSchedule()
		masterController.TryStartDailyQuest(akPlayerLocation, SQ_RegionDailyQuestKeyword)
		Debug.Trace("[B21 Daily] RegionManager controller tick completed", 0)
	Else
		Debug.Trace("[B21 Daily] RegionManager SQ_Master cast failed boundQuest=" + SQ_Master as String, 0)
	EndIf
EndFunction

Event OnQuestInit()
	Debug.Trace("[B21 Daily] RegionManager OnQuestInit", 0)
	RegisterDailyQuestEvents()
	StartTimer(5.0, 4)
	Actor playerRef = Game.GetPlayer()
	If playerRef != None
		RunDailyQuestController(playerRef.GetCurrentLocation())
	Else
		Debug.Trace("[B21 Daily] RegionManager OnQuestInit could not run controller: player is None", 0)
	EndIf
EndEvent

Event Actor.OnPlayerLoadGame(Actor akSender)
	Debug.Trace("[B21 Daily] RegionManager OnPlayerLoadGame sender=" + akSender as String, 0)
	RegisterDailyQuestEvents()
	StartTimer(5.0, 4)
	RunDailyQuestController(akSender.GetCurrentLocation())
EndEvent

Event Actor.OnLocationChange(Actor akSender, Location akOldLoc, Location akNewLoc)
	Debug.Trace("[B21 Daily] RegionManager OnLocationChange old=" + akOldLoc as String + " new=" + akNewLoc as String, 0)
	; The arrival autosave lands in this moment: a quest saved while it starts up reloads
	; stuck there, never running, so its greetings are never picked.
	StartTimer(5.0, 3)
	StartTimer(5.0, 4)
EndEvent

Event OnTimer(Int aiTimerID)
	If aiTimerID == 3
		RunDailyQuestController(Game.GetPlayer().GetCurrentLocation())
	ElseIf aiTimerID == 4
		UpdateStormDialogue()
	EndIf
EndEvent

Location Function StormInstance(Actor akPlayer, Int aiLocation)
	Location site = Game.GetFormFromFile(aiLocation, "SeventySix.esm") as Location
	If site && akPlayer.IsInLocation(site)
		Return site
	EndIf
	Return None
EndFunction

Bool Function NeedsStormDialogue(Int aiQuest, Int aiAlias, Location akSite)
	Quest dialogue = Game.GetFormFromFile(aiQuest, "SeventySix.esm") as Quest
	If !dialogue || dialogue.IsStarting() || dialogue.IsStopping()
		If dialogue && akSite
			StartTimer(5.0, 4)
		EndIf
		Return False
	EndIf
	If !dialogue.IsRunning()
		Return akSite != None
	EndIf
	LocationAlias boundSite = dialogue.GetAlias(aiAlias) as LocationAlias
	If !akSite || !boundSite || boundSite.GetLocation() != akSite
		dialogue.Stop()
		If akSite
			; Audrey and Kevin each have two instances. Release the old speaker before retargeting.
			StartTimer(1.0, 4)
		EndIf
	EndIf
	Return False
EndFunction

Function UpdateStormDialogue()
	Actor playerRef = Game.GetPlayer()
	If !playerRef
		Return
	EndIf
	Location atrium = StormInstance(playerRef, 0x006D7FBE)
	Location audrey = atrium
	If !audrey
		audrey = StormInstance(playerRef, 0x0072B2E8)
	EndIf
	Location kevin = StormInstance(playerRef, 0x00729728)
	If !kevin
		kevin = StormInstance(playerRef, 0x00729729)
	EndIf
	Location engineering = StormInstance(playerRef, 0x006CA3BE)
	Location requested
	If NeedsStormDialogue(0x00727CD1, 1, audrey)
		requested = audrey
	EndIf
	If NeedsStormDialogue(0x007632F5, 2, kevin)
		requested = kevin
	EndIf
	If NeedsStormDialogue(0x007565B9, 3, atrium)
		requested = atrium
	EndIf
	If NeedsStormDialogue(0x00766427, 1, atrium)
		requested = atrium
	EndIf
	If NeedsStormDialogue(0x00762FEA, 0, atrium)
		requested = atrium
	EndIf
	If NeedsStormDialogue(0x0074F5BB, 1, engineering)
		requested = engineering
	EndIf
	If requested && playerRef.IsInLocation(requested)
		Keyword bridge = Game.GetFormFromFile(0x0056019B, "SeventySix.esm") as Keyword
		If bridge
			bridge.SendStoryEventAndWait(requested, playerRef)
		EndIf
	EndIf
EndFunction

Event OnTimerGameTime(Int aiTimerID)
	If aiTimerID == pulseDelayTimerID
		Debug.Trace("[B21 Daily] RegionManager game-time pulse fired timerID=" + aiTimerID as String, 0)
		Actor playerRef = Game.GetPlayer()
		If playerRef != None
			RunDailyQuestController(playerRef.GetCurrentLocation())
		Else
			Debug.Trace("[B21 Daily] RegionManager pulse could not run controller: player is None", 0)
		EndIf
		; Re-register rather than only re-arming: when OnQuestInit ran before the
		; player existed the remote-event registration was skipped, and the pulse is
		; the only path left that can still put it back.
		RegisterDailyQuestEvents()
	EndIf
EndEvent
