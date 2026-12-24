ScriptName B21_LotW_WindDriven Extends ObjectReference
{FO3/FNV wind: the source engine pushes every rigid body flagged wind-responsive each physics step, Fallout 4's
wind moves only cloth, so this pushes the converted body instead. BACUP attaches it to converted tumbleweeds
(crates/conv_rules_legacy/src/translate/lane_a.rs, legacy_wind_driven_static). Ships with B21_LegendsOfTheWasteland.

The source force averages 0.39 * 250 * wind speed (0-1) in FNV havok units (7 game units). Fallout 4 turns a magnitude
into a body velocity change of magnitude * fGameplayImpulseScale (5) / mass in game units per second, so the 0.5 s timer
needs 97.5 * 7 * 0.5 / 5 = 68.25 * wind speed. Fallout 4 has no wind direction query, so the shared heading drifts with
game time; the source's +-45 degree per-step jitter is kept.}

Event OnLoad()
    StartTimer(Utility.RandomFloat(0.1, 0.5))
EndEvent

Event OnUnload()
    CancelTimer()
EndEvent

Event OnTimer(Int aiTimerID)
    If !Is3DLoaded() || IsDisabled()
        Return
    EndIf
    Float windSpeed = Fusion:Geck.GetWindSpeed(Self)
    If windSpeed > 0.0
        Float heading = Utility.GetCurrentGameTime() * 1440.0 + Utility.RandomFloat(-45.0, 45.0)
        ApplyHavokImpulse(Math.Sin(heading), Math.Cos(heading), 0.0, windSpeed * 68.25)
    EndIf
    StartTimer(0.5)
EndEvent
