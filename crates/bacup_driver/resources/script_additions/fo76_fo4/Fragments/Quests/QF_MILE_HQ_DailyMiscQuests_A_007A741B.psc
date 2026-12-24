Scriptname Fragments:Quests:QF_MILE_HQ_DailyMiscQuests_A_007A741B Extends Quest Hidden Const

ReferenceAlias Property Alias_Player Auto Const
Keyword Property KW_AxelScavengerQuest Auto Const

Function Fragment_Stage_0100_Item_00()
    Actor playerRef = Alias_Player.GetActorReference()
    ; FO4 drops the provider's tier condition. Story Manager still owns the Milepost Zero gate.
    ActorValue decoratorLevel = Game.GetFormFromFile(0x00796574, "SeventySix.esm") as ActorValue
    If playerRef != None && decoratorLevel != None && playerRef.GetValue(decoratorLevel) >= 2.0 && KW_AxelScavengerQuest != None
        KW_AxelScavengerQuest.SendStoryEventAndWait(None, playerRef, playerRef)
    EndIf
    Stop()
EndFunction
