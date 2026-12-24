Scriptname Fragments:Quests:QF_W05_RE_Scene_TravelersJM0_00569406 Extends Quest Hidden Const

ReferenceAlias Property Alias_TRIGGER Auto Const

Function Fragment_Stage_1000_Item_00()
    RETriggerScript encounterTrigger = Alias_TRIGGER.GetReference() as RETriggerScript
    If encounterTrigger != None && encounterTrigger.myQuest == Self
        encounterTrigger.ReArmTrigger()
    EndIf
EndFunction
