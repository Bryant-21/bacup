Scriptname Fusion:Actors Native Hidden
{Actor state functions (FusionPapyrus.dll). See docs/GAMEPLAY_API.md.}

Form[] Function GetEquippedItems(Actor akActor) Native Global
{Base forms of every equipped item (weapons, armor, ...). Read each instance with Fusion:Items, index -1.}

Int Function GetGunState(Actor akActor) Native Global
{Weapon state: 0 drawn, 1 relaxed, 2 blocked, 3 alert, 4 reloading, 5 throwing, 6 sighted, 7 firing,
8 firing while sighted; -1 for None.}

Bool Function IsReloading(Actor akActor) Native Global
Bool Function IsSighted(Actor akActor) Native Global
{Aiming down sights / scope (also while firing sighted).}
Bool Function IsFiring(Actor akActor) Native Global
