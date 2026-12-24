Event OnEffectStart(actor akTarget, actor akCaster)
	; The ScriptObject cast made the compiler resolve OnEnterBleedout on ScriptObject.
	Self.RegisterForRemoteEvent(akTarget, "OnEnterBleedout")
EndEvent

Event actor.OnEnterBleedout(actor akSender)
	; FO76 body: prefer an equipped grenade type, else the first carried one.
	Form[] grenadeTypes = Fusion:FO76.GetItemFormsWithKeywords(akSender, WeaponsGrenadesKeywordList, MustHaveAllKeywords, None)
	If akSender == None || grenadeTypes == None || grenadeTypes.Length == 0
		Return
	EndIf
	Int grenadeToUse = 0
	Int i = 0
	While i < grenadeTypes.Length
		If akSender.IsEquipped(grenadeTypes[i])
			grenadeToUse = i
			i = grenadeTypes.Length
		EndIf
		i += 1
	EndWhile
	Self.DropGrenade(akSender, grenadeTypes[grenadeToUse] as Weapon)
	If akSender == Game.GetPlayer()
		Self.ShowVaultboy()
	EndIf
EndEvent
