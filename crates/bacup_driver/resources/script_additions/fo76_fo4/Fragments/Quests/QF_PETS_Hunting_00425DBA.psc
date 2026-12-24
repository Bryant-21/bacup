Scriptname Fragments:Quests:QF_PETS_Hunting_00425DBA Extends Quest Hidden Const

; FO76 ships no PEX for this fragment script (server-only), so a member patch has no skeleton to splice into.
; Stage 200 spawns via defaultquestencounterwavescript; 211 is a debug stage.
RefCollectionAlias Property Alias_WaveEnemies Auto Const
ReferenceAlias Property Alias_PlayerAlias Auto Const

Function Fragment_Stage_0100_Item_00()
	SetObjectiveDisplayed(100, True)
EndFunction

Function Fragment_Stage_0200_Item_00()
EndFunction

Function Fragment_Stage_0210_Item_00()
	SetObjectiveCompleted(100, True)
	SetObjectiveDisplayed(210, True)
EndFunction

Function Fragment_Stage_0211_Item_00()
EndFunction

Function Fragment_Stage_9000_Item_00()
	CompleteAllObjectives()
	Stop()
EndFunction
