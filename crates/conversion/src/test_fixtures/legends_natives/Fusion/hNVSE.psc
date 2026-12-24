Scriptname Fusion:hNVSE Native Hidden
{hNVSE commands for Fallout 4 (FusionPapyrus.dll), for converted Fallout: New Vegas scripts.
Functions keep hNVSE's name, parameter order and return value, with the Fusion:NVSE rules (docs/HNVSE_FUNCTIONS.md):
- array_var is an Int handle in Fusion:NVSE's array store.
- Changes last until the game quits, as hNVSE's do: converted scripts register them again after a load.}

Function SetWorldspaceMapBounds(WorldSpace akWorld, Int aiNWX, Int aiNWY, Int aiSEX, Int aiSEY) Native Global
{Sets the northwest and southeast cell coordinates of akWorld's map (its WRLD MNAM), read when the map opens.}

Int Function GetCellRegions(Cell akCell) Native Global
{array_var of the regions on akCell: its own region list (CELL XCLR). Empty for an interior or a cell without one.}