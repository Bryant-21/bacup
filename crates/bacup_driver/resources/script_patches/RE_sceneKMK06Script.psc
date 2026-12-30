; RE_SceneKMK06 vertibird flyover. Vertibird01 always appears; the initially disabled Vertibird02/03 each join with
; their enableChance (0.25 / 0.10). Each one's scene reports SceneDoneStage on its own.
Event OnQuestInit()
    If Vertibirds == None
        Return
    EndIf
    Int index = 0
    While index < Vertibirds.Length
        vertibirdData entry = Vertibirds[index]
        If entry != None && entry.Alias_Vertibird != None
            ObjectReference vertibird = entry.Alias_Vertibird.GetReference()
            LiftAboveCenter(vertibird as Actor, index)
            If vertibird != None && vertibird.IsDisabled() && Utility.RandomFloat(0.0, 1.0) <= entry.enableChance
                vertibird.Enable()
            EndIf
        EndIf
        index += 1
    EndWhile
    If !IsStageDone(10)
        SetStage(10)
    EndIf
EndEvent

Event OnStageSet(Int auiStageID, Int auiItemID)
    If !IsStageDone(10) || IsStopping() || Vertibirds == None
        Return
    EndIf
    Int index = 0
    While index < Vertibirds.Length
        vertibirdData entry = Vertibirds[index]
        If entry != None && entry.Alias_Vertibird != None && !IsStageDone(entry.SceneDoneStage)
            ObjectReference vertibird = entry.Alias_Vertibird.GetReference()
            If vertibird != None && !vertibird.IsDisabled()
                Return
            EndIf
        EndIf
        index += 1
    EndWhile
    Stop()
EndEvent

; The birds were to come in from a marker at the edge of the world. FO4 creates them at the encounter instead, and they
; leave for the nearest of those markers.
Function LiftAboveCenter(Actor akVertibird, Int aiIndex)
    ObjectReference center = (GetAlias(1) as ReferenceAlias).GetReference()
    If akVertibird == None || center == None
        Return
    EndIf
    Float side = 2500.0
    If aiIndex == 1
        side = -2500.0
    EndIf
    akVertibird.SetPosition(center.GetPositionX() + side, center.GetPositionY() + side, center.GetPositionZ() + 2500.0)
    Int[] markers = new Int[6]
    markers[0] = 0x00784E8C
    markers[1] = 0x00019480
    markers[2] = 0x00019BEA
    markers[3] = 0x00019478
    markers[4] = 0x000905EA
    markers[5] = 0x00004048
    ObjectReference edge
    Float nearest
    Int index = 0
    While index < markers.Length
        ObjectReference marker = Game.GetFormFromFile(markers[index], "SeventySix.esm") as ObjectReference
        If marker != None
            Float dx = marker.GetPositionX() - center.GetPositionX()
            Float dy = marker.GetPositionY() - center.GetPositionY()
            If edge == None || dx * dx + dy * dy < nearest
                edge = marker
                nearest = dx * dx + dy * dy
            EndIf
        EndIf
        index += 1
    EndWhile
    Keyword leavesFor = Game.GetFormFromFile(0x0033A7E4, "SeventySix.esm") as Keyword
    If edge != None && leavesFor != None
        akVertibird.SetLinkedRef(edge, leavesFor)
    EndIf
    akVertibird.SetAllowFlying(True)
    akVertibird.EvaluatePackage()
EndFunction
