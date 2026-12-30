Bool Function IsLocalLaunchPrepComplete()
    Quest personalQuest = Game.GetFormFromFile(0x003E03AA, "SeventySix.esm") as Quest
    Return personalQuest != None && personalQuest.IsStageDone(530)
EndFunction

Function SayLocalTopic(Topic akTopic)
    Actor launchVoice = NukeLaunchVoice.GetReference() as Actor
    If launchVoice != None && akTopic != None
        launchVoice.Say(akTopic)
    EndIf
EndFunction

Event OnAliasInit()
    ObjectReference targetingComputer = GetReference()
    If targetingComputer != None
        targetingComputer.BlockActivation(True, False)
    EndIf
EndEvent

Bool Function HasCurrentLocalCode(Actor player)
    Nuke_MasterScript codeMaster = Game.GetFormFromFile(0x003CD064, "SeventySix.esm") as Nuke_MasterScript
    If codeMaster == None || !B21:KeypadNative.Ready()
        Return False
    EndIf
    codeMaster.UpdateLocalCodeCycle()
    Return player.GetValue(CodeEnteredIndexValue) == (codeMaster.LocalCodeRevision(iSiloID) + 1) as Float
EndFunction

Event OnActivate(ObjectReference akActionRef)
    Actor player = Game.GetPlayer()
    If akActionRef != player || bPermitActivation
        Return
    EndIf
    bPermitActivation = True

    If !IsLocalLaunchPrepComplete()
        SayLocalTopic(EN07_LaunchPrepRequired)
        bPermitActivation = False
        Return
    EndIf
    If player.GetValue(LaunchCardValue) < 1.0
        SayLocalTopic(EN07_LaunchCardRequired)
        bPermitActivation = False
        Return
    EndIf
    If !HasCurrentLocalCode(player)
        SayLocalTopic(EN07_EnterCode)
        bPermitActivation = False
        Return
    EndIf
    If player.GetValue(PlayerLaunchCooldown) > Utility.GetCurrentGameTime()
        SayLocalTopic(EN07_PlayerInCooldown)
        bPermitActivation = False
        Return
    EndIf

    ; Tales, when installed, lets the player choose the target, calls LaunchAtTarget with it and tracks the blast zone.
    ScriptObject launcher
    Quest launcherQuest = Game.GetFormFromFile(0x00FFF112, "B21_TalesFromAppalachia.esm") as Quest
    If launcherQuest != None
        launcher = launcherQuest.CastAs("B21:B21_TFA_NukeLauncher")
    EndIf
    Bool handled = False
    If launcher != None
        Var[] launchArgs = new Var[2]
        launchArgs[0] = Self as ReferenceAlias
        launchArgs[1] = iSiloID
        handled = launcher.CallFunction("LaunchFromSilo", launchArgs) as Bool
    EndIf
    If !handled
        LaunchAtTarget(BlastTarget)
    EndIf
    bPermitActivation = False
EndEvent

Bool Function LaunchAtTarget(ObjectReference akTarget)
    Actor player = Game.GetPlayer()
    Quest masterQuest = Game.GetFormFromFile(0x002D0F67, "SeventySix.esm") as Quest
    If masterQuest != None && !masterQuest.IsRunning()
        masterQuest.Start()
    EndIf
    EN07_NukeMasterScript masterScript = masterQuest as EN07_NukeMasterScript
    ObjectReference targetingComputer = GetReference()
    Keyword awaitingLaunchKeyword = Game.GetFormFromFile(0x003A66EC, "SeventySix.esm") as Keyword
    ObjectReference awaitingLaunchRef
    If targetingComputer != None && awaitingLaunchKeyword != None
        awaitingLaunchRef = targetingComputer.GetLinkedRef(awaitingLaunchKeyword)
    EndIf
    EN07_FleeQuestStartKeyword.SendStoryEventAndWait(player.GetCurrentLocation(), awaitingLaunchRef, player)
    If masterScript == None || !masterScript.BeginLocalLaunch(iSiloID, iLaunchID, player, akTarget)
        SayLocalTopic(EN07_TargetComputerDenialTopic)
        Return False
    EndIf

    player.SetValue(LaunchCardValue, 0.0)
    player.SetValue(CodeEnteredIndexValue, 0.0)
    player.SetValue(CodeEnteredYearValue, 0.0)
    player.SetValue(EN07_Death_LaunchedNuke, 1.0)
    Float cooldownSeconds = EN07_PlayerLaunchCooldownTime.GetValue()
    If cooldownSeconds <= 0.0
        cooldownSeconds = 180.0
    EndIf
    player.SetValue(PlayerLaunchCooldown, Utility.GetCurrentGameTime() + (cooldownSeconds / 86400.0))

    ; Not blocked here: the player may still stand at the computer, and blocked furniture never lets him go. The next launch needs a new card.
    Return True
EndFunction

Function SetLocalBlastTarget(ObjectReference akTarget)
    BlastTarget = akTarget
EndFunction
