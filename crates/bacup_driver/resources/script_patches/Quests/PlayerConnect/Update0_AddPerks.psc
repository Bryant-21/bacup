Event OnQuestInit()
	Actor player = Game.GetPlayer()
	Int i = 0
	While i < PerksToAdd.Length
		Perk toAdd = PerksToAdd[i]
		If toAdd && !player.HasPerk(toAdd)
			player.AddPerk(toAdd)
		EndIf
		i += 1
	EndWhile
	; Event-scoped: stopping lets the next Player Connect event start it again.
	Stop()
EndEvent
