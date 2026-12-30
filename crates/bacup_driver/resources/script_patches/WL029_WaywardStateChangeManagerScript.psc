; Single-player substitute for the FO76 server round-trip.
; FO4's VM has no SendRMIToServer, so the client request resolves the state
; locally from the owning player's ChangeWaywardStates actor value instead.
Function RequestEventState(Actor source)
	Actor targetPlayer = source
	If targetPlayer == None
		targetPlayer = Game.GetPlayer()
	EndIf
	If targetPlayer == None || W05_MQ_004P_ChangeWaywardStates == None
		Return
	EndIf

	Int stateValue = targetPlayer.GetValue(W05_MQ_004P_ChangeWaywardStates) as Int
	Self.ClientSetEventState(stateValue >= CONST_WaywardStateChangeCompletedValue)
EndFunction

Function ClientRequestEventState()
	Self.RequestEventState(Game.GetPlayer())
EndFunction

; FO76 switched this object off on the player's own machine only. Off, it cannot fill its alias in The Elusive Crane, and that
; quest never starts for a player who has come past The Wayward.
Function ClientSetEventState(Bool eventCompleted)
	While lock_WaywardState
		Utility.Wait(0.1)
	EndWhile
	Var[] akArgs = new Var[1]
	akArgs[0] = eventCompleted
	Self.SendCustomEvent("SetWaywardState", akArgs)
EndFunction
