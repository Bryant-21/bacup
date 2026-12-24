Scriptname Fusion:GameMode Native Hidden
{The clock behind a GECK or Oblivion GameMode block, which runs once per frame of play and not while a menu is open.}

Float Function GetGameModeClock() Global Native
{Seconds of play, scaled by the time multiplier, since the game started.}

Bool Function CanRunGameMode() Global Native
{False while a menu stops the game, the script engine is frozen or a load is running.}

Function RequestNextGameMode(ScriptObject akScript, Int aiTimerID) Global Native
{Sends akScript one OnTimer(aiTimerID) on the next frame of play, once its previous one has finished.}

Function CancelGameMode(ScriptObject akScript) Global Native
