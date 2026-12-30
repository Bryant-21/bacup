Function Fragment_Stage_0100_Item_00()
	Actor player = GetPlayerActor()
	If player && COMP_Astronaut_Outtro_Keycard_ATHENA && player.GetItemCount(COMP_Astronaut_Outtro_Keycard_ATHENA) == 0
		player.AddItem(COMP_Astronaut_Outtro_Keycard_ATHENA, 1, True)
	EndIf
	ObjectReference mapMarker = Alias_MapMarker.GetReference()
	If mapMarker
		mapMarker.Enable()
	EndIf
	; RunOnStart "START: Quest" hands straight to 200 "GO TO: Find ATHENA"; nothing else sets 200.
	If !IsStageDone(200)
		SetStage(200)
	EndIf
EndFunction

Function Fragment_Stage_0200_Item_00()
	DisplayObjectiveOnce(200)
EndFunction

Function Fragment_Stage_0500_Item_00()
	CompleteObjectiveOnce(200)
	DisplayObjectiveOnce(1000)
EndFunction

Function Fragment_Stage_1000_Item_00()
	; Nothing sets 500 (ATHENA's room entry), so 1000 is where "Find ATHENA" stops being current.
	CompleteObjectiveOnce(200)
	DisplayObjectiveOnce(1000)
EndFunction

Function Fragment_Stage_1050_Item_00()
	; Both instanced travel-to-ATHENA packages are conditioned on GetStageDone(1050).
	; The room they wait in has no way out.
	ObjectReference entrance = Alias_XMarker_ATHENAroom_Entrance.GetReference()
	Actor emerson = Alias_Emerson_Instanced.GetActorReference()
	Actor astronaut = Alias_Astronaut_Instanced.GetActorReference()
	If entrance && emerson && astronaut
		emerson.MoveTo(entrance)
		astronaut.MoveTo(entrance)
		; ARTEMIS radiates. They take that for an attack, strike back, and a fight cuts off their talk with A.T.H.E.N.A.
		emerson.SetGhost()
		astronaut.SetGhost()
	EndIf
	EvaluateInstancedActor(Alias_Emerson_Instanced)
	EvaluateInstancedActor(Alias_Astronaut_Instanced)
EndFunction

Function Fragment_Stage_2000_Item_00()
	If COMP_Astronaut_Quest_Outtro_CHOICE && !COMP_Astronaut_Quest_Outtro_CHOICE.IsPlaying()
		COMP_Astronaut_Quest_Outtro_CHOICE.Start()
	EndIf
EndFunction

Function Fragment_Stage_3000_Item_00()
	CompleteObjectiveOnce(1000)
	DisplayObjectiveOnce(3000)
EndFunction

Function Fragment_Stage_3060_Item_00()
	DisplayObjectiveOnce(3060)
	DisplayObjectiveOnce(3100)
EndFunction

Function Fragment_Stage_3090_Item_00()
	SetChoiceValues(False)
	If COMP_Astronaut_Quest_Outtro_ATHENAShutdown && !COMP_Astronaut_Quest_Outtro_ATHENAShutdown.IsPlaying()
		COMP_Astronaut_Quest_Outtro_ATHENAShutdown.Start()
	EndIf
	If !IsStageDone(4000)
		SetStage(4000)
	EndIf
EndFunction

Function Fragment_Stage_3100_Item_00()
	If COMP_Astronaut_Quest_Outtro_TransferScene && !COMP_Astronaut_Quest_Outtro_TransferScene.IsPlaying()
		COMP_Astronaut_Quest_Outtro_TransferScene.Start()
	EndIf
EndFunction

Function Fragment_Stage_3110_Item_00()
	ObjectReference soundMarker = Alias_TransferSoundMarker.GetReference()
	If QSTMassFusionPowerDown && soundMarker
		QSTMassFusionPowerDown.Play(soundMarker)
	EndIf
EndFunction

Function Fragment_Stage_3190_Item_00()
	SetChoiceValues(True)
EndFunction

Function Fragment_Stage_3197_Item_00()
	ObjectReference assaultron = Alias_Assaultron_Instanced.GetReference()
	If assaultron
		assaultron.Disable()
	EndIf
EndFunction

Function Fragment_Stage_3200_Item_00()
	DisplayObjectiveOnce(3060)
	DisplayObjectiveOnce(3100)
EndFunction

Function Fragment_Stage_3290_Item_00()
	SetChoiceValues(True)
	; The console reroute plays the transfer: TransferScene's SCQS sets 3110 on begin and 5000 on end.
	If COMP_Astronaut_Quest_Outtro_TransferScene && !COMP_Astronaut_Quest_Outtro_TransferScene.IsPlaying()
		COMP_Astronaut_Quest_Outtro_TransferScene.Start()
	EndIf
	Utility.Wait(2.0)
	If !IsStageDone(3110) && !IsStageDone(5000)
		SetStage(5000)
	EndIf
EndFunction

Function Fragment_Stage_3500_Item_00()
	CompleteObjectiveOnce(3500)
EndFunction

Function Fragment_Stage_3510_Item_00()
	SetChoiceValues(False)
	If COMP_Astronaut_Quest_Outtro_ATHENAShutdown && !COMP_Astronaut_Quest_Outtro_ATHENAShutdown.IsPlaying()
		COMP_Astronaut_Quest_Outtro_ATHENAShutdown.Start()
	EndIf
	If !IsStageDone(4000)
		SetStage(4000)
	EndIf
EndFunction

Function Fragment_Stage_3520_Item_00()
	SetChoiceValues(True)
	If COMP_Astronaut_Quest_Outtro_TransferScene && !COMP_Astronaut_Quest_Outtro_TransferScene.IsPlaying()
		COMP_Astronaut_Quest_Outtro_TransferScene.Start()
	EndIf
EndFunction

Function Fragment_Stage_3600_Item_00()
	CompleteObjectiveOnce(3600)
EndFunction

Function Fragment_Stage_4000_Item_00()
	SetChoiceValues(False)
	OpenLocalWrapUp()
EndFunction

Function Fragment_Stage_4100_Item_00()
	CompleteObjectiveOnce(4000)
	DisplayObjectiveOnce(6000)
EndFunction

Function Fragment_Stage_4200_Item_00()
	; The instanced Astronaut's exit package (AstronautToATHENA-EXITmarkerEND) is conditioned on 4200.
	EvaluateInstancedActor(Alias_Astronaut_Instanced)
EndFunction

Function Fragment_Stage_5000_Item_00()
	SetChoiceValues(True)
	OpenLocalWrapUp()
EndFunction

Function Fragment_Stage_5100_Item_00()
	CompleteObjectiveOnce(4000)
	DisplayObjectiveOnce(6000)
EndFunction

Function Fragment_Stage_6000_Item_00()
	CompleteObjectiveOnce(3500)
	CompleteObjectiveOnce(3600)
	CompleteObjectiveOnce(4000)
	DisplayObjectiveOnce(6000)
	ObjectReference mapMarker = Alias_MapMarker.GetReference()
	If mapMarker
		mapMarker.Disable()
	EndIf
EndFunction

Function Fragment_Stage_9100_Item_00()
	CompleteObjectiveOnce(6000)
	Actor player = GetPlayerActor()
	If player && COMP_AV_Astronaut_FinaleComplete
		player.SetValue(COMP_AV_Astronaut_FinaleComplete, 1.0)
	EndIf
	CompanionScript astronaut = Alias_Astronaut.GetActorReference() as CompanionScript
	If astronaut && astronaut.CampQuest && astronaut.CampQuest.IsRunning() && !astronaut.CampQuest.IsStageDone(astronaut.CampQuestCompletionStage)
		astronaut.CampQuest.SetStage(astronaut.CampQuestCompletionStage)
	EndIf
	CompleteQuest()
	If !IsStageDone(9999)
		SetStage(9999)
	EndIf
EndFunction

Function Fragment_Stage_9990_Item_00()
	FailAllObjectives()
	If !IsStageDone(9999)
		SetStage(9999)
	EndIf
EndFunction

Function Fragment_Stage_9999_Item_00()
	Actor player = GetPlayerActor()
	If player && COMP_Astronaut_Outtro_Keycard_ATHENA && player.GetItemCount(COMP_Astronaut_Outtro_Keycard_ATHENA) > 0
		player.RemoveItem(COMP_Astronaut_Outtro_Keycard_ATHENA, 1, True)
	EndIf
	ObjectReference mapMarker = Alias_MapMarker.GetReference()
	If mapMarker
		mapMarker.Disable()
	EndIf
	Stop()
EndFunction

Actor Function GetPlayerActor()
	Actor player = Alias_Player.GetActorReference()
	If !player
		player = Game.GetPlayer()
		If player
			Alias_Player.ForceRefIfEmpty(player)
		EndIf
	EndIf
	Return player
EndFunction

Function EvaluateInstancedActor(ReferenceAlias instancedAlias)
	Actor instancedActor = instancedAlias.GetActorReference()
	If instancedActor
		instancedActor.EvaluatePackage()
	EndIf
EndFunction

Function DisplayObjectiveOnce(Int objective)
	If !IsObjectiveDisplayed(objective) && !IsObjectiveCompleted(objective) && !IsObjectiveFailed(objective)
		SetObjectiveDisplayed(objective)
	EndIf
EndFunction

Function CompleteObjectiveOnce(Int objective)
	If IsObjectiveDisplayed(objective) && !IsObjectiveCompleted(objective) && !IsObjectiveFailed(objective)
		SetObjectiveCompleted(objective)
	EndIf
EndFunction

Function SetChoiceValues(Bool savedAthena)
	Actor player = GetPlayerActor()
	If !player
		Return
	EndIf
	If COMP_AV_Astronaut_Outtro_MadeATHENAChoice
		player.SetValue(COMP_AV_Astronaut_Outtro_MadeATHENAChoice, 1.0)
	EndIf
	If COMP_AV_Astronaut_PlayerChoice_SavedAthena
		If savedAthena
			player.SetValue(COMP_AV_Astronaut_PlayerChoice_SavedAthena, 1.0)
		Else
			player.SetValue(COMP_AV_Astronaut_PlayerChoice_SavedAthena, 0.0)
		EndIf
	EndIf
EndFunction

Function OpenLocalWrapUp()
	CompleteObjectiveOnce(3000)
	CompleteObjectiveOnce(3060)
	CompleteObjectiveOnce(3100)
	DisplayObjectiveOnce(3500)
	DisplayObjectiveOnce(3600)
	DisplayObjectiveOnce(4000)
EndFunction

; The VMAD binds these: section headers, OBSOLETE stages, and steps with no recoverable job
; (1055 scene beat; 3250-3258 terminal login routes, which the converted TERM never sets).
Function Fragment_Stage_0000_Item_00()
EndFunction

Function Fragment_Stage_0099_Item_00()
EndFunction

Function Fragment_Stage_0290_Item_00()
EndFunction

Function Fragment_Stage_0300_Item_00()
EndFunction

Function Fragment_Stage_0390_Item_00()
EndFunction

Function Fragment_Stage_0400_Item_00()
EndFunction

Function Fragment_Stage_0490_Item_00()
EndFunction

Function Fragment_Stage_0999_Item_00()
EndFunction

Function Fragment_Stage_1055_Item_00()
EndFunction

Function Fragment_Stage_1999_Item_00()
EndFunction

Function Fragment_Stage_3250_Item_00()
EndFunction

Function Fragment_Stage_3255_Item_00()
EndFunction

Function Fragment_Stage_3256_Item_00()
EndFunction

Function Fragment_Stage_3257_Item_00()
EndFunction

Function Fragment_Stage_3258_Item_00()
EndFunction

Function Fragment_Stage_3999_Item_00()
EndFunction

Function Fragment_Stage_8999_Item_00()
EndFunction
