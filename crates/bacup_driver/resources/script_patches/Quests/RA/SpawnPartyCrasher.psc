Event OnQuestInit()
    B21PartyCrasherRolled = False
EndEvent

Event OnStageSet(Int auiStageID, Int auiItemID)
    If auiStageID == questCompleteStage
        RollPartyCrasher()
    EndIf
EndEvent

; A successful event may be crashed once per run by one creature from the list.
Function RollPartyCrasher()
    If B21PartyCrasherRolled || SpawnList == None || SpawnList.Length == 0
        Return
    EndIf
    B21PartyCrasherRolled = True
    Quest owner = Self as Quest
    DefaultEventQuest eventQuest = owner as DefaultEventQuest
    If eventQuest != None && !eventQuest.IsPlayerParticipating()
        Return
    EndIf
    PartyCrashers crasher = SpawnList[Utility.RandomInt(0, SpawnList.Length - 1)]
    If crasher == None || crasher.CreatureToSpawn == None || crasher.SpawnMarker == None || crasher.SpawnChance == None
        Return
    EndIf
    ObjectReference marker = crasher.SpawnMarker.GetReference()
    If marker == None || Utility.RandomFloat(0.0, 1.0) >= crasher.SpawnChance.GetValue()
        Return
    EndIf
    Actor spawned = marker.PlaceActorAtMe(crasher.CreatureToSpawn)
    If spawned == None
        Return
    EndIf
    ApplyPartyCrasherRank(spawned, crasher.EpicRank)
    Actor playerRef = Game.GetPlayer()
    If playerRef != None && playerRef.GetDistance(marker) <= NearbyPlayerRange as Float
        If crasher.SpawnSoundEffect != None
            crasher.SpawnSoundEffect.Play(playerRef)
        EndIf
        If PartyCrasherSpawnMessage != None
            PartyCrasherSpawnMessage.Show()
        EndIf
    EndIf
EndFunction

; Tales gives an enemy the stars its EpicRankAV asks for.
Function ApplyPartyCrasherRank(Actor akActor, Int aiRank)
    If aiRank <= 0
        Return
    EndIf
    ActorValue rankValue = Game.GetFormFromFile(0x002129A2, "SeventySix.esm") as ActorValue
    If rankValue == None
        Return
    EndIf
    If aiRank > 5
        aiRank = 5
    EndIf
    akActor.SetValue(rankValue, aiRank as Float)
EndFunction
