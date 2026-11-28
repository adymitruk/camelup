# Reference imagery — Camel Up (eggertspiele / Lookout Games)

These are third-party photographs of the retail game, downloaded only so the
vector pieces in `crates/ui/src/art.rs` can be drawn to match the real table.
**Nothing here is shipped**: the wasm bundle embeds no images (the only
`include_bytes!` in the workspace are the two DejaVu fonts), and `dist/` does
not reference these files.

The board art itself is © eggertspiele / Lookout Games and is photographed here,
never copied into the app. Our drawings are original vector work informed by
looking at these photos.

## Photographs

| File | Source (Commons file page) | Author | Licence | What it informed in the UI |
|---|---|---|---|---|
| `photo-01-second-edition-table.jpg` | <https://commons.wikimedia.org/wiki/File:Camel_Up_Second_Edition.jpg> | Tsmyther | CC BY-SA 4.0 | The 2nd-edition table read: sandy/orange desert board, brass EP coins, terracotta faceted dice pyramid, chunky moulded camels with wavy saddle blankets, jungle-print ticket tents, coloured dice with white pips. Drives the palette (`TABLE`, `SAND_LIGHT`, `SAND`, `SAND_DARK`, `SAND_EDGE`, `BRASS`, `TERRACOTTA*`, `JUNGLE*`, `CREAM`, `INK`) and every piece below. |
| `photo-02-board-2015.jpg` | <https://commons.wikimedia.org/wiki/File:Camel_Up_board_game.jpg> | JIP | CC BY-SA 3.0 | Track ring geometry and the coin pile (bronze discs with a camel emblem). Informed the 16-space strip, the alternating sand tones of a space (`art::paint_space`) and the overlapping-disc coin stack (`art::paint_coins`). |
| `photo-03-poznan-2017-table.jpg` | <https://commons.wikimedia.org/wiki/File:Camel_Up_game_-_Pozna%C5%84_2017.jpg> | Klapi | CC BY-SA 4.0 | Overall table composition: where the pyramid, dice, ticket piles and board sit relative to each other. Informed the three-column arrangement (players / track / betting + pyramid) and the "everything on one table" feel. |
| `crop-a-camel-stack.jpg` | Crop of `photo-01` | Tsmyther | CC BY-SA 4.0 | The moulded camel: chunky barrel body, two humps, saddle blanket with a wavy scalloped trim and cream stitching, long neck with a small head. Drives the silhouette, the 3-tone shading (lit humps / body / dark belly and legs) and the per-layer lift of `art::paint_camel` (`CAMEL_LIFT`). The five-high stack in the photo is why a stacked camel keeps its own cast shadow. |
| `crop-b-pyramid.jpg` | Crop of `photo-01` | Tsmyther | CC BY-SA 4.0 | Dice pyramid: four-sided, moulded facets with horizontal ridges, a flat lip at the base, an opening flap at the front-left and a warm inner glow. Drives `art::paint_pyramid` (two facets, base lip, ridge texture, seam, flap, glow shells). |
| `crop-c-dice.jpg` | Crop of `photo-01` | Tsmyther | CC BY-SA 4.0 | Racing dice: saturated plastic cubes, rounded corners, white pips, one die per camel colour, plus the neutral grey die. Drives `art::paint_die` (three skewed faces, real pip layouts 1–6) and the die colours in `art::camel_color`. |
| `crop-d-spectator-tile.jpg` | Crop of `photo-01` | Tsmyther | CC BY-SA 4.0 | Spectator tile: chunky two-tone slab, one white (cheer) and one black (boo) face. Drives `art::paint_spectator` (skewed slab, owner ring, arrow up vs arrow down). |
| `crop-e-coins.jpg` | Crop of `photo-01` | Tsmyther | CC BY-SA 4.0 | EP coins: bronze-rimmed discs, camel emblem, value at the bottom, 5 EP larger than 1 EP. Drives `art::paint_ep_coin` (rim, inset face, inner ring, stamped "1"/"5") and `art::paint_coins` (overlapping pile used in the player rail). |
| `crop-f-tickets.jpg` | Crop of `photo-01` | Tsmyther | CC BY-SA 4.0 | Leg betting tickets: illustrated face, a column of 5/3/2/2 value boxes and a colour band. Drives the ticket stack drawn on the tent ridge and the "value · n left" rows in the betting panel; `LEG_TICKET_VALUES` order (top → bottom) is mirrored in the panel's big top value. |
| `crop-g-tent.jpg` | Crop of `photo-01` | Tsmyther | CC BY-SA 4.0 | Ticket tent: folded card stand, dark jungle print (palms + flowers), cream die-cut trim, pitched top that the ticket stack sits in. Drives `art::paint_tent` (pentagon print face, two-tone roof slopes, cream trim, ticket fan on the ridge). |
| `ref-camel-anatomy.jpg` | <https://commons.wikimedia.org/wiki/File:Camel_hill-_all_camels_from_that_area_are_twin_humped_bactrians_(35689734680).jpg> | shankar s. (Dubai) | CC BY 2.0 | Not a game component — a real Bactrian camel in side profile. Reference for the animal silhouette: long neck curving forward, two humps, small head, high knees. Used to check `art::paint_camel` proportions. |

## Component → code map

| On-screen element | Code |
|---|---|
| 5 racing camels (blue, green, purple, red, yellow) + saddle blanket | `art::paint_camel`, `art::camel_color` |
| 2 crazy camels (black, white), drawn mirrored because they run anti-clockwise | `art::paint_camel` + `CamelLook::Crazy` (`art::mirrored`), `art::crazy_color` |
| camel stacks (bottom→top = `Vec` order), tower lift + cast shadows | `art::paint_stack`, `art::paint_camel(layer)`, `Pen::stacked` |
| 5 coloured racing dice + grey die | `art::paint_die`, `art::paint_grey_die` |
| faceted dice pyramid with glow | `art::paint_pyramid` |
| 16-space track, start gate before 1, finish gate after 16 | `art::paint_space`, `art::paint_gate` |
| spectator tiles (cheer / boo) | `art::paint_spectator` |
| 5 ticket tents with the stitched ticket stack | `art::paint_tent` |
| pyramid tickets (1 EP) | `art::paint_ticket` |
| finish cards (overall winner / loser piles) | `art::paint_finish_card` |
| EP coins, 1 and 5, plus the coin pile | `art::paint_ep_coin`, `art::paint_coins` |
| starting-player marker | brass "S" badge on the player row (`Board::rail`) |

## Licence notes

* `photo-01` and its `crop-*` derivatives are **CC BY-SA 4.0**. The crops are
  adaptations (crop + resize) of `photo-01`, so they stay CC BY-SA 4.0 and must
  keep this attribution if redistributed.
* `photo-02` is **CC BY-SA 3.0**; `photo-03` is **CC BY-SA 4.0**.
* `ref-camel-anatomy` is **CC BY 2.0** — attribution required, no ShareAlike.
* These files are development reference material only. If they are ever
  shipped, the CC BY-SA ShareAlike term applies to the redistributed images.
