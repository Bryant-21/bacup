Function Fragment_Stage_0001_Item_00()
	If QuestStartedAt.GetLocation() == CamdenPark.GetLocation()
		SetStage(20)
	Else
		SetStage(10)
	EndIf
EndFunction

Function Fragment_Stage_0010_Item_00()
	SetObjectiveDisplayed(10, True)
EndFunction

Function Fragment_Stage_0020_Item_00()
	SetObjectiveDisplayed(20, True)
EndFunction

Function Fragment_Stage_0100_Item_00()
	SetObjectiveCompleted(10, True)
	SetObjectiveCompleted(20, True)
	SetObjectiveDisplayed(100, True)
	Attract.Start()
EndFunction

Function Fragment_Stage_0200_Item_00()
	SecurityWelcome.Start()
	mtr04_gamescomplete activityTracker = (Self as Quest) as mtr04_gamescomplete
	If activityTracker != None
		activityTracker.ScheduleSecurityWelcome()
	EndIf
EndFunction

Function Fragment_Stage_0300_Item_00()
	SetObjectiveCompleted(100, True)
	SetObjectiveDisplayed(300, True)
	ObjectReference lockerRef = Locker.GetReference()
	If lockerRef != None && lockerRef.GetItemCount(UniformItem) < 1
		lockerRef.AddItem(UniformItem, 1, False)
	EndIf
EndFunction

Function Fragment_Stage_0700_Item_00()
	SetObjectiveCompleted(300, True)
	SetObjectiveDisplayed(400, True)
EndFunction

Function Fragment_Stage_0750_Item_00()
	SetObjectiveCompleted(400, True)
	If QSTMTR04TimecardPunch != None
		QSTMTR04TimecardPunch.Play(Alias_Timeclock.GetReference())
	EndIf
	SetStage(800)
EndFunction

Function Fragment_Stage_0800_Item_00()
	SetObjectiveDisplayed(500, True)
	Nag.Start()

	mtr04_gamescomplete activityTracker = (Self as Quest) as mtr04_gamescomplete
	If activityTracker != None
		activityTracker.ResetActivityCompletion()
	EndIf

	; A rejected story event leaves the game unplayed. Re-punching retries only missing games.
	If Alias_Timeclock != None && Alias_Timeclock.GetReference() != None
		RegisterForRemoteEvent(Alias_Timeclock.GetReference(), "OnActivate")
	EndIf
	RequestCalibrationGames()
EndFunction

Event ObjectReference.OnActivate(ObjectReference akSender, ObjectReference akActivator)
	If akActivator == Game.GetPlayer() && IsRunning() && IsStageDone(800) && !IsStageDone(900) && akSender == Alias_Timeclock.GetReference()
		RequestCalibrationGames()
	EndIf
EndEvent

Event OnQuestShutdown()
	UnregisterForAllRemoteEvents()
EndEvent

Function RequestCalibrationGames()
	RequestCalibrationGame(DrossQuest, DrossQuestKeyword, 0)
	RequestCalibrationGame(LuckyQuest, LuckyQuestKeyword, 1)
	RequestCalibrationGame(ChowQuest, ChowQuestKeyword, 2)
EndFunction

Function RequestCalibrationGame(Quest akGame, Keyword akStartKeyword, Int aiActivityIndex)
	If akGame == None || akGame.IsRunning()
		Return
	EndIf
	If akGame.IsCompleted()
		mtr04_gamescomplete activityTracker = (Self as Quest) as mtr04_gamescomplete
		If activityTracker != None && (akGame.IsStageDone(900) || akGame.IsStageDone(1000))
			activityTracker.ActivityCompleted(aiActivityIndex)
		EndIf
		Return
	EndIf

	If akStartKeyword != None
		akStartKeyword.SendStoryEventAndWait(CamdenPark.GetLocation(), Alias_Player.GetReference())
	EndIf
EndFunction

Function Fragment_Stage_0900_Item_00()
	UnregisterForAllRemoteEvents()
	SetObjectiveCompleted(500, True)
	SetObjectiveDisplayed(800, True)
EndFunction

Function Fragment_Stage_1000_Item_00()
	SetObjectiveCompleted(800, True)
	SetObjectiveDisplayed(900, True)
	BossIntro.Start()
	mtr04_gamescomplete activityTracker = (Self as Quest) as mtr04_gamescomplete
	If activityTracker != None
		activityTracker.ScheduleBossMeeting()
	EndIf
EndFunction

Function Fragment_Stage_1001_Item_00()
	SetObjectiveDisplayed(1000, True)
EndFunction

Function Fragment_Stage_2000_Item_00()
	CompleteAllObjectives()
	CompleteQuest()
	Stop()
EndFunction
