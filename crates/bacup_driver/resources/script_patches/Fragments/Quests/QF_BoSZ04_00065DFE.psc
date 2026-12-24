Function Fragment_Stage_0001_Item_00()
	Debug.Trace("[B21 BoSZ04] Quest stage 1 fragment running quest=" + Self as String, 0)
	Actor playerRef = Game.GetPlayer()
	If playerRef != None && pBoSz04StartedAV != None
		playerRef.SetValue(pBoSz04StartedAV, 1.0)
	EndIf
	; This stage carries no objective. DefaultDailyQuestScript.OnStoryScript is what moves
	; the quest to stage 100 (region daily) or 25 (Brotherhood start keyword); arm a
	; fallback so a story event that never reaches this quest cannot strand it here.
	CancelTimer(65331)
	StartTimer(5.0, 65331)
EndFunction

Event OnTimer(Int aiTimerID)
	If aiTimerID != 65331
		Return
	EndIf
	; Any stage past the two on-start stages means a real route already took over: the
	; region daily sets 100, the Brotherhood keyword sets 25 and Scribe Grant's terminal
	; sets 50 by itself.
	If !IsRunning() || GetCurrentStageID() > 2
		Return
	EndIf
	Debug.Trace("[B21 BoSZ04] start stage never advanced; entering the daily chain at stage 100", 0)
	SetStage(100)
EndEvent

Function Fragment_Stage_0002_Item_00()
	Debug.Trace("[B21 BoSZ04] Quest stage 2 fragment running quest=" + Self as String, 0)
	ObjectReference playerRef = Alias_Player.GetReference()
	If playerRef != None && pLvlVulture != None
		playerRef.PlaceAtMe(pLvlVulture, 1, False, False, True)
	EndIf
EndFunction

Function Fragment_Stage_0025_Item_00()
	Debug.Trace("[B21 BoSZ04] Quest stage 25 fragment running", 0)
	; Both the terminal and the mission package can advance before the story event arrives.
	If !IsStageDone(50) && !IsStageDone(75) && !IsStageDone(100)
		SetObjectiveDisplayed(25, True)
	EndIf
EndFunction

Function Fragment_Stage_0050_Item_00()
	Debug.Trace("[B21 BoSZ04] Quest stage 50 fragment running", 0)
	If IsStageDone(75) || IsStageDone(100)
		Return
	EndIf
	SetObjectiveCompleted(25, True)
	SetObjectiveDisplayed(50, True)
EndFunction

Function Fragment_Stage_0075_Item_00()
	Debug.Trace("[B21 BoSZ04] Quest stage 75 fragment running", 0)
	; Alias 3 still watches the mission package on repeat runs that start at 100.
	If IsStageDone(100)
		Return
	EndIf
	If IsObjectiveDisplayed(25)
		SetObjectiveCompleted(25, True)
	EndIf
	If IsObjectiveDisplayed(50)
		SetObjectiveCompleted(50, True)
	EndIf
	SetObjectiveDisplayed(75, True)
	; The mission package is the password: the VTU terminal's test submenu (stage 80) needs it now, not at 100.
	Actor playerRef = Game.GetPlayer()
	If playerRef != None && Alias_PlayerPasswordTracker != None && Alias_PlayerPasswordTracker.GetReference() == None
		Alias_PlayerPasswordTracker.ForceRefTo(playerRef)
	EndIf
EndFunction

Function Fragment_Stage_0080_Item_00()
	Debug.Trace("[B21 BoSZ04] Quest stage 80 fragment running", 0)
	SetObjectiveCompleted(75, True)
	SetObjectiveDisplayed(80, True)
EndFunction

Function Fragment_Stage_0095_Item_00()
	Debug.Trace("[B21 BoSZ04] Quest stage 95 fragment running", 0)
	SetObjectiveCompleted(80, True)
	SetObjectiveDisplayed(95, True)
EndFunction

