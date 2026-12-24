Scriptname B21_LotW_Minigames Native Hidden

; FNV Caravan and the casino games BACUP's converted scripts call (docs/minigames.md). The converted CDCK decks and CSNO
; casinos are FormLists; their cards, rules and art are in BACUP's Minigames catalog. Fusion HUD draws the tables.

; GECK ShowCaravanMenu Deck Difficulty MaxBetPercent on the opponent: a Caravan game against akOpponent's deck,
; difficulty 0-3, the wager at most afMaxBetPercent of the opponent's caps.
Function ShowCaravanMenu(ObjectReference akOpponent, FormList akDeck, Int aiDifficulty, Float afMaxBetPercent) Global Native
; GECK AddCardToPlayer on a card: the card joins the player's Caravan collection (not the inventory).
Function AddCardToPlayer(Form akCard) Global Native
Int Function GetCaravanCardCount() Global Native

; GECK ShowBlackjackMenuParams / ShowRouletteMenuParams / ShowSlotMachineMenuParams Casino MinBet MaxBet MaxWinnings
; (0 = the casino's own limit). Bets are the casino's chips.
Function ShowBlackjackMenu(FormList akCasino, Int aiMinBet, Int aiMaxBet, Int aiMaxWinnings) Global Native
Function ShowRouletteMenu(FormList akCasino, Int aiMinBet, Int aiMaxBet, Int aiMaxWinnings) Global Native
Function ShowSlotMachineMenu(FormList akCasino, Int aiMinBet, Int aiMaxBet, Int aiMaxWinnings) Global Native
; 0 below a quarter of the casino's max winnings, 1-3 per quarter, 4 once the player is banned.
Int Function GetCasinoWinningsLevel(FormList akCasino) Global Native
