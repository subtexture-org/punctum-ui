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

| Screen | Keys |
|---|---|
| solo, one picture | `↑` or `k` yes, `↓` or `j` no |
| duel, two pictures | `←` or `1` left, `→` or `2` right, `0` neither |
| quad, four pictures | `1 2 3 4`, read like a page, `0` none |
| reject a broken picture | `shift` with that picture's key (`shift+1`…`4`, `shift+←`/`→`); on solo `x` or `shift+↓` |
| any | `space` skip, `h` hide or show the key labels, `esc` finish, `?` show the keys |

On the setup screen, `s`, `d` and `q` choose the format and `enter` begins. `esc` is shown in
the top-right corner of every screen, labels on or off.

After each choice the screen flickers for about a tenth of a second with the choice marked: a
white frame and a tick on the picture you picked (the others dimmed), a red cross for no or
none, and the word skip for a skip. That moment is not counted in the decision time.

**Rejecting** is for a picture that should not be in the data at all: extra arms, a blank, a
misgeneration. The picture is stamped REJECTED for a fifth of a second, and punctumd
(`POST /punctum/{judge}/reject`) marks it rejected in its own Pan store, drops it from every
future slate and records no trial for that screen. punctumd hands back a clean screen to
show in its place, and any screen already fetched with that picture on it is thrown away.

## What is recorded

Each choice is sent to punctumd as a trial, with how long you took from the moment the
pictures were on screen to the keystroke. Slates come from punctumd's queue.

When punctumd is down or has no queue, punctum-ui shows **rehearsal** slates instead:
pictures drawn at random from pand. Rehearsal choices are not recorded. The small dot in
the top-left corner tells you which you are in: filled means recorded, hollow means
rehearsal, red means choices are waiting to be sent.

Choices and rejects are kept in the browser until punctumd accepts them, so closing the tab
or punctumd being down loses nothing. When you press `esc`, the setup screen says whether
everything from that sitting is saved, or how many are still being sent.
