Scriptname Fragments:Quests:QF_MILE_Misc_AxelScavengerQu_007A741C Extends Quest Hidden Const

ReferenceAlias Property Alias_Player Auto Const
ActorValue Property MILE_HQ_Module_Decorator_ScavengerReady Auto Const

Function Fragment_Stage_0010_Item_00()
    ; Setting readiness to zero would suppress ordinary greetings while the scavenger group is disabled.
    SetObjectiveDisplayed(10)
EndFunction

Function Fragment_Stage_0100_Item_00()
    SetObjectiveCompleted(10)
    Actor playerRef = Alias_Player.GetActorReference()
    If playerRef != None && MILE_HQ_Module_Decorator_ScavengerReady != None
        playerRef.SetValue(MILE_HQ_Module_Decorator_ScavengerReady, 1.0)
    EndIf
    Stop()
EndFunction