Function Fragment_Stage_0100_Item_00()
	Debug.Trace("[B21 BoSZ04] Quest stage 100 fragment running", 0)
	If IsObjectiveDisplayed(75) && !IsObjectiveCompleted(75)
		SetObjectiveCompleted(75, True)
	EndIf
	If IsObjectiveDisplayed(95)
		SetObjectiveCompleted(95, True)
	EndIf
	SetObjectiveDisplayed(100, True)

	Actor playerRef = Game.GetPlayer()
	If playerRef != None && pBoSZ04HarvestSBDNAPerk != None && !playerRef.HasPerk(pBoSZ04HarvestSBDNAPerk)
		playerRef.AddPerk(pBoSZ04HarvestSBDNAPerk)
	EndIf
	; The VTU research terminal gates its test submenu on BoSZ04_HasPasswordKeyword, which
	; this alias carries. FO76 filled it server-side when the player read Mission 099-01;
	; the daily route skips that stage entirely and would find the submenu hidden.
	If playerRef != None && Alias_PlayerPasswordTracker != None && Alias_PlayerPasswordTracker.GetReference() == None
		Alias_PlayerPasswordTracker.ForceRefTo(playerRef)
	EndIf
EndFunction

Function Fragment_Stage_0200_Item_00()
	Debug.Trace("[B21 BoSZ04] Quest stage 200 fragment running", 0)
	SetObjectiveCompleted(100, True)
	SetObjectiveDisplayed(200, True)

	Actor playerRef = Game.GetPlayer()
	If playerRef != None
		If pBoSZ04HarvestSBDNAPerk != None && playerRef.HasPerk(pBoSZ04HarvestSBDNAPerk)
			playerRef.RemovePerk(pBoSZ04HarvestSBDNAPerk)
		EndIf
		If pBoSZ04VultureDNA != None && playerRef.GetItemCount(pBoSZ04VultureDNA) == 0
			playerRef.AddItem(pBoSZ04VultureDNA, 1, False)
		EndIf
	EndIf
EndFunction

Function Fragment_Stage_0300_Item_00()
	Debug.Trace("[B21 BoSZ04] Quest stage 300 fragment running", 0)
	SetObjectiveCompleted(200, True)
	SetObjectiveDisplayed(300, True)

	Actor playerRef = Game.GetPlayer()
	If playerRef != None && pBoSZ04VultureDNA != None && playerRef.GetItemCount(pBoSZ04VultureDNA) > 0
		playerRef.RemoveItem(pBoSZ04VultureDNA, 1, True)
	EndIf
	If pBoSZ04VultureDNALoadedMessage != None
		pBoSZ04VultureDNALoadedMessage.Show()
	EndIf
EndFunction

Function Fragment_Stage_0350_Item_00()
	Debug.Trace("[B21 BoSZ04] Quest stage 350 fragment running", 0)
	SetObjectiveCompleted(300, True)
	SetStage(500)
EndFunction

Function Fragment_Stage_0500_Item_00()
	Debug.Trace("[B21 BoSZ04] Quest stage 500 fragment stopping quest", 0)
	; Let B21:CurrencyQuestRewards process stage 500 item 1 before shutdown.
	Utility.Wait(1.0)
	Stop()
EndFunction

Function B21StripHarvestLoadout()
	Actor playerRef = Game.GetPlayer()
	If playerRef == None
		Return
	EndIf
	If pBoSZ04HarvestSBDNAPerk != None && playerRef.HasPerk(pBoSZ04HarvestSBDNAPerk)
		playerRef.RemovePerk(pBoSZ04HarvestSBDNAPerk)
	EndIf
	If pBoSZ04VultureDNA != None && playerRef.GetItemCount(pBoSZ04VultureDNA) > 0
		playerRef.RemoveItem(pBoSZ04VultureDNA, playerRef.GetItemCount(pBoSZ04VultureDNA), True)
	EndIf
EndFunction

Function Fragment_Stage_9900_Item_00()
	Debug.Trace("[B21 BoSZ04] Quest stage 9900 cleanup fragment running", 0)
	B21StripHarvestLoadout()
EndFunction

Event OnQuestShutdown()
	; Stage 9900 is RunOnStop, but the daily scheduler also expires an unfinished run at the
	; in-game day boundary and Reset() never runs a stage at all. The harvest perk is granted
	; at stage 100 and only given back at 200, so any shutdown in between would leave it on
	; the player for good, stacking a dead "harvest DNA" choice every day.
	CancelTimer(65331)
	B21StripHarvestLoadout()
EndEvent
