; akRef2 is optional so the existing no-argument callers are unaffected; it exists for
; DefaultOnReadSendStoryEvent's SendContainerAsRef2, the only carrier that has a second
; reference worth sending.
Function SendConfiguredStoryEvent(ObjectReference akRef2 = None)
    If MyStoryManagerKeyword == None || PlayerIsBlockedFromNewInstance()
        Return
    EndIf

    Location eventLocation = akLoc
    If eventLocation == None
        eventLocation = GetCurrentLocation()
    EndIf

    ObjectReference eventReference = akRef1
    If eventReference == None
        eventReference = Self
    EndIf

    If ShowTraces
        Debug.Trace(Self + " sending story event " + MyStoryManagerKeyword)
    EndIf
    MyStoryManagerKeyword.SendStoryEvent(eventLocation, eventReference, akRef2, iValue1, iValue2)
EndFunction

; The FO76 source documents these three gates on the properties themselves: an active-quest
; keyword or a completed actor value on the player or this reference, or the player having
; completed QuestCompletionToCheck QuestCompletedMaxCount times, blocks a new quest instance.
; Without them a poster or start trigger restarts its quest after completion (Home Expansion,
; bacup#240). FO4 keeps no completion count, so a max count above 1 cannot be honoured and
; does not block.
Bool Function PlayerIsBlockedFromNewInstance()
    Actor player = Game.GetPlayer()
    If QuestActiveKeyword != None && (player.HasKeyword(QuestActiveKeyword) || HasKeyword(QuestActiveKeyword))
        Return True
    EndIf
    If QuestCompletedActorValue != None && !IsDailyResetGate(QuestCompletedActorValue) && (player.GetValue(QuestCompletedActorValue) > 0.0 || GetValue(QuestCompletedActorValue) > 0.0)
        Return True
    EndIf
    Return QuestCompletionToCheck != None && QuestCompletedMaxCount == 1 && !IsDailyResetGate(QuestCompletionToCheck) && QuestCompletionToCheck.IsCompleted()
EndFunction

; FO76's daily cycle clears these completion gates; nothing in FO4 does, so honouring them would
; lock the repeatable dailies after one run: W05_Daily_R01 (54FA50, start trigger 54FA95),
; W05_Daily_R02_Retirement (54DCF9, trigger 55274E) and W05_Daily_Photo_Completed (548797,
; marker 548795), Target Rich Environment (04C314) and Pass the Buck (04C429).
; Their active-quest keyword gate still applies.
Bool Function IsDailyResetGate(Form akGate)
    Return akGate == Game.GetFormFromFile(0x0054FA50, "SeventySix.esm") || akGate == Game.GetFormFromFile(0x0054DCF9, "SeventySix.esm") || akGate == Game.GetFormFromFile(0x00548797, "SeventySix.esm") || akGate == Game.GetFormFromFile(0x0004C314, "SeventySix.esm") || akGate == Game.GetFormFromFile(0x0004C429, "SeventySix.esm")
EndFunction
