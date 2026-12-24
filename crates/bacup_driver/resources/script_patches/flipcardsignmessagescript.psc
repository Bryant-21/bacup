Function UpdateMessage()
	; The decompiled body allocates Message0 as Var[]; the character codes come from Fusion:FO76.
	Int[] chars = Fusion:FO76.SplitStringChars(MessageToDisplay)
	Message0 = new String[chars.Length]
	Int i = 0
	While i < chars.Length
		Message0[i] = GetCharacterStringFromCharValue(chars[i])
		i += 1
	EndWhile
	DisplayMessage(Message0)
EndFunction

; OnSyncVariableNetworkChanged replicated MessageToDisplay to clients; nothing
; replicates in single-player and UpdateMessage() remains directly callable.
; @drop-member OnSyncVariableNetworkChanged
