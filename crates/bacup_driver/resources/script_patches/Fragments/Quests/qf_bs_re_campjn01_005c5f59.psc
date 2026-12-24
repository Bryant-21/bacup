Function Fragment_Stage_0010_Item_00()
    If Alias_ClutterMarkerEnable.GetReference() != None
        Alias_ClutterMarkerEnable.GetReference().Enable()
    EndIf
    If Alias_ClutterMarkerDisable.GetReference() != None
        Alias_ClutterMarkerDisable.GetReference().Disable()
    EndIf
    Quests:BS_RE_CampJN01:BS_RE_CampJN01 camp = (Self as Quest) as Quests:BS_RE_CampJN01:BS_RE_CampJN01
    If camp != None
        camp.PrepareCampTech()
    EndIf
    ; Felton Reed's greeting asks for exactly stage 100 and FO76's server set it.
    SetStage(100)
EndFunction

Function Fragment_Stage_0210_Item_00()
    SetStage(300)
EndFunction

Function Fragment_Stage_0220_Item_00()
    Game.GetPlayer().ModValue(Reputation_AV_Crater, Rep_Mod_Add_Small.GetValue())
    SetStage(300)
EndFunction

Function Fragment_Stage_0230_Item_00()
    Game.GetPlayer().ModValue(Reputation_AV_Crater, Rep_Mod_Add_Medium.GetValue())
    SetStage(300)
EndFunction

Function Fragment_Stage_1000_Item_00()
    Quests:BS_RE_CampJN01:BS_RE_CampJN01 camp = (Self as Quest) as Quests:BS_RE_CampJN01:BS_RE_CampJN01
    If camp != None
        camp.ClearCampTech()
    EndIf
    RETriggerScript triggerScript = Alias_TRIGGER.GetReference() as RETriggerScript
    If triggerScript != None && triggerScript.myQuest == Self
        triggerScript.ReArmTrigger()
    EndIf
EndFunction
