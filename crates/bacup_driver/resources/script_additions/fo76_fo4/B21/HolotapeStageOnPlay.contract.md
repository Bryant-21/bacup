# B21:HolotapeStageOnPlay

`B21:HolotapeStageOnPlay` listens on the holotape reference for FO4's native `OnHolotapePlay` event. The FO76-to-FO4 converter verifies the mapped QUST and NOTE editor IDs before attaching it. It preserves other scripts on the tape and groups all routes for the same tape into one binding.

Voice tapes start their bound scene without emitting the terminal holotape event. For these same verified routes, the converter also attaches `B21:HolotapeStageOnScene` to the source NOTE's mapped SNAM scene. Its native `Scene.OnBegin` event evaluates the same properties and guards. The scene must be source-owned, mapped to an output-owned SCEN, and referenced by only this NOTE in both plugins; ambiguous shared scenes are skipped with a diagnostic. Existing scene scripts and fragment data are preserved. Terminal/program tapes retain the NOTE event path.

This callback covers fresh scene playback start, including the newly granted Hells Eagles tape at stage 200. Pausing and resuming an already-active scene does not emit another `OnBegin`; stopping it and starting again after it becomes inactive does. A future quest requiring paused-resume completion would need separate evidence and handling.

| Quest | Tape | Prerequisite stage | Target stage | Shutoff stage |
|---|---|---:|---:|---:|
| `73BAFC` Hells Eagles | `73BB19` investigation | 200 | 300 | None |
| `2C460C` Cold Case | `07D8BD` Otis mail | 300 | 375 | None |
| `2C460C` Cold Case | `07D8BE` tracker removed | 300 | 350 | None |
| `3FBC0D` Strange Bedfellows | `41B848` David meeting | 800 | 820 | None |
| `3FBC0D` Strange Bedfellows | `41B849` David and Tessa | 800 | 830 | None |
| `3C4C22` First Contact | `1389EC` C.A.M.P. log | None | 200 | 400 |
| `3C4C22` First Contact | `1389EC` C.A.M.P. log | 1100 | 9000 | None |
| `3C4C22` First Contact | `4E49FD` Flatwoods log | None | 500 | None |
| `3C4C23` Final Departure | `4E49F8` Morgantown log | None | 400 | None |
| `03363B` Into the Fire | `3B7621` final exam briefing | 50 | 55 | None |
| `06A379` The Motherlode | `331C9A` senior exam updates | 50 | 55 | None |
| `045A40` Key to the Past | `2EE9B0` Margie McClintock | 405 | 406 | 406 |
| `01C035` Ecological Balance | `33F7D2` Amy's holotape | None | 20 | None |
| `0043A2` Someone to Talk To | `2AB56F` Vox Interpreter | 100 | 110 | 200 |

| 0714FE EN01_MQ_Bunker | 283EC8 | 200 | 250 | None |
| 0D4D34 76CharGen_ReclamationDay | 4E49F6 | None | 12 | None |
| 3A1FE0 RSVP03_Quest | 3B32EE | None | 1100 | None |
| 40F5BE W05_MQ_002P_Radical | 5895F6 | 1000 | 1220 | 2000 |
| 478DD3 P01B_Lying_01 | 46A386 | 200 | 300 | None |
| 47F443 P01B_Lying_02 | 3F0744 | None | 325 | None |
| 47F443 P01B_Lying_02 | 3F0745 | 1100 | 1200 | None |
| 47F443 P01B_Lying_02 | 3F0743 | 400 | 425 | None |
| 50A2ED RSVP04_Quest | 5103C6 | 4000 | 4800 | None |
| 50A2ED RSVP04_Quest | 5103C4 | 2000 | 2800 | None |
| 50A2ED RSVP04_Quest | 5103C3 | 1000 | 1800 | None |
| 50A2ED RSVP04_Quest | 5103C5 | 3000 | 3800 | None |
| 50A2ED RSVP04_Quest | 5103C7 | 5000 | 5500 | None |
| 6A21E4 MOON_SQ08_Aries | 6AA622 | None | 950 | None |
| 357E7E MoM03 | 357FE3 | 20 | 30 | 100 |
| 357E7E MoM03 | 357FFA | 40 | 50 | 100 |
| 345D50 MoM00 | 4E60E3 | 20 | 31 | 100 |
| 599357 E06_PocketWatch_Holotape_Misc | 59F728 | None | 125 | None |
| 5D1F89 BS01_MQ06_Settlers | 5DB4F6 | 400 | 422 | 450 |
| 0714FE EN01_MQ_Bunker | 1A65C5 | None | 20 | None |
| 131033 SFL02_Track | 1849E7 / 1849E8 / 2E0F38 | None | 1020 / 1010 / 2000 | None |
| 3ECC12 P01B_Burrows | 3ECC17 | None | 100 | None |
| 3F4BE0 P03T_MarshallSceneQuest | 3F4C80 | None | 130 | None |
| 4273D8 P03L_McCreary_Scenes | 42758E | 150 | 300 | None |
| 46A5A9 P01B_Mini_Random03 | 46A5D5 / 3F3840 / 3F5E7F | None | 12 / 21 / 22 | None |
| 54EB3E COMP_Quest_Camp_Full_Astronaut | 571F69 / 571F67 | None | 500 / 510 | None |
| 76B107 MILE_CaravanIntro | 7915FB | 4050 | 4100 | 4100 |
| 8F15A1 SDOW_MQ02_Graves | 8EE190 | 900 | 1000 | None |
| 8F15C2 SDOW_MQ04_Infestations | 8EE18F | 600 | 700 | None |

Each route requires a running quest and an unset target stage. A nonnegative prerequisite must be done; a nonnegative shutoff blocks the route when the current quest stage reaches or exceeds it. Negative prerequisite and shutoff values disable those guards, matching `DefaultScriptFunctions.TryToSetStage`.

The primary route uses the original scalar properties; `AdditionalStages` carries further quest/stage routes. Playback evaluates every route independently, so First Contact's stage 1100 completion path remains available after its ordinary C.A.M.P. route shuts off at 400. The listener never starts a quest or reacts to item pickup. Quest stage fragments retain objective and reward handling. All newly added source bindings set `SetStageOnHolotapeEnd=false`, so the transition occurs when playback starts.
