# Camel Up — Second Edition, rules as implemented

Ground truth: eggertspiele / Lookout Games "Camel Up — Second Edition" rulebook
(<https://www.rulespal.com/camel-up/rulebook>, mirrored in this repo's history).

## Components

| Component | Count | Notes |
|---|---|---|
| Racing camels | 5 | blue, green, purple, red, yellow |
| Crazy camels | 2 | black, white |
| Racing dice | 5 | one per colour, faces 1,2,3,1,2,3 |
| Grey die | 1 | 1,2,3 in white + 1,2,3 in black |
| Race track | 16 spaces + finish line | start line before space 1 |
| Leg betting tickets | 4 per colour (20) | values top→bottom 5, 3, 2, 2 |
| Pyramid tickets | 5 | worth 1 EP each at leg scoring |
| Finish cards | 5 per player (40) | overall winner / loser bets |
| Spectator tiles | 1 per player (8) | cheer +1 / boo −1 |
| Coins | 80 | 50×1 EP, 30×5 EP |
| Starting-player marker | 1 | |

## Setup

1. Each player starts with **3 EP** and 5 finish cards + spectator tile.
2. Roll the 5 racing dice: each camel goes on space 1, 2 or 3 matching its die.
   Camels sharing a space are stacked (any order).
3. Roll the grey die twice: 1 → space 16, 2 → space 15, 3 → space 14. A roll of
   1/2/3 places a crazy camel; the colour shown (white/black) picks which camel
   first, the player chooses the order for the second. Same space → stack.
4. All six dice go into the pyramid. Youngest player starts.

## Turn — exactly one action

1. **Take the top betting ticket** of one colour (no limit per leg).
2. **Place / move your spectator tile**: an empty space (no camels, no tile),
   never space 1, never adjacent to a space holding a spectator tile. Cheer or
   boo side up.
3. **Take a pyramid ticket** (worth 1 EP at leg end) and immediately reveal a die.
4. **Bet on the overall winner or overall loser**: place one finish card face
   down on the corresponding pile.

## Movement

* Racing camels move **clockwise** = increasing space numbers; crazy camels move
  **counterclockwise** = decreasing numbers.
* A moving camel carries every camel **on top** of it; camels below stay.
* A camel unit landing on an occupied space **jumps on top** of it.
* Racing die → its camel moves the pip count. Grey die → the crazy camel of the
  shown colour, with two exceptions:
  * if only one crazy camel carries racing camels, move that one;
  * if one crazy camel sits directly on top of the other, move the top one.
* Ranking ignores crazy camels. Camels higher in a stack are ahead of those below.
* A camel unit that ends its movement on a spectator tile pays its owner **1 EP**
  from the bank, then:
  * cheer: the unit moves 1 space **forward** (jumping on top as usual);
  * boo: the unit moves 1 space **backward**, and is placed **underneath** any
    unit already there.
  The tile stays on its space.

## End of a leg

A leg ends when the **5th of the 6 dice** has been revealed (one die remains in
the pyramid). The player who took the last pyramid ticket finishes the reveal,
then scoring happens before the next turn:

1. Starting-player marker passes to the player on the current player's left.
2. Rank the racing camels (ignore crazy camels).
3. Each player, per ticket held this leg:
   * tickets of the leading camel: + the printed value (5, 3 or 2);
   * tickets of the second-placed camel: +1 EP;
   * any other camel: −1 EP;
   * each pyramid ticket: +1 EP.
4. Nobody can drop below 0 EP.
5. Reset: tickets restack, pyramid tickets return, spectator tiles return to
   owners, revealed dice go back into the pyramid. New leg begins.

## End of the game

As soon as **any camel unit crosses the finish line** (racing camel past space 16,
or a crazy camel pushed below space 1 — racing camels dragged across backwards
count as least advanced), the race ends immediately:

1. One final leg scoring round.
2. Overall-winner pile: flip it so the first-placed card is on top. Correct cards
   pay 8, 5, 3, 2, then 1 EP each; every incorrect card costs 1 EP.
3. Same for the overall-loser pile (least advanced racing camel; bottom of a
   stack counts as lower).
4. Most money wins; ties share the victory.

## Deliberate v1 simplifications

* Betting partnerships (6+ players only) are **not** implemented.
* Money is tracked as a single integer per player (bank is infinite).
* A player may hold several finish cards of the same colour; the deck order is
  the placement order.
