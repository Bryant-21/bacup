Scriptname FOLON:NeeherPipboyTakeScript Extends ObjectReference Const
{BACUP's replacement for London's script. London started the pickup animation first and handed out the Pip-Boy during
it; here the player wears the ATTA-Boy, with its arm animations in place, before the animation starts.}

Keyword Property PowerArmorKeyword Auto Const
ObjectReference Property OurFurn Auto Const
Message Property Folon_CombatNoTake Auto Const
Quest Property FOLON_MQ102 Auto Const

Event OnActivate(ObjectReference akActionRef)
	Actor player = Game.GetPlayer()
	If akActionRef != player || player.WornHasKeyword(PowerArmorKeyword)
		Return
	EndIf
	If player.IsInCombat()
		Folon_CombatNoTake.Show()
		Return
	EndIf
	BlockActivation(True, True)
	FOLON_MQ102.SetStage(40)
	; stage 40 gives every control back: hold the player until the animation takes over
	InputEnableLayer hold = InputEnableLayer.Create()
	hold.DisablePlayerControls(True, True, True, False, True, True, False, True, True, True, True)
	WearPad(player)
	hold.Delete()
	OurFurn.Activate(player)
	Disable()
	RegisterForMenuOpenCloseEvent("PipboyMenu")
EndEvent

Function WearPad(Actor player)
	; stage 40 adds and equips a plain Pip-Boy, then starts the manager quest
	Quest manager = Game.GetFormFromFile(0x1C1C01, "{PLUGIN}") as Quest
	Int polls = 0
	While !manager.IsRunning() && polls < 30
		Utility.Wait(0.1)
		polls += 1
	EndWhile
	Form pipboy = Game.GetFormFromFile(0x021B3B, "Fallout4.esm")
	ObjectReference pad = player.PlaceAtMe(pipboy, 1, False, True)
	If !pad.AttachMod(Game.GetFormFromFile({MODEL_MOD}, "{PLUGIN}") as ObjectMod)
		pad.Delete()
		Return
	EndIf
	player.RemoveItem(pipboy, -1, True)
	player.AddItem(pad, 1, True)
	player.EquipItem(pipboy, False, True)
	; the framework puts this keyword on the player when it switches the arm animations
	Keyword arms = Game.GetFormFromFile({ACTOR_KEYWORD}, "{PLUGIN}") as Keyword
	polls = 0
	While !player.HasKeyword(arms) && polls < 30
		Utility.Wait(0.1)
		polls += 1
	EndWhile
EndFunction

Event OnMenuOpenCloseEvent(String asMenuName, Bool abOpening)
	If asMenuName == "PipboyMenu" && !abOpening
		UnregisterForMenuOpenCloseEvent("PipboyMenu")
		FOLON_MQ102.SetStage(45)
	EndIf
EndEvent
