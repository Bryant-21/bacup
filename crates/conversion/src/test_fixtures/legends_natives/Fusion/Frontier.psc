Scriptname Fusion:Frontier Hidden
{Commands of The Frontier's own NVSE plugin (TheFrontier.dll) for its converted scripts (docs/GECK.md, The Frontier).
Plain Papyrus: the plugin's only job in the scripts is Steam achievements, which a Fallout 4 install of the
conversion does not have.}

Bool Function GetIsFrontierSteamVersion() Global
{False: there is no Steam build of The Frontier with achievements under Fallout 4, so its scripts take their
non-Steam branch (TFSteamAchievementUDF prints the achievement to the console).}
	Return False
EndFunction

Function AddFrontierAchievement(String asAchievement) Global
{No Steam achievement to unlock under Fallout 4; the call is logged.}
	Debug.Trace("Fusion:Frontier: achievement " + asAchievement + " (no Steam achievements under Fallout 4)")
EndFunction
