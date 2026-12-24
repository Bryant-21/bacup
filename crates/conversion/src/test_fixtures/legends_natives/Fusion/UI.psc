Scriptname Fusion:UI Native Hidden
{General-purpose interface functions (FusionPapyrus.dll), moved here from B21 mods (docs/MIGRATION.md).}

; Hides the menu on the UI thread (queued; returns at once). Wait for UI.IsMenuOpen(asMenu) to turn False.
Function CloseMenu(String asMenu) Native Global

Bool Function ShowBookMenu(Int aiTake, Form akBook) Native Global
{BookMenuRestored's ShowBookMenu: reads akBook's text in Fusion HUD. A "[Path=menu.xml]" first line opens that FNV menu
(Data\Menus\menu.xml) with the book's HTML; otherwise the plain reader. No Take button (aiTake is 0 in every
Long 15 call).}
