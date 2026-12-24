Scriptname FO4:Shim Hidden
{What converted Fallout 4 scripts call where Starfield's own function differs or is missing.}

ActorBase Function GetActorBase(Actor akActor) Global
	Return akActor.GetBaseObject() as ActorBase
EndFunction

Bool Function IsBleedingOut(Actor akActor) Global
	Return akActor.IsBleedingOut() as Bool
EndFunction

Bool Function SendStoryEventAndWait(Keyword akKeyword, Location akLoc, ObjectReference akRef1, ObjectReference akRef2, Int aiValue1, Int aiValue2) Global
	Quest[] started = akKeyword.SendStoryEventAndWait(akLoc, akRef1, akRef2, aiValue1, aiValue2)
	Return started && started.Length > 0
EndFunction

Location Function GetEncounterZone(ObjectReference akRef) Global
	Return akRef.GetCurrentLocation()
EndFunction

Actor Function PlaceActorAtMe(ObjectReference akRef, ActorBase akActorToPlace, Int aiLevelMod, Location akZone) Global
	Return akRef.PlaceActorAtMe(akActorToPlace, aiLevelMod, akZone, False, False, True, None, True)
EndFunction

ObjectReference[] Function GetLinkedRefArray(ObjectReference akRef, Keyword akKeyword) Global
	ObjectReference[] found = akRef.GetRefsLinkedToMe(akKeyword)
	ObjectReference[] linked = akRef.GetLinkedRefChain(akKeyword)
	Int i = 0
	While i < linked.Length
		found.Add(linked[i])
		i += 1
	EndWhile
	Return found
EndFunction

Function DeleteWhenAble(ObjectReference akRef) Global
	While akRef.GetParentCell() && akRef.GetParentCell().IsAttached()
		Utility.Wait(5.0)
	EndWhile
	akRef.Delete()
EndFunction

Int Function SellItem(ObjectReference akRef, Form akItem, Int aiValue, Int aiAmount, Bool abSilent, Form akPayment, ObjectReference akPaymentContainer) Global
	Int sold = akRef.GetItemCount(akItem)
	If sold <= 0
		Return 0
	EndIf
	If aiAmount >= 0 && aiAmount < sold
		sold = aiAmount
	EndIf
	If !akPayment
		akPayment = GetFormFromFile(0x0000000F, "Fallout4.esm")
	EndIf
	If !akPaymentContainer
		akPaymentContainer = akRef
	EndIf
	akRef.RemoveItem(akItem, sold, abSilent)
	akPaymentContainer.AddItem(akPayment, sold * aiValue, abSilent)
	Return sold
EndFunction

FO4:CommonPropertiesScript Function GetCommonProperties() Global
	Return GetFormFromFile(0x000A7D73, "Fallout4.esm") as FO4:CommonPropertiesScript
EndFunction

FO4:FollowersScript Function GetFollowers() Global
	Return GetFormFromFile(0x000289E4, "Fallout4.esm") as FO4:FollowersScript
EndFunction

Function SetAvailableToBeCompanion(Actor akActor) Global
	GetFollowers().SetAvailableToBeCompanion(akActor)
EndFunction

Function SetCompanion(Actor akActor, Bool SetCompanion, Bool FillCompanionAlias) Global
	GetFollowers().SetCompanion(akActor, SetCompanion, FillCompanionAlias, False)
EndFunction

Function AllowCompanion(Actor akActor, Bool MakeCompanionIfNoneCurrently, Bool ForceCompanion) Global
	GetFollowers().AllowCompanion(akActor, MakeCompanionIfNoneCurrently, ForceCompanion)
EndFunction

Function DisallowCompanion(Actor akActor, Bool SuppressDismissMessage) Global
	GetFollowers().DisallowCompanion(akActor, SuppressDismissMessage)
EndFunction

Function FollowerWait(Actor akActor) Global
	GetFollowers().FollowerWait(akActor)
EndFunction

Function FollowerFollow(Actor akActor) Global
	GetFollowers().FollowerFollow(akActor)
EndFunction

Function FollowerSetDistanceNear(Actor akActor) Global
	GetFollowers().FollowerSetDistanceNear(akActor)
EndFunction

Function FollowerSetDistanceMedium(Actor akActor) Global
	GetFollowers().FollowerSetDistanceMedium(akActor)
EndFunction

Function FollowerSetDistanceFar(Actor akActor) Global
	GetFollowers().FollowerSetDistanceFar(akActor)
EndFunction

; Starfield keeps no cleared state, so only what scripts set is known. LocTypeClearable holds it: 1 cleared, 2 cleared before.
Keyword Function GetClearedKeyword() Global
	Return GetFormFromFile(0x00064EDE, "Fallout4.esm") as Keyword
EndFunction

Function SetCleared(Location akLocation, Bool abCleared) Global
	If abCleared
		akLocation.SetKeywordData(GetClearedKeyword(), 1.0)
	ElseIf akLocation.GetKeywordData(GetClearedKeyword()) == 1.0
		akLocation.SetKeywordData(GetClearedKeyword(), 2.0)
	EndIf
EndFunction

Bool Function IsCleared(Location akLocation) Global
	Return akLocation.GetKeywordData(GetClearedKeyword()) == 1.0
EndFunction

Bool Function HasEverBeenCleared(Location akLocation) Global
	Return akLocation.GetKeywordData(GetClearedKeyword()) > 0.0
EndFunction

; Fallout 4 and its DLC are one converted plugin.
Form Function GetFormFromFile(Int aiFormID, String asFilename) Global
	If asFilename != "Fallout4.esm" && asFilename != "DLCRobot.esm" && asFilename != "DLCworkshop01.esm" && asFilename != "DLCCoast.esm" && asFilename != "DLCworkshop02.esm" && asFilename != "DLCworkshop03.esm" && asFilename != "DLCNukaWorld.esm"
		Return Game.GetFormFromFile(aiFormID, asFilename)
	EndIf
	Int id = aiFormID % 0x01000000
	;MOVED
	Return Game.GetFormFromFile(id, "OUTPUT")
EndFunction
