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
| any | `space` skip, `esc` back to the setup, `?` show the keys |

On the setup screen, `s`, `d` and `q` choose the format and `enter` begins.

## What is recorded

Each choice is sent to punctumd as a trial, with how long you took from the moment the
pictures were on screen to the keystroke. Slates come from punctumd's queue.

When punctumd is down or has no queue, punctum-ui shows **rehearsal** slates instead:
pictures drawn at random from pand. Rehearsal choices are not recorded. The small dot in
the top-left corner tells you which you are in: filled means recorded, hollow means
rehearsal, red means choices are waiting to be sent.
