Bool Function Trace(ScriptObject CallingObject, String asTextToPrint, Int aiSeverity) Global
	String logName = "DangerRoom"
	debug.OpenUserLog(logName)
	; FO4 Debug.TraceUser takes (userLog, text, severity); the FO76 channel argument
	; has no equivalent and is dropped.
	Return debug.TraceUser(logName, CallingObject as String + ": " + asTextToPrint, aiSeverity)
EndFunction
