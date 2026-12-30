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
		StartStandingDialogue()
	EndIf
EndEvent

; Their Story Manager nodes wait for events that Fallout 4 never raises, so these speakers stay silent without them.
Function StartStandingDialogue()
	Actor playerRef = Game.GetPlayer()
	Location here = playerRef.GetCurrentLocation()
	Keyword arrival = Game.GetFormFromFile(0x0056019B, "SeventySix.esm") as Keyword
	If arrival && here && playerRef.IsInInterior()
		arrival.SendStoryEvent(here, playerRef)
	EndIf
	Keyword globalChanged = Game.GetFormFromFile(0x003F840E, "SeventySix.esm") as Keyword
	If globalChanged
		globalChanged.SendStoryEvent(here, playerRef)
	EndIf
EndFunction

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

; Unlike the Storm quests these run only once, so they must never be stopped.
Bool Function NeedsGhoulDialogue(Int aiQuest)
	Quest dialogue = Game.GetFormFromFile(aiQuest, "SeventySix.esm") as Quest
	Return dialogue && !dialogue.IsRunning() && !dialogue.IsStarting() && !dialogue.IsStopping()
EndFunction

Location Function GhoulDialogueSite(Actor akPlayer, Location akCave)
	If akCave
		If NeedsGhoulDialogue(0x007A0A7C)
			Return akCave
		EndIf
		Return None
	EndIf
	Location camp = StormInstance(akPlayer, 0x00797F62)
	Quest transformation = Game.GetFormFromFile(0x007980FD, "SeventySix.esm") as Quest
	; The people of Radiant Hills greet the player as a new ghoul.
	If camp && transformation && transformation.IsStageDone(9000)
		If NeedsGhoulDialogue(0x0079CA0F) || NeedsGhoulDialogue(0x007A0D6C) || NeedsGhoulDialogue(0x007A0E4F)
			Return camp
		EndIf
	EndIf
	Return None
EndFunction

; Saves past the cave's first stage lack its two ghouls, and a talk that was cut short has no other way to its next stage.
; This cannot live in the quest's fragment script: other scripts do not find that one on the quest.
Function RefreshGhoulCave(Bool abPlayerInCave)
	Quest leapOfFaith = Game.GetFormFromFile(0x0078DE64, "SeventySix.esm") as Quest
	If !leapOfFaith || !leapOfFaith.IsRunning() || !leapOfFaith.IsStageDone(20)
		Return
	EndIf
	Bool finished = leapOfFaith.IsStageDone(9000)
	If finished && !abPlayerInCave
		; Asher has nothing left to say in the cave; he goes while nobody is looking.
		SetCaveGhoulAway(0x007A27BA, 0x007AB8D6, 1.0)
		; Leamon leaves whichever way he decided; as a ghoul he already stands in Radiant Hills.
		ObjectReference leamon = Game.GetFormFromFile(0x007AB8D2, "SeventySix.esm") as ObjectReference
		If leamon && leapOfFaith.IsStageDone(1400)
			leamon.Disable()
		EndIf
		Return
	EndIf
	SetCaveGhoulAway(0x007A27BB, 0x007AB8D5, 0.0)
	If finished
		Return
	EndIf
	If !leapOfFaith.IsStageDone(30) || leapOfFaith.IsStageDone(1000)
		SetCaveGhoulAway(0x007A27BA, 0x007AB8D6, 0.0)
	EndIf
	If !abPlayerInCave
		Return
	EndIf
	; Scenes need their actors loaded.
	Utility.Wait(1.0)
	Int talkID = 0
	If leapOfFaith.IsStageDone(1100)
		If !leapOfFaith.IsStageDone(1300)
			talkID = 0x007980A6
		EndIf
	ElseIf leapOfFaith.IsStageDone(410)
		If !leapOfFaith.IsStageDone(420) && !leapOfFaith.IsStageDone(500)
			talkID = 0x00797EEC
		EndIf
	ElseIf leapOfFaith.IsStageDone(405)
		talkID = 0x00797EEB
	ElseIf leapOfFaith.IsStageDone(400)
		; The player has to answer in this one; from farther away the trigger restarts it.
		ObjectReference asher = Game.GetFormFromFile(0x007AB8D6, "SeventySix.esm") as ObjectReference
		If asher && Game.GetPlayer().GetDistance(asher) < 800.0
			talkID = 0x00797EF2
		EndIf
	EndIf
	If talkID == 0
		Return
	EndIf
	Scene talk = Game.GetFormFromFile(talkID, "SeventySix.esm") as Scene
	If talk && !talk.IsPlaying()
		talk.Start()
	EndIf
EndFunction

Function SetCaveGhoulAway(Int aiAwayValue, Int aiGhoul, Float afAway)
	ActorValue awayValue = Game.GetFormFromFile(aiAwayValue, "SeventySix.esm") as ActorValue
	If awayValue
		Game.GetPlayer().SetValue(awayValue, afAway)
	EndIf
	BS01_InstSwapEnableStatePlus swap = Game.GetFormFromFile(aiGhoul, "SeventySix.esm") as BS01_InstSwapEnableStatePlus
	If swap
		swap.ApplyEnableState()
	EndIf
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
	; Radiant Hills belongs to its people, so a visitor counts as a trespasser and they attack.
	Cell radiantHills = Game.GetFormFromFile(0x0036DABA, "SeventySix.esm") as Cell
	If radiantHills
		radiantHills.SetFactionOwner(None)
	EndIf
	Location ghoulCave = StormInstance(playerRef, 0x007ABDBF)
	RefreshGhoulCave(ghoulCave != None)
	If !requested
		requested = GhoulDialogueSite(playerRef, ghoulCave)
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
