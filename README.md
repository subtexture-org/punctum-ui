# punctum-ui

The review cockpit for [Punctum](https://github.com/repolex-ai/punctum): a screen of
pictures, one keystroke, the next screen. Nothing else is on the screen while you judge.

## Run

    cd web && npm install && npm run build && cd ..
    cargo build --release
    ./target/release/punctum-ui            # http://127.0.0.1:8883

Options: `--punctumd` (default `http://127.0.0.1:7406`), `--pand` (default
`http://127.0.0.1:7401`), `--judge` (the punctumd store choices are recorded to, as
`org/store`; may be left out when punctumd serves exactly one store), `--port`, `--no-open`.

### Who it acts for

punctum-ui calls pand and punctumd as a service with its own token, so it keeps
working when the daemons stop serving unknown callers. Grant it once, from your
own repo in a plain terminal:

    git lex identity grant punctum-ui --scope "pan:read punctum:read punctum:write"

Every call to either daemon then carries the token, pictures included (a page's
`<img>` cannot send one itself). Without a grant it sends none and the daemons
serve it as an unknown caller, which works only while their auth mode is
permissive. `/api/health` says which. End it with `git lex identity revoke punctum-ui`.

## The question

Every sitting answers one question, an **axis** in punctumd: Punctum (which do I prefer
overall?), Aesthetic, Technical, Narrative Quality, Emotional Intensity, Arousal, or any
other punctumd holds. The setup screen lists them with their prompt and how many trials
each has; `1` to `9` choose one. The prompt stays in the top-left corner of every screen
while you judge. Each axis has its own queue in punctumd (a picture judged for Punctum is
still fresh for Aesthetic), and every trial and reject is recorded on the axis chosen.

## Keys

Every screen is two pictures side by side, in boxes of exactly the same size, so neither
looks better just for being shown bigger. All four answers sit under the arrow keys:

| Key | Answer |
|---|---|
| `←` `→` | Pick the picture that arrow points at. |
| `↑` (or `space`) | Can't choose: the two are too close to call. |
| `↓` (or `n`) | Neither: neither picture answers the question. |
| `shift+←` `shift+→` | Reject that picture: a misgeneration that should not be in the data. |

`esc` finishes (it is shown in the top-right corner of every screen), and `?` shows the keys.
The decision clock is stopped while the keys show, and while the tab is hidden.
The key labels are always on; they are small and sit at the edges of the pictures. **Neither** says no picture on the screen will do; punctumd counts it as a mild
dislike of both. **Can't choose** is recorded as a skip: it is kept as having happened, but
punctumd learns nothing from it. There used to be screens of one, three and four pictures;
an old link that asks for one of them opens two.

On the setup screen, `1` to `9` choose the question, and `enter` begins. Another app can
open a sitting directly with an address such as
`http://127.0.0.1:8883/?store=squad/alpha&set=my-set&axis=aesthetic&go=1`:
`set` is the set's short name or full IRI, `axis` an axis slug (Punctum when left out), and
without `go=1` the setup screen opens with the choices filled in. subtexture-ui's `duel`
button beside a set name uses this. A sitting does not begin on an axis punctumd does not have.

The set picker is a search box over the store's sets, since a squaddie can have thousands.
Every word typed must appear in the name; `enter` in the box takes the first match. The list
sorts z–a (set names open with their date, so newest first), a–z, or biggest first.

After each choice the screen flickers for about a tenth of a second with the choice marked: a
white frame and a tick on the picture you picked (the others dimmed), every picture dimmed
under a red cross for none of these, and the word skip for a skip. That moment is not counted in the decision time.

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
`<https://subtexture.org/org/store/pan/Image/id>`, for reporting a picture that behaves oddly.

`copy trial metadata`, always in the bottom-right corner, copies everything that identifies
the screen as one line: the axis, the format, how punctumd chose it (`samplingStrategy`), its
stimulus id if it has one, and every picture's address in slot order. A screen has no
trial id while it is up; punctumd gives the trial one when the choice arrives.

## What is recorded

Each choice is sent to punctumd as a trial on the chosen axis, with how long you took from
the moment the pictures were on screen to the keystroke. A screen with a picture that will
not load is passed over without being shown: nothing is recorded for it, so a broken
picture can never make the other one look chosen. Every screen comes from punctumd's queue, and
every choice counts. When punctumd is not answering, a sitting does not start; when it
has no more screens for the pictures chosen, the sitting ends and the setup screen says
so. There is no practice mode.

The small dot in the top-left corner turns red when choices are waiting to be sent. Beside
it, `loading` means screens are on their way and `saving` means choices are being sent.

Choices and rejects are kept in the browser until punctumd accepts them, so closing the tab
or punctumd being down loses nothing. When you press `esc`, the setup screen says whether
everything from that sitting is saved, or how many are still being sent.
