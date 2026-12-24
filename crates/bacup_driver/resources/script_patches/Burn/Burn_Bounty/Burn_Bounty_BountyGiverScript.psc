Bool Function StartLocalGruntHunt(Actor akPlayer, Int aiRegionIndex, Keyword akStartKeyword)
	If akPlayer == None || akStartKeyword == None || GruntHuntRegionLists == None
		Return False
	EndIf
	If aiRegionIndex < 0 || aiRegionIndex >= GruntHuntRegionLists.Length || GruntHuntRegionLists[aiRegionIndex] == None
		Return False
	EndIf

	FormList locations = GruntHuntRegionLists[aiRegionIndex]
	Int count = locations.GetSize()
	If count == 0
		Return False
	EndIf

	RegionRecentLocAVs recent = None
	If GruntHuntRegionRecentLocValues != None && aiRegionIndex < GruntHuntRegionRecentLocValues.Length
		recent = GruntHuntRegionRecentLocValues[aiRegionIndex]
	EndIf

	Int startIndex = 0
	If recent != None && recent.RecentLoc1AV != None
		startIndex = (akPlayer.GetValue(recent.RecentLoc1AV) as Int) + 1
	EndIf

	Int checkedCount = 0
	Int locationIndex = -1
	Location chosenLocation = None
	While checkedCount < count && chosenLocation == None
		locationIndex = (startIndex + checkedCount) % count
		chosenLocation = locations.GetAt(locationIndex) as Location
		checkedCount += 1
	EndWhile
	If chosenLocation == None
		Return False
	EndIf

	If recent != None
		If recent.RecentLoc3AV != None && recent.RecentLoc2AV != None
			akPlayer.SetValue(recent.RecentLoc3AV, akPlayer.GetValue(recent.RecentLoc2AV))
		EndIf
		If recent.RecentLoc2AV != None && recent.RecentLoc1AV != None
			akPlayer.SetValue(recent.RecentLoc2AV, akPlayer.GetValue(recent.RecentLoc1AV))
		EndIf
		If recent.RecentLoc1AV != None
			akPlayer.SetValue(recent.RecentLoc1AV, locationIndex as Float)
		EndIf
	EndIf
	Return akStartKeyword.SendStoryEventAndWait(chosenLocation, akPlayer, akPlayer)
EndFunction
