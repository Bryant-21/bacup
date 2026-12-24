Event OnLoad()
    ArmProximity()
EndEvent

Bool Function HasLaunchRecording(Actor player)
    ; X4 is the separate silo log. The main quest uses this pickup value for recording 12.
    ActorValue pickedUp = Game.GetFormFromFile(0x003D113E, "SeventySix.esm") as ActorValue
    Return (pickedUp != None && player.GetValue(pickedUp) > 0.0) || player.GetItemCount(MQ_Overseer_12_NukesHolotape) > 0
EndFunction

Function ArmProximity()
    Actor player = Game.GetPlayer()
    If HasLaunchRecording(player) || MQ_OverseerNukeHolotapeVisible.IsCompleted()
        Return
    EndIf
    RegisterForDistanceLessThanEvent(player, Self, SendEventRadius)
EndFunction

Event OnDistanceLessThan(ObjectReference akObj1, ObjectReference akObj2, Float afDistance)
    Actor player = Game.GetPlayer()
    If player.GetValue(MQ_Overseer_NukesLaunchedValue) >= 1.0 && !HasLaunchRecording(player) && !MQ_OverseerNukeHolotapeVisible.IsRunning() && !MQ_OverseerNukeHolotapeVisible.IsCompleted()
        MQ_OverseerNukeHolotapeVisible_StartKeyword.SendStoryEvent(None, Self, player)
    EndIf
    If ResetRadius > SendEventRadius
        RegisterForDistanceGreaterThanEvent(player, Self, ResetRadius)
    EndIf
EndEvent

Event OnDistanceGreaterThan(ObjectReference akObj1, ObjectReference akObj2, Float afDistance)
    ArmProximity()
EndEvent
