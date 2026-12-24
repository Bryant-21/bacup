Scriptname B21_LotW_Script Native Hidden

; The GECK radio commands on BACUP's converted stations (BACUP fnv_script lowering emits these calls). The other GECK
; functions are Fusion:Geck's (FusionPapyrus.dll).
; Radio: the frequency a transmitter's ExtraRadioData broadcasts on (0 for none), and broadcast on/off (kept in the co-save).
Float Function GetRadioFrequency(ObjectReference akTransmitter) Global Native
Function SetRadioTransmitterActive(ObjectReference akTransmitter, Bool abActive) Global Native
Bool Function IsRadioTransmitterActive(ObjectReference akTransmitter) Global Native
; The transmitter's scene BACUP emitted for a StartRadioConversation topic; None for its looping station scene.
Scene Function GetRadioScene(ObjectReference akTransmitter, Topic akTopic) Global Native

; BACUP links every converted radio station ref to the ref its station alias holds (a beacon's position marker),
; with Fallout4.esm LinkCustom10; a ref without that link is its own transmitter.
ObjectReference Function RadioTransmitter(ObjectReference akStation) Global
	ObjectReference transmitter = akStation.GetLinkedRef(Game.GetFormFromFile(0x030972, "Fallout4.esm") as Keyword)
	If transmitter
		Return transmitter
	EndIf
	Return akStation
EndFunction

Function SetBroadcastState(ObjectReference akStation, Bool abOn) Global
	SetRadioTransmitterActive(RadioTransmitter(akStation), abOn)
EndFunction

Bool Function GetBroadcastState(ObjectReference akStation) Global
	Return IsRadioTransmitterActive(RadioTransmitter(akStation))
EndFunction

; GECK SetNPCRadio: the NPC plays the station like a radio set (EyebotRadioScript's MakeRadioReceiver).
; FO3/FNV play NPC radio about 4 dB over NPC speech and as far (fCreatureRadioMin/Max 200/2000 against fDialogMin/MaxDistance
; 125/1800). FO4's default world radio model (SOMMonoWorldRadio_01600) sits 6-30 dB under FO4 speech and is silent past
; 1600, so the Enclave eyebots were barely audible; SOMMonoWorldRadio_02500_Jukebox tracks FO4 speech + 1-3 dB to 2500.
Function SetNPCRadio(ObjectReference akNpc, Bool abOn, ObjectReference akStation) Global
	If abOn
		akNpc.MakeRadioReceiver(GetRadioFrequency(RadioTransmitter(akStation)), 1.0, Game.GetFormFromFile(0x23E390, "Fallout4.esm") as OutputModel)
	Else
		akNpc.SetRadioOn(False)
	EndIf
EndFunction

; GECK StationRef.StartRadioConversation [Topic]: the topic's scene, or the station's loop from its first topic.
; A ref plays one scene at a time, so the loop stops first; the conversation scene starts the loop again at its end.
Function StartRadioConversation(ObjectReference akStation, Topic akTopic) Global
	ObjectReference transmitter = RadioTransmitter(akStation)
	Scene loop = GetRadioScene(transmitter, None)
	Scene conversation = loop
	If akTopic
		conversation = GetRadioScene(transmitter, akTopic)
	EndIf
	If !conversation
		Return
	EndIf
	If loop
		loop.Stop()
		Int waited = 0
		While loop.IsPlaying() && waited < 20
			Utility.Wait(0.1)
			waited += 1
		EndWhile
	EndIf
	conversation.Start()
EndFunction

; GECK ShowRecipeMenu RecipeCategory: FO4's crafting menu, at once and with no furniture to sit in, listing the
; converted recipes (COBJ) whose workbench keyword is akCategory. False when it cannot open.
Bool Function ShowRecipeMenu(Keyword akCategory) Global Native

; GECK PipboyRadio On | Off | Tune StationRef.
Function PipboyRadio(String asAction, ObjectReference akStation) Global
	If asAction == "Tune" && akStation
		Game.SetPlayerRadioFrequency(GetRadioFrequency(RadioTransmitter(akStation)))
		Game.TurnPlayerRadioOn(true)
	ElseIf asAction == "Off" || asAction == "0"
		Game.TurnPlayerRadioOn(false)
	Else
		Game.TurnPlayerRadioOn(true)
	EndIf
EndFunction
