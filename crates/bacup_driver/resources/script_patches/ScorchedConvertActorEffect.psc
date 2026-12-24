Event OnEffectStart(Actor akTarget, Actor akCaster)
    If akTarget != None && ScorchedConvert != None && ShouldAddKeyword
        akTarget.AddKeyword(ScorchedConvert)
    EndIf
EndEvent
