Event OnAliasInit()
    ; The quest starts seconds after the arrival: a player who ran down already is past the trigger (436 = half its height).
    ObjectReference stairs = GetReference()
    Actor playerRef = Game.GetPlayer()
    If stairs != None && playerRef.GetParentCell() == stairs.GetParentCell() && playerRef.GetPositionZ() <= stairs.GetPositionZ() + 436.0
        PlayIntro()
    EndIf
EndEvent

Event OnTriggerEnter(ObjectReference akActionRef)
    If akActionRef == Game.GetPlayer()
        PlayIntro()
    EndIf
EndEvent

Function PlayIntro()
    Actor playerRef = Game.GetPlayer()
    If playerRef.GetValue(W05_MQ_002P_Radical_PlayerHeardRoperIntro) > 0.0
        Return
    EndIf

    playerRef.SetValue(W05_MQ_002P_Radical_PlayerHeardRoperIntro, 1.0)
    playerRef.SetValue(W05_MQ_002P_Radical_RoperJackyEnabled, 1.0)
    ; Both speakers hang on this marker, which reads the value only when it loads.
    W05_InstSwapEnableState speakers = Game.GetFormFromFile(0x0056E820, "SeventySix.esm") as W05_InstSwapEnableState
    If speakers != None
        speakers.EvaluateSwapCriteria()
    EndIf
    If W05_DialogueRadicals_JackyRoperIntro != None && !W05_DialogueRadicals_JackyRoperIntro.IsPlaying()
        W05_DialogueRadicals_JackyRoperIntro.Start()
    EndIf
EndFunction
