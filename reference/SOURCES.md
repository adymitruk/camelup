# Reference imagery — Camel Up (eggertspiele / Lookout Games)

All photos here are third-party photographs of the retail game. They are **not**
shipped in the wasm bundle; they exist only so the vector pieces in `crates/ui`
can be drawn to match the real table. Nothing in `dist/` or `assets/` references
these files.

The board art itself is © eggertspiele / Lookout Games and is only photographed
here, never copied into the app.

| File | Source (Commons file page) | Author | Licence | What it informed in the UI |
|---|---|---|---|---|
| `photo-01-second-edition-table.jpg` | <https://commons.wikimedia.org/wiki/File:Camel_Up_Second_Edition.jpg> | Tsmyther | CC BY-SA 4.0 | 2nd-edition table read: sandy/orange desert board, brass EP coins, orange faceted dice pyramid, coloured dice with white pips, purple/blue/red ticket stacks with printed 5/3/2/2 columns. Drives the whole palette (`SAND`, `SAND_DARK`, `NIGHT`, `DUSK`) and the tent/ticket card art. |
| `photo-02-board-2015.jpg` | <https://commons.wikimedia.org/wiki/File:Camel_Up_board_game.jpg> | JIP | CC BY-SA 3.0 | Track ring geometry and the coin pile (bronze discs with a camel emblem). Informed the 16-space strip layout, the alternating sand tones of a space, and the overlapping-disc coin stack. |
| `photo-03-poznan-2017-table.jpg` | <https://commons.wikimedia.org/wiki/File:Camel_Up_game_-_Pozna%C5%84_2017.jpg> | Klapi | CC BY-SA 4.0 | Overall table composition: where the pyramid, dice, ticket piles and board sit relative to each other. Informed the board's three-column arrangement (players / track / betting + pyramid). |
| `crop-a-camel-stack.jpg` | Crop of `photo-01` | Tsmyther | CC BY-SA 4.0 | The moulded camel: chunky body, saddle blanket with a cream stitch border, humps reading as two bumps above the blanket, head tucked forward. This is the silhouette and 3-tone shading of `art::paint_camel` and the per-camel stack offset. |
| `crop-b-pyramid.jpg` | Crop of `photo-01` | Tsmyther | CC BY-SA 4.0 | Dice pyramid: 4-sided, moulded facets with a flat lip at the base and a seam/flap on the front-left face. Drives `art::paint_pyramid` (3 visible facets, lit left face, shaded right face, base lip). |
| `crop-c-dice.jpg` | Crop of `photo-01` | Tsmyther | CC BY-SA 4.0 | Racing dice: saturated plastic cube, rounded corners, white pips, per-camel colour. Drives `art::paint_die` (3 skewed faces, real pip layouts 1–6) and the die colours in `camel_color`. |
| `crop-d-spectator-tile.jpg` | Crop of `photo-01` | Tsmyther | CC BY-SA 4.0 | Spectator tile: chunky square tile, one white and one black face (cheer / boo sides). Drives `art::paint_spectator_tile` (two-tone bevelled tile, arrow up on the cheer side, arrow down on the boo side). |
| `crop-e-coins.jpg` | Crop of `photo-01` | Tsmyther | CC BY-SA 4.0 | EP coins: bronze-rimmed discs, camel emblem in the middle, value at the bottom. Drives `art::paint_coin` (rim, inset face, inner ring, "1"/"5" face text) and the coin sizes (5 EP coin is the larger disc). |
| `crop-f-tickets.jpg` | Crop of `photo-01` | Tsmyther | CC BY-SA 4.0 | Leg betting tickets: illustrated face with a column of 5/3/2/2 value boxes and the camel's colour as a band. Drives the ticket stack drawn on top of each tent and the "remaining values" list in the betting panel. |
| `crop-g-tent.jpg` | Crop of `photo-01` | Tsmyther | CC BY-SA 4.0 | Ticket tent: folded cardboard stand with jungle-print sides and a pitched top that the ticket stack sits in. Drives `art::paint_tent` (2-tone pitched roof, printed side panels, saddle-stitch ticket stack on top). |
| `ref-camel-anatomy.jpg` | <https://commons.wikimedia.org/wiki/File:Camel_hill-_all_camels_from_that_area_are_twin_humped_bactrians_(35689734680).jpg> | shankar s. (Dubai) | CC BY 2.0 | Not a game component — a real Bactrian camel in side profile. Reference for the animal silhouette: long neck curving forward, two humps, small head, high knees. Used to check `art::paint_camel` proportions. |

## Licence notes

* `photo-01` and its `crop-*` derivatives are **CC BY-SA 4.0**. The crops are
  adaptations (crop + resize) of `photo-01`, so they stay CC BY-SA 4.0 and must
  keep this attribution if redistributed.
* `photo-02` is **CC BY-SA 3.0**; `photo-03` is **CC BY-SA 4.0**.
* `ref-camel-anatomy` is **CC BY 2.0** — attribution required, no ShareAlike.
* These files are reference material for development. If they are ever shipped,
  the CC BY-SA ShareAlike term applies to the redistributed image files.
