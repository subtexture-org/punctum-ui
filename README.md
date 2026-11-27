# punctum-ui

The review cockpit for [Punctum](https://github.com/repolex-ai/punctum): a screen of
pictures, one keystroke, the next screen. Nothing else is on the screen while you judge.

## Run

    cd web && npm install && npm run build && cd ..
    cargo build --release
    ./target/release/punctum-ui            # http://127.0.0.1:8883

Options: `--punctumd` (default `http://127.0.0.1:7406`), `--pand` (default
`http://127.0.0.1:7401`), `--judge` (the punctumd store choices are recorded to,
default `7r1pl3f0rc3/goodlux`), `--port`, `--no-open`.

## Keys

One rule on every screen: **an arrow picks the picture it points at; shift with the same
arrow rejects that picture; space skips.** Quad is laid out as a cross (left, top, bottom,
right) so that every picture has an arrow, in four boxes of exactly the same size, so no
picture looks better just for being shown bigger.

| Screen | Pick | Reject | Skip |
|---|---|---|---|
| solo, one picture | `↑` yes, `↓` no | `shift+↑`, or `x` | `space` |
| duel, two pictures | `←` `→` | `shift+←` `shift+→` | `space` |
| trio, three in a row | `←` `↑` (middle) `→` | `shift` + that arrow | `space` |
| quad, four in a cross | `←` `↑` `↓` `→` | `shift` + that arrow | `space` |

`esc` finishes (it is shown in the top-right corner of every screen), and `?` shows the keys.
The key labels are always on; they are small and sit at the edges of the pictures. A **skip** is recorded as having happened, but punctumd learns
nothing from it. There is no "none of these" key.

On the setup screen, `s`, `d`, `t` and `q` choose the format and `enter` begins. Another app can
open a sitting directly with an address such as
`http://127.0.0.1:8883/?store=7r1pl3f0rc3/kira&set=archive-no-origin&format=solo&go=1`:
`set` is the set's short name or full IRI, and without `go=1` the setup screen opens with
the choices filled in. subtexture-ui's `solo` and `duel` buttons beside a set name use this.

The set picker is a search box over the store's sets, since a squaddie can have thousands.
Every word typed must appear in the name; `enter` in the box takes the first match. The list
sorts z–a (set names open with their date, so newest first), a–z, or biggest first.

After each choice the screen flickers for about a tenth of a second with the choice marked: a
white frame and a tick on the picture you picked (the others dimmed), a red cross for no or
none, and the word skip for a skip. That moment is not counted in the decision time.

**Rejecting** is for a picture that should not be in the data at all: extra arms, a blank, a
misgeneration. The picture is stamped REJECTED for a fifth of a second, and punctumd
(`POST /punctum/{judge}/reject`) marks it rejected in its own Pan store, drops it from every
future slate and records no trial for that screen. punctumd hands back a clean screen to
show in its place. A rejected picture never appears again: any screen already fetched with
it is thrown away, and so is any that arrives later.

Each request for screens tells punctumd (`excludeIds`) which pictures punctum-ui is holding,
showing, or has not yet reported, so it does not hand them back. A screen showing the same
pictures as one already lined up, or one of the last 40 shown, is dropped as well.

Move the mouse while judging and each picture shows its Pan address; click it to copy
`<https://repolex.ai/org/store/pan/Image/id>`, for reporting a picture that behaves oddly.

`copy trial metadata`, always in the bottom-right corner, copies everything that identifies
the screen as one line: the format, how punctumd chose it (`samplingStrategy`), its
stimulus id if it has one, and every picture's address in slot order. A screen has no
trial id while it is up; punctumd gives the trial one when the choice arrives.

## What is recorded

Each choice is sent to punctumd as a trial, with how long you took from the moment the
pictures were on screen to the keystroke. Every screen comes from punctumd's queue, and
every choice counts. When punctumd is not answering, a sitting does not start; when it
has no more screens for the pictures chosen, the sitting ends and the setup screen says
so. There is no practice mode.

The small dot in the top-left corner turns red when choices are waiting to be sent. Beside
it, `loading` means screens are on their way and `saving` means choices are being sent.

Choices and rejects are kept in the browser until punctumd accepts them, so closing the tab
or punctumd being down loses nothing. When you press `esc`, the setup screen says whether
everything from that sitting is saved, or how many are still being sent.
