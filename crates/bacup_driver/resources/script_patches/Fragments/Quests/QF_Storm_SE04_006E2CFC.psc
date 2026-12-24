Function Fragment_Stage_0100_Item_00()
    Alias_Raider.TryToEnable()
    Alias_BrotherhoodScribe.TryToEnable()
    Alias_Settler.TryToEnable()
EndFunction

Function Fragment_Stage_0150_Item_00()
    If Storm_SE04_TalkScene != None && !Storm_SE04_TalkScene.IsPlaying()
        Storm_SE04_TalkScene.Start()
    EndIf
EndFunction

Function Fragment_Stage_0300_Item_00()
    Actor raider = Alias_Raider.GetActorReference()
    Actor scribe = Alias_BrotherhoodScribe.GetActorReference()
    If raider && scribe && !IsStageDone(9990)
        raider.StartCombat(scribe)
        scribe.StartCombat(raider)
    EndIf
EndFunction
