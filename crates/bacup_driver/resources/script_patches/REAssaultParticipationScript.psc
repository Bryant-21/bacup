Event OnAliasInit()
    W05_RE_AssaultAF01_QuestScript encounter = GetOwningQuest() as W05_RE_AssaultAF01_QuestScript
    If !encounter || !CurrentPlayerParticipants
        Return
    EndIf

    ; Some creature encounters bind both sides to the same list. Hitting a survivor must not count as helping them.
    REAssaultParticipationScript attackers = encounter.GetAlias(48) as REAssaultParticipationScript
    If attackers && (Self == attackers || CurrentPlayerParticipants != attackers.CurrentPlayerParticipants)
        RegisterForHitEvent(Self, Game.GetPlayer(), aiBlockFilter = 0)
    EndIf
EndEvent

Event OnHit(ObjectReference akTarget, ObjectReference akAggressor, Form akSource, Projectile akProjectile, Bool abPowerAttack, Bool abSneakAttack, Bool abBashAttack, Bool abHitBlocked, String asMaterialName)
    Actor player = Game.GetPlayer()
    W05_RE_AssaultAF01_QuestScript encounter = GetOwningQuest() as W05_RE_AssaultAF01_QuestScript
    If !encounter || !encounter.IsRunning() || !encounter.IsStageDone(20)
        Return
    EndIf
    If !abHitBlocked && akAggressor == player && CurrentPlayerParticipants && CurrentPlayerParticipants.Find(player) < 0
        CurrentPlayerParticipants.AddRef(player)
    EndIf
EndEvent

Event OnAliasShutdown()
    UnregisterForAllHitEvents(Self)
EndEvent
