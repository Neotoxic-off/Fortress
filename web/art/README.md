# Artwork of the animated backgrounds

Every picture an animated background shows is a file of this folder; the code only moves them.
A file is found by its name without the extension, as `.svg`, `.webp` or `.png`. One that is
missing is not an error: a soft dot stands for a small shape, and nothing for a landscape.
Files are embedded when Fortress is built, so build it again after changing one.

## Small shapes

Square, transparent around the shape, centered. SVG, or 256 × 256 pixels. Each is drawn many
times, between 10 and 80 pixels wide, turned and faded by the animation. The numbered ones are
variants, mixed at random.

| File                            | Background         | Moves                      |
| ------------------------------- | ------------------ | -------------------------- |
| `flake-1`, `flake-2`, `flake-3` | Snow, Christmas    | falls, sways and turns     |
| `heart-1`, `heart-2`            | Hearts (Valentine) | rises and sways            |
| `petal-1`, `petal-2`            | Petals (Blossom)   | falls, sways and turns     |
| `butterfly-1`, `butterfly-2`    | Easter             | crosses, sways and turns   |
| `bubble`                        | Waves (Summer)     | rises and sways            |
| `leaf-1`, `leaf-2`, `leaf-3`    | Leaves (Autumn)    | falls, sways and turns     |
| `bat`                           | Halloween          | crosses from left to right |
| `balloon-1` to `balloon-3`      | Party (Birthday)   | rises and sways            |

## Landscapes

Transparent, and quiet: file names are read over them. SVG, or 1920 pixels wide. They stand still
behind the shapes. The left and right edges must match, since the picture repeats on a wide
window.

| File            | Background | Where                                |
| --------------- | ---------- | ------------------------------------ |
| `<name>-ground` | see below  | along the bottom, 200 to 300 px high |
| `<name>-sky`    | see below  | along the top, 100 to 300 px high    |

`<name>` is one of `snow`, `christmas`, `fireworks`, `petals`, `easter`, `waves`, `leaves`,
`halloween`, `hearts`, `party`, `fireflies`, `rain`. All are optional.

Stars, fireflies, rain, sparks, confetti and the aurora are light effects made by the code: they
need no file.
