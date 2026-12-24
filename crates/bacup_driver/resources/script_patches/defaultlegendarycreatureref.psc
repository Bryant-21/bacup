; FO76 forced these bosses legendary on the server. Tales gives an enemy the stars its EpicRankAV
; (2129A2) asks for; every forced-legendary patch writes that value.
Event OnLoad()
    ApplyForcedLegendaryRank()
EndEvent

Function ApplyForcedLegendaryRank()
    Actor target = (Self as ObjectReference) as Actor
    If !bForceLegendary || target == None || target.IsDead()
        Return
    EndIf
    ActorValue rankValue = Game.GetFormFromFile(0x002129A2, "SeventySix.esm") as ActorValue
    If rankValue == None || target.GetValue(rankValue) > 0.0
        Return
    EndIf
    Int rank = LegendaryRank
    If rank < 1
        rank = 1
    ElseIf rank > 5
        rank = 5
    EndIf
    target.SetValue(rankValue, rank as Float)
EndFunction
