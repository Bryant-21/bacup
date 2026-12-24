Scriptname FOLON:FOLON_PipboyManager Extends Quest
{BACUP's replacement for London's script. London swapped the Pip-Boy for its fake one on every Pip-Boy close; here the
swap runs only while the worn Pip-Boy carries the ATTA-Boy model, and the Pip-Boy is unequipped, never removed, so its
model mod stays. The Pip-Boy menu opening always gives a player still holding the fake one their Pip-Boy back.}

Float Property UnequipDelay = 0.3 Auto
Armor Property PipboyFake Auto
Float Property VaultConsoleAnimationDuration = 7.4 Auto
Armor Property Pipboy Auto

Actor PlayerREF

Event OnInit()
	PlayerREF = Game.GetPlayer()
	RegisterForMenuOpenCloseEvent("PipboyMenu")
	RegisterForAnimationEvent(PlayerREF, "pipboyVaultConsole")
EndEvent

Bool Function WearsPad()
	ObjectMod pad = Game.GetFormFromFile({MODEL_MOD}, "{PLUGIN}") as ObjectMod
	; 30 = the 60Pipboy biped slot
	ObjectMod[] mods = PlayerREF.GetWornItemMods(30)
	Return pad && mods && mods.Find(pad) >= 0
EndFunction

Bool Function HoldsFake()
	Return PlayerREF.GetItemCount(PipboyFake) > 0
EndFunction

Event OnAnimationEvent(ObjectReference akSource, String asEventName)
	If akSource == PlayerREF && asEventName == "pipboyVaultConsole" && HoldsFake()
		PlayerREF.EquipItem(Pipboy, False, True)
		Utility.Wait(VaultConsoleAnimationDuration)
		PlayerREF.EquipItem(PipboyFake, False, True)
	EndIf
EndEvent

Event OnMenuOpenCloseEvent(String asMenuName, Bool abOpening)
	If asMenuName != "PipboyMenu"
		Return
	EndIf
	If abOpening
		If HoldsFake()
			PlayerREF.RemoveItem(PipboyFake, 1, True)
			If PlayerREF.GetItemCount(Pipboy) == 0
				PlayerREF.AddItem(Pipboy, 1, True)
			EndIf
			PlayerREF.EquipItem(Pipboy, False, True)
		EndIf
	ElseIf WearsPad()
		Utility.Wait(UnequipDelay)
		PlayerREF.UnequipItem(Pipboy, False, True)
		PlayerREF.EquipItem(PipboyFake, False, True)
	EndIf
EndEvent
