Scriptname Fragments:Perks:PRKF_Cannibal76_04B259 Extends Perk Hidden Const

; FO76 Cannibal01fo76 reuses FO4's PRKF_Cannibal_0004B259 name but binds three entries; FO4's
; PEX has only Fragment_Entry_00, so EAT CORPSE did nothing. The EXECUTE entry needs a player target
; (PvP), which FO4 never offers, so every entry runs FO4's eat-corpse body.
Function Fragment_Entry_00(ObjectReference akTargetRef, Actor akActor)
	EatCorpse(akTargetRef, 1.2)
EndFunction

Function Fragment_Entry_01(ObjectReference akTargetRef, Actor akActor)
	EatCorpse(akTargetRef, 1.2)
EndFunction

Function Fragment_Entry_02(ObjectReference akTargetRef, Actor akActor)
	EatCorpse(akTargetRef, 1.2)
EndFunction

Function EatCorpse(ObjectReference akTargetRef, Float afParticleScale)
	Actor corpse = akTargetRef as Actor
	Actor player = Game.GetPlayer()
	If corpse == None
		Return
	EndIf
	player.StartCannibal(corpse)
	Utility.Wait(0.6)
	If pBloodHeavyParticles != None
		pBloodHeavyParticles.Play(corpse, afParticleScale)
	EndIf
	If pBloodSplatterHeavy != None
		pBloodSplatterHeavy.Play(corpse)
	EndIf
	If pBloodBugPopImpactSet != None
		player.PlayImpactEffect(pBloodBugPopImpactSet, "Head", 0, 0, -1, 256, False, False)
	EndIf
	If PerkCannibalHeal != None
		PerkCannibalHeal.Cast(player, player)
	EndIf
EndFunction

Spell Property PerkCannibalHeal Auto Const
EffectShader Property pBloodHeavyParticles Auto Const
EffectShader Property pBloodSplatterHeavy Auto Const
ImpactDataSet Property pBloodBugPopImpactSet Auto Const
