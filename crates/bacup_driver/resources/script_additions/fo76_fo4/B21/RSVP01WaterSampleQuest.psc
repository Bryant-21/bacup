Scriptname B21:RSVP01WaterSampleQuest Extends Quest

Perk Property SamplePerk Auto Const

Event OnInit()
    SyncSamplePerk()
EndEvent

Event OnQuestInit()
    SyncSamplePerk()
EndEvent

Event OnStageSet(Int auiStageID, Int auiItemID)
    SyncSamplePerk()
EndEvent

Event Actor.OnPlayerLoadGame(Actor akSender)
    If akSender == Game.GetPlayer()
        SyncSamplePerk()
    EndIf
EndEvent

Function SyncSamplePerk()
    Actor playerRef = Game.GetPlayer()
    If playerRef == None || SamplePerk == None
        Return
    EndIf
    If IsRunning() && IsStageDone(600) && !IsStageDone(605) && GetStage() < 700
        RegisterForRemoteEvent(playerRef, "OnPlayerLoadGame")
        If !playerRef.HasPerk(SamplePerk)
            playerRef.AddPerk(SamplePerk)
        EndIf
    Else
        playerRef.RemovePerk(SamplePerk)
    EndIf
EndFunction

Event OnQuestShutdown()
    UnregisterForAllEvents()
    If SamplePerk != None
        Game.GetPlayer().RemovePerk(SamplePerk)
    EndIf
EndEvent
