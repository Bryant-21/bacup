ScriptName B21_LotW_TerminalPasswordNote Extends ObjectReference
{FO3/FNV terminal password note: holding the note unlocks the terminal, as the source TERM's PNAM did.
BACUP attaches it to converted terminals with a note and no script of their own
(crates/conv_rules_legacy/src/translate/lane_a.rs, legacy_terminal). Ships with B21_LegendsOfTheWasteland.}

Form Property PasswordNote Auto Const

Event OnLoad()
    UnlockIfHeld()
EndEvent

Event OnCellAttach()
    UnlockIfHeld()
EndEvent

Event OnActivate(ObjectReference akActionRef)
    UnlockIfHeld()
EndEvent

Function UnlockIfHeld()
    If PasswordNote != None && IsLocked() && Game.GetPlayer().GetItemCount(PasswordNote) > 0
        Unlock()
    EndIf
EndFunction
