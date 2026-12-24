Scriptname Fusion:Weapons Native Hidden
{Weapon functions Fallout 4 and F4SE lack (FusionPapyrus.dll). See docs/GAMEPLAY_API.md.
Instance functions take (akContainer, akWeapon, aiIndex): aiIndex 0..n-1 is that stack of akWeapon in akContainer
(Fusion:Items.GetInstanceCount), a negative index the equipped stack. With the defaults (None, -1) on an actor they
read its equipped weapon. Stats include every attached OMOD; an unmodded weapon reports its base form.
Functions that change the game run on the next frame (main thread): they return True when the change was queued.}

; ---------------------------------------------------------------------------------------------------------
; Instance stats (equipped or in an inventory)
; ---------------------------------------------------------------------------------------------------------

Ammo Function GetAmmo(ObjectReference akContainer, Form akWeapon = None, Int aiIndex = -1) Native Global
{Ammo the instance fires, OMOD ammo changes included. For an actor's equipped gun: the ammo it currently loads.}

Int Function GetClipSize(ObjectReference akContainer, Form akWeapon = None, Int aiIndex = -1) Native Global
{Magazine capacity of the instance.}

Int Function GetAttackDamage(ObjectReference akContainer, Form akWeapon = None, Int aiIndex = -1) Native Global
{Base physical damage of the instance (extra damage types are not added).}

Float Function GetMinRange(ObjectReference akContainer, Form akWeapon = None, Int aiIndex = -1) Native Global
Float Function GetMaxRange(ObjectReference akContainer, Form akWeapon = None, Int aiIndex = -1) Native Global

Float Function GetSpeed(ObjectReference akContainer, Form akWeapon = None, Int aiIndex = -1) Native Global
{Attack (fire) speed multiplier of the instance.}

Float Function GetAttackDelay(ObjectReference akContainer, Form akWeapon = None, Int aiIndex = -1) Native Global
{Seconds between attacks set on the instance.}

Float Function GetReloadSpeed(ObjectReference akContainer, Form akWeapon = None, Int aiIndex = -1) Native Global
Float Function GetAPCost(ObjectReference akContainer, Form akWeapon = None, Int aiIndex = -1) Native Global
Float Function GetCritMultiplier(ObjectReference akContainer, Form akWeapon = None, Int aiIndex = -1) Native Global

Bool Function IsAutomatic(ObjectReference akContainer, Form akWeapon = None, Int aiIndex = -1) Native Global
{True when the instance fires automatically (an automatic receiver counts). Fallout 4 has no fire-mode selector.}

; ---------------------------------------------------------------------------------------------------------
; An actor's equipped gun
; ---------------------------------------------------------------------------------------------------------

Ammo Function GetEquippedAmmo(Actor akActor) Global
{Ammo the equipped gun loads, including OMOD ammo changes (Weapon.GetAmmo only reads the base form).}
    Return GetAmmo(akActor)
EndFunction

Int Function GetAmmoInClip(Actor akActor) Native Global
{Rounds in the equipped gun's magazine.}

Bool Function SetAmmoInClip(Actor akActor, Int aiCount) Native Global
{Sets the rounds in the magazine (queued). Inventory ammo is unchanged.}

Bool Function Reload(Actor akActor) Native Global
{Plays a normal reload (ActionReload: animation, sounds, ammo from the inventory), queued. The game may refuse it,
for example with a full magazine or while the actor cannot act.}

Bool Function ReloadInstant(Actor akActor) Native Global
{Fills the magazine at once without animation (queued), by the game's reload rules: actors that use ammo (the
player, guns flagged NPCs Use Ammo, teammates without TeammateDontUseAmmoKeyword) load what they carry, others a full clip.}

Bool Function SetEquippedAmmo(Actor akActor, Ammo akAmmo) Native Global
{Makes the equipped gun fire akAmmo and reloads it (queued). Changes the live instance only: re-equipping, attaching
a mod or loading a save rebuilds the instance from its OMODs. Fails on a weapon without OMODs (no instance).}

ObjectMod[] Function GetEquippedWeaponMods(Actor akActor) Global
{OMODs on the equipped weapon instance.}
    Return Fusion:Items.GetInstanceMods(akActor, None, -1)
EndFunction

Bool Function AttachModToEquippedWeapon(Actor akActor, ObjectMod akMod) Global
{Attaches akMod to the equipped weapon and re-equips it so the change applies (queued). Works when the actor
carries several copies of the weapon, unlike ObjectReference.AttachModToInventoryItem.}
    Return Fusion:Items.AttachModToInstance(akActor, None, -1, akMod)
EndFunction

Bool Function RemoveModFromEquippedWeapon(Actor akActor, ObjectMod akMod) Global
{Removes akMod from the equipped weapon and re-equips it (queued).}
    Return Fusion:Items.RemoveModFromInstance(akActor, None, -1, akMod)
EndFunction
