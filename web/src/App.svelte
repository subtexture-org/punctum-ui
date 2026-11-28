<script lang="ts">
  // Punctum's cockpit. Two screens: the setup, where words are allowed, and
  // the trial, where nothing is on the screen but the pictures.
  //
  // Zero lag is the point. Slates are fetched ahead, and the pictures of the
  // next three are downloaded and decoded before they are needed; the very
  // element that was decoded is the one put on screen. The clock for
  // decisionMilliseconds starts when the slate has been painted (two frames
  // after it is put up) and stops at the keystroke's own timestamp. Time
  // with the keys card open, or with the tab hidden, is not counted.
  //
  // Every sitting is on one axis: the question being asked (overall
  // preference, which is more beautiful, which is more technically correct).
  // The axis goes with every queue request, trial and reject.
  //
  // One picture at a time (solo) was removed: a yes or no on one picture
  // taught little, and two side by side make the judge choose (goodlux,
  // 2026-11-28).

  import { onMount, tick } from 'svelte'

  type Cand = { imageId: string; mediaId: string; slotIndex: number; priorScore: number | null }
  type Slate = {
    samplingStrategy: string | null
    stimulusId: string | null
    candidates: Cand[]
    images?: Promise<HTMLImageElement[]>
  }
  type Format = 'duel' | 'trio' | 'quad'
  type Axis = { id: string; slug: string; title: string; prompt: string; trials: number; scoredImages: number; hasModel: boolean }
  type Health = {
    judge: string
    punctum: { up: boolean; version: string | null; queue: boolean; error: string | null }
    pan: { up: boolean; version: string | null; error: string | null }
  }
  type Store = { id: string }
  type SetRow = { id: string; name: string; count: number }

  const AHEAD = 3
  /** How long the chosen screen stays up with its mark before the next one. */
  const FLASH_MS = 110
  /** A reject changes Pan, so its stamp stays a touch longer, still under a quarter second. */
  const REJECT_MS = 200
  /** Which picture each arrow points at. Quad is laid out as a cross:
   * slot 0 on the left, 1 at the top, 2 at the bottom, 3 on the right. */
  const ARROW_SLOT: Record<Format, Record<string, number>> = {
    duel: { ArrowLeft: 0, ArrowRight: 1 },
    trio: { ArrowLeft: 0, ArrowUp: 1, ArrowRight: 2 },
    quad: { ArrowLeft: 0, ArrowUp: 1, ArrowDown: 2, ArrowRight: 3 },
  }
  const ARROW_OF = ['←', '↑', '↓', '→']
  /** The arrow for each slot, per format; the inverse of ARROW_SLOT. */
  const LABELS: Record<Format, string[]> = { duel: ['←', '→'], trio: ['←', '↑', '→'], quad: ['←', '↑', '↓', '→'] }
  const REFILL_BELOW = 6
  const PENDING_KEY = 'punctum-ui.pending'

  let health = $state<Health | null>(null)
  let healthError = $state<string | null>(null)
  let stores = $state<Store[]>([])
  let sets = $state<SetRow[]>([])
  let format = $state<Format>('duel')
  /** The question this sitting answers; punctumd's own default is punctum. */
  let axes = $state<Axis[]>([])
  let axis = $state('punctum')
  const axisNow = $derived(axes.find((a) => a.slug === axis) ?? null)
  let store = $state('')
  let set = $state('')
  let judging = $state(false)
  let help = $state(false)
  let current = $state.raw<{ slate: Slate; images: HTMLImageElement[] } | null>(null)
  let waiting = $state(false)
  /** Why the last sitting ended on its own: punctumd had nothing left, or
   * stopped answering. Shown on the setup screen. */
  let ended = $state<string | null>(null)
  let recorded = $state(0)
  let failing = $state<string | null>(null)
  /** Trials and rejects not yet accepted by punctumd, oldest first. Kept in
   * the browser, so closing the tab or punctumd being down loses nothing. */
  type Pending = { kind: 'trial' | 'reject'; runId: string; body: Record<string, unknown> }
  let pending = $state<Pending[]>(loadPending())
  /** What was just chosen, drawn over the screen it was chosen on. */
  let flash = $state.raw<{ kind: 'pick' | 'none' | 'skip' | 'reject'; slot: number | null } | null>(null)
  /** The sitting that just ended, for the "saved" line on the setup screen. */
  let lastRun = $state<{ runId: string; axis: string; choices: number; rejects: number; refused: number } | null>(null)

  let buffer: Slate[] = []
  /** Waiting on punctumd for screens; shown as the busy mark. */
  let fetching = $state(false)
  let t0: number | null = null
  /** Time the clock was stopped on this screen: the keys card open, or the
   * tab hidden. `pauseFrom` is set while a pause is running. */
  let paused = 0
  let pauseFrom: number | null = null
  const held = () => help || document.hidden
  function pause(at: number) {
    if (t0 !== null && pauseFrom === null) pauseFrom = at
  }
  function resume(at: number) {
    if (pauseFrom === null || held()) return
    paused += at - pauseFrom
    pauseFrom = null
  }
  /** Pictures that failed to load. A screen with one is passed over, never
   * shown: the judge would pick the other side and log a win it never was. */
  const broken = new WeakSet<HTMLImageElement>()
  let runId = ''
  let epoch = 0 // bumped on every start, so a late fetch from an old sitting is dropped

  /** Every picture rejected since the page opened, plus any reject still
   * waiting to be sent. A slate with one of these on it never enters the
   * buffer, however it arrives: a /queue fetch already in flight when the
   * key was pressed, or one made before punctumd has received the reject
   * (it waits behind earlier trials, or punctumd is down) (goodlux, 2026-11-27). */
  const rejectedIds = new Set<string>()
  for (const p of loadPending()) if (p.kind !== 'trial' && p.body.imageId) rejectedIds.add(String(p.body.imageId))
  /** The screens shown in this sitting, newest last. punctumd's queue does not
   * know which screens punctum-ui is still holding or has just shown and not
   * yet reported, so a refill can hand the same pair back; those are dropped. */
  let shown: string[] = []
  const SHOWN_KEEP = 40
  const slateKey = (s: Slate) => s.candidates.map((c) => c.imageId).sort().join(' ')
  const hasRejected = (s: Slate) => s.candidates.some((c) => rejectedIds.has(c.imageId))

  /** Take fetched slates into the buffer, minus rejected pictures and repeats. */
  function admit(slates: Slate[]) {
    const clean = slates.filter((s) => !hasRejected(s))
    const held = new Set([...buffer.map(slateKey), ...shown])
    const fresh: Slate[] = []
    for (const s of clean) {
      const k = slateKey(s)
      if (held.has(k)) continue
      held.add(k)
      fresh.push(s)
    }
    // A small set may truly have no new screen left. Rather than stall, take
    // the repeats, but never the screen that is up right now.
    const take = fresh.length || buffer.length ? fresh : clean.filter((s) => !current || slateKey(s) !== slateKey(current.slate))
    buffer.push(...take)
  }

  function loadPending(): Pending[] {
    try {
      const rows = JSON.parse(localStorage.getItem(PENDING_KEY) ?? '[]') as Record<string, unknown>[]
      // Before rejects existed, a pending entry was the bare trial body. A
      // `pan-reject` (a rehearsal reject, a kind that lived one afternoon,
      // 2026-11-27) is sent through punctumd like any other reject.
      return rows.map((r) =>
        r.kind === 'pan-reject'
          ? { ...(r as unknown as Pending), kind: 'reject' }
          : r.kind && r.body
            ? (r as unknown as Pending)
            : { kind: 'trial', runId: String(r.runId ?? ''), body: r },
      )
    } catch {
      return []
    }
  }
  function savePending() {
    try {
      localStorage.setItem(PENDING_KEY, JSON.stringify(pending))
    } catch {
      /* the in-memory queue still holds them */
    }
  }

  async function json<T>(url: string, init?: RequestInit): Promise<T> {
    const r = await fetch(url, init)
    const body = await r.json().catch(() => null)
    if (!r.ok) throw Object.assign(new Error(body?.error ?? `${r.status}`), { status: r.status })
    return body as T
  }

  /** Health and the axes' trial counts, refreshed together: on load, when a
   * sitting ends, and every ten seconds on the setup screen, so a sitting's
   * choices show in the counts once punctumd has them. */
  async function poll() {
    void loadAxes()
    try {
      health = await json<Health>('/api/health')
      healthError = null
    } catch (e) {
      healthError = (e as Error).message
    }
  }

  async function loadAxes() {
    try {
      axes = (await json<{ axes: Axis[] }>('/api/axes')).axes ?? []
    } catch {
      axes = []
    }
  }

  async function loadStores() {
    try {
      stores = await json<Store[]>('/api/stores')
    } catch {
      stores = []
    }
  }

  /** A set named in the address (`?set=`), applied once its store is chosen,
   * since choosing a store clears the set. */
  let wantSet: string | null = null

  let setsLoading = $state(false)
  $effect(() => {
    const s = store
    set = wantSet ?? ''
    wantSet = null
    sets = []
    setQuery = ''
    if (!s) return
    setsLoading = true
    json<SetRow[]>(`/api/sets?store=${encodeURIComponent(s)}`)
      .then((rows) => {
        if (store === s) sets = rows
      })
      .catch(() => {})
      .finally(() => {
        if (store === s) setsLoading = false
      })
  })

  /** The set picker: a squaddie can have hundreds of sets, so it is a search
   * box over a sorted list rather than a dropdown (goodlux, 2026-11-27). */
  let setQuery = $state('')
  /** Set names mostly open with their date (20260904-...), so z–a is newest
   * first, and it is the default. */
  let setSort = $state<'az' | 'za' | 'size'>('za')
  const shownSets = $derived.by(() => {
    const words = setQuery.toLowerCase().split(/\s+/).filter(Boolean)
    const rows = sets.filter((s) => words.every((w) => s.name.toLowerCase().includes(w)))
    const byName = (a: SetRow, b: SetRow) => a.name.localeCompare(b.name, undefined, { numeric: true })
    return rows.sort((a, b) => (setSort === 'size' ? b.count - a.count || byName(a, b) : setSort === 'za' ? byName(b, a) : byName(a, b)))
  })
  const setName = $derived(sets.find((s) => s.id === set)?.name ?? (set ? set.split('/').pop() : ''))

  /** The pointer is hidden while judging; moving the mouse brings it back for
   * a moment, with a button on each picture that copies its Pan address. */
  let pointer = $state(false)
  let pointerTimer: ReturnType<typeof setTimeout> | undefined
  function onmove() {
    if (!judging) return
    pointer = true
    clearTimeout(pointerTimer)
    pointerTimer = setTimeout(() => (pointer = false), 2500)
  }
  let copied = $state<string | null>(null)
  const copyIri = (e: MouseEvent, iri: string) => copyText(e, `<${iri}>`, iri)
  /** Everything that identifies the screen on display, as one line of text:
   * the axis, the format, how punctumd chose it, its stimulus id if it has one, and the
   * address of every picture in slot order. There is no trial id yet: punctumd
   * assigns one only when the choice arrives (goodlux, 2026-11-27). */
  function trialMetadata(slate: Slate): string {
    return [
      axis,
      format,
      slate.samplingStrategy ?? 'no sampling strategy given',
      ...(slate.stimulusId ? [`stimulus ${slate.stimulusId}`] : []),
      slate.candidates.map((c) => `<${c.imageId}>`).join(' '),
    ].join(' · ')
  }
  async function copyText(e: MouseEvent, text: string, key: string) {
    e.stopPropagation()
    try {
      await navigator.clipboard.writeText(text)
    } catch {
      const t = document.createElement('textarea')
      t.value = text
      document.body.appendChild(t)
      t.select()
      document.execCommand('copy')
      t.remove()
    }
    copied = key
    setTimeout(() => {
      if (copied === key) copied = null
    }, 1200)
    onmove()
  }

  function decode(slate: Slate): Promise<HTMLImageElement[]> {
    slate.images ??= Promise.all(
      slate.candidates.map(async (c) => {
        const img = new Image()
        img.src = `/media/${c.mediaId}`
        img.alt = ''
        img.draggable = false
        try {
          await img.decode()
        } catch {
          broken.add(img)
        }
        return img
      }),
    )
    return slate.images
  }

  async function refill() {
    if (fetching || buffer.length >= REFILL_BELOW) return
    fetching = true
    const mine = epoch
    let problem: string | null = null
    try {
      const q = new URLSearchParams({ format, axis, limit: '20' })
      if (store) q.set('panStore', store)
      if (set) q.set('setId', set)
      // What punctumd cannot know yet: pictures lined up here, the one on
      // screen, choices not yet sent, and rejects. It leaves them out at the
      // source; admit() still checks, for a punctumd without excludeIds.
      const media = (iri: unknown) => String(iri).split('/').pop() ?? ''
      const ex = new Set<string>([...rejectedIds].map(media))
      for (const s of [...buffer, ...(current ? [current.slate] : [])]) for (const c of s.candidates) ex.add(c.mediaId)
      for (const p of pending) if (p.kind === 'trial') for (const c of p.body.candidates as { imageId: string }[]) ex.add(media(c.imageId))
      ex.delete('')
      if (ex.size) q.set('excludeIds', [...ex].slice(0, 300).join(','))
      const r = await json<{ slates: Slate[] }>(`/api/queue?${q}`)
      if (mine !== epoch) return
      admit(r.slates)
    } catch (e) {
      if (mine === epoch && !current && !buffer.length) problem = (e as Error).message
    } finally {
      fetching = false
    }
    if (mine !== epoch) return
    // Nothing on screen and nothing lined up: the sitting is over, and the
    // setup screen says why. Every screen comes from punctumd; there is no
    // fallback (goodlux, 2026-11-27).
    if (!current && !buffer.length) {
      finish(problem ? `punctumd is not answering (${problem}). Your choices are kept and send when it is back.` : 'Nothing left to judge here: punctumd has no more screens for this choice of pictures.')
      return
    }
    buffer.slice(0, AHEAD).forEach(decode)
    if (!current) void advance()
  }

  async function advance() {
    t0 = null
    const mine = epoch
    let next: Slate | undefined
    let images: HTMLImageElement[] = []
    for (;;) {
      next = buffer.shift()
      void refill()
      if (!next) {
        current = null
        waiting = true
        return
      }
      buffer.slice(0, AHEAD).forEach(decode)
      images = await decode(next)
      if (mine !== epoch) return
      if (!images.some((i) => broken.has(i))) break
      // Nothing is recorded for it; the picture may only be slow or missing
      // from pand for now, so it is not rejected either.
      console.warn('punctum-ui: passed over a screen with a picture that would not load', trialMetadata(next))
    }
    waiting = false
    current = { slate: next, images }
    shown.push(slateKey(next))
    if (shown.length > SHOWN_KEEP) shown = shown.slice(-SHOWN_KEEP)
    requestAnimationFrame(() =>
      requestAnimationFrame(() => {
        if (current?.slate !== next) return
        t0 = performance.now()
        paused = 0
        pauseFrom = held() ? t0 : null
      }),
    )
  }

  function start() {
    epoch++
    buffer = []
    shown = []
    current = null
    t0 = null
    const d = new Date()
    const pad = (n: number) => String(n).padStart(2, '0')
    runId = `run-${d.getFullYear()}${pad(d.getMonth() + 1)}${pad(d.getDate())}-${pad(d.getHours())}${pad(d.getMinutes())}${pad(d.getSeconds())}`
    lastRun = { runId, axis, choices: 0, rejects: 0, refused: 0 }
    ended = null
    judging = true
    waiting = true
    void refill()
  }

  function stop() {
    epoch++
    flash = null
    judging = false
    help = false
    current = null
    buffer = []
    void poll()
  }

  /** The sitting ends by itself, with the reason on the setup screen. */
  function finish(why: string) {
    stop()
    ended = why
  }

  function choose(outcome: string, winner: number | null, at: number) {
    if (!current || t0 === null) return
    const { slate } = current
    const stopped = paused + (pauseFrom !== null ? Math.max(0, at - pauseFrom) : 0)
    const body: Record<string, unknown> = {
      axisId: axis,
      runId,
      trialFormat: format,
      trialOutcome: outcome,
      candidates: slate.candidates.map((c) => ({ imageId: c.imageId, slotIndex: c.slotIndex, priorScore: c.priorScore })),
      decisionMilliseconds: Math.max(0, Math.round(at - t0 - stopped)),
    }
    if (winner !== null) body.winnerId = slate.candidates[winner].imageId
    if (slate.samplingStrategy) body.samplingStrategy = slate.samplingStrategy
    if (slate.stimulusId) body.stimulusId = slate.stimulusId
    pending = [...pending, { kind: 'trial', runId, body }]
    savePending()
    void send()
    if (lastRun) lastRun = { ...lastRun, choices: lastRun.choices + 1 }
    // Hold this screen just long enough to show the choice. The clock is
    // already stopped (t0 is cleared), and the next screen's clock starts
    // only once it is painted, so the hold is never counted.
    t0 = null
    flash = { kind: outcome === 'selected' ? 'pick' : outcome === 'none' ? 'none' : 'skip', slot: winner }
    const mine = epoch
    setTimeout(() => {
      if (mine !== epoch) return
      flash = null
      void advance()
    }, FLASH_MS)
  }

  /** Shift with a choice key: this picture should not be judged at all.
   * The slate is thrown away with no trial; punctumd marks the picture
   * rejected in Pan and sends a clean slate to show in its place. */
  function reject(slot: number) {
    if (!current || t0 === null) return
    const { slate } = current
    const cand = slate.candidates[slot]
    if (!cand) return
    t0 = null
    // Any slate already fetched with this picture on it goes too, and so does
    // any that arrives later.
    rejectedIds.add(cand.imageId)
    buffer = buffer.filter((s) => !hasRejected(s))
    const body: Record<string, unknown> = { imageId: cand.imageId, format, axis }
    if (store) body.panStore = store
    if (set) body.setId = set
    pending = [...pending, { kind: 'reject', runId, body }]
    savePending()
    void send()
    if (lastRun) lastRun = { ...lastRun, rejects: lastRun.rejects + 1 }
    flash = { kind: 'reject', slot }
    const mine = epoch
    setTimeout(() => {
      if (mine !== epoch) return
      flash = null
      void advance()
    }, REJECT_MS)
  }

  /** punctumd's clean slate, slotted in among the ones already being
   * preloaded so it is decoded before its turn comes. */
  function useReplacement(s: Slate | null | undefined) {
    if (!s || !judging || s.candidates.length !== { duel: 2, trio: 3, quad: 4 }[format]) return
    const slate: Slate = { ...s }
    if (hasRejected(slate)) return
    buffer.splice(Math.min(AHEAD - 1, buffer.length), 0, slate)
    void decode(slate)
  }

  let sending = $state(false)
  const ROUTE = { trial: '/api/trials', reject: '/api/reject' } as const
  async function send() {
    if (sending) return
    sending = true
    while (pending.length) {
      const job = pending[0]
      try {
        const r = await json<{ replacementSlate?: Slate | null }>(ROUTE[job.kind], {
          method: 'POST',
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify(job.body),
        })
        pending = pending.slice(1)
        savePending()
        if (job.kind === 'trial') recorded++
        if (!pending.length && !judging) void loadAxes()
        else if (job.kind === 'reject' && job.runId === runId && judging && job.body.format === format && job.body.axis === axis) useReplacement(r?.replacementSlate)
        failing = null
      } catch (e) {
        failing = (e as Error).message
        // A 400 is punctumd refusing this one entry; holding it would block
        // every one after it. (A 404 means the judge's store is missing,
        // and anything else may pass, so those are retried.)
        if ((e as { status?: number }).status === 400) {
          console.warn(`punctumd refused a ${job.kind}`, failing, job.body)
          pending = pending.slice(1)
          savePending()
          if (lastRun && job.runId === lastRun.runId) lastRun = { ...lastRun, refused: lastRun.refused + 1 }
          continue
        }
        await new Promise((r) => setTimeout(r, 3000))
      }
    }
    sending = false
  }

  function onkey(e: KeyboardEvent) {
    if (e.metaKey || e.ctrlKey || e.altKey) return
    if (!judging) {
      const tag = (e.target as HTMLElement)?.tagName
      if (tag === 'SELECT') return
      if (tag === 'INPUT') {
        // Typing in the set search: enter takes the first match.
        if (e.key === 'Enter' && shownSets.length) {
          set = shownSets[0].id
          setQuery = ''
          ;(e.target as HTMLElement).blur()
          e.preventDefault()
        }
        return
      }
      const n = Number(e.key)
      if (n >= 1 && n <= axes.length) axis = axes[n - 1].slug
      else if (e.key === 'd') format = 'duel'
      else if (e.key === 't') format = 'trio'
      else if (e.key === 'q') format = 'quad'
      else if (e.key === 'Enter' && canBegin) start()
      else return
      e.preventDefault()
      return
    }
    if (e.key === 'Escape') return stop()
    if (e.key === '?') {
      help = !help
      if (help) pause(e.timeStamp)
      else resume(e.timeStamp)
      return
    }
    // With the keys card open, the pictures are half covered: no choice
    // until it is closed.
    if (e.repeat || t0 === null || !current || help) return
    const k = e.key
    const at = e.timeStamp
    // One rule on every screen: an arrow picks, shift with the same arrow
    // rejects that picture, space skips (goodlux, 2026-11-25). None of
    // these is n, and also the down arrow where no picture sits below
    // (duel and trio); quad's down arrow is a picture (goodlux, 2026-11-28).
    // punctumd learns from a none (a mild dislike of every picture on the
    // screen); it learns nothing from a skip.
    const slot = ARROW_SLOT[format][k]
    let done = true
    if (k === ' ' && !e.shiftKey) choose('skipped', null, at)
    else if (!e.shiftKey && (k === 'n' || (k === 'ArrowDown' && slot === undefined))) choose('none', null, at)
    else if (slot !== undefined) e.shiftKey ? reject(slot) : choose('selected', slot, at)
    else done = false
    if (done) e.preventDefault()
  }

  function put(node: HTMLElement, img: HTMLImageElement) {
    node.replaceChildren(img)
    return {
      update(next: HTMLImageElement) {
        node.replaceChildren(next)
      },
    }
  }

  /** Another app can open a sitting directly: `/?store=org/store&set=name&format=duel&axis=aesthetic&go=1`.
   * `set` is the set's short name or its full IRI. `go` starts the sitting at once;
   * without it the setup screen opens with the choices filled in. The address is
   * cleared afterwards, so esc and a reload land on the setup screen. */
  async function fromAddress() {
    const q = new URLSearchParams(location.search)
    if (![...q.keys()].length) return
    const f = q.get('format')
    // An old link may still say solo, which no longer exists; it opens as a duel.
    if (f === 'duel' || f === 'trio' || f === 'quad') format = f
    else if (f === 'solo') format = 'duel'
    const a = q.get('axis')
    if (a && /^[\w.-]+$/.test(a)) axis = a
    const s = q.get('store')
    if (s && /^[\w.-]+\/[\w.-]+$/.test(s)) {
      const name = q.get('set')
      if (name) wantSet = name.includes('/') ? name : `https://repolex.ai/${s}/pan/ImageSet/${name}`
      store = s
    }
    history.replaceState(null, '', location.pathname)
    await tick()
    if (q.get('go') === '1') start()
  }

  onMount(() => {
    void fromAddress()
    void poll()
    void loadStores()
    if (pending.length) void send()
    const iv = setInterval(() => {
      if (!judging) void poll()
    }, 10000)
    const vis = () => (document.hidden ? pause(performance.now()) : resume(performance.now()))
    document.addEventListener('visibilitychange', vis)
    return () => {
      clearInterval(iv)
      document.removeEventListener('visibilitychange', vis)
    }
  })

  const lastRunSending = $derived(lastRun ? pending.filter((p) => p.runId === lastRun!.runId).length : 0)
  function plural(n: number, word: string) {
    return `${n} ${word}${n === 1 ? '' : 's'}`
  }

  const recording = $derived(!!health?.punctum.up && health.punctum.queue)
  /** A link may name an axis punctumd does not have; that sitting would
   * record trials on a question nobody asked, so it cannot begin. */
  const axisKnown = $derived(!axes.length || !!axisNow)
  const canBegin = $derived(!!health?.pan.up && !!health?.punctum.up && axisKnown)
  const dot = $derived(failing && pending.length ? 'fail' : 'rec')
</script>

<svelte:window onkeydown={onkey} onmousemove={onmove} />

{#if judging}
  <main class="stage {format}" class:help class:pointer>
    <span class="dot {dot}" title=""></span>
    <!-- The question being answered, quiet in the corner, always there. -->
    <span class="ask">{axisNow?.prompt ?? axis}</span>
    {#if fetching || (sending && pending.length)}
      <span class="busy" title={fetching ? 'fetching screens' : 'sending choices'}>{fetching ? 'loading' : 'saving'}</span>
    {/if}
    {#if current}
      {#each current.images as img, i (current.slate.candidates[i].imageId)}
        {@const chosen = flash?.slot === i}
        <div
          class="slot s{i}"
          class:chosen={chosen && flash?.kind === 'pick'}
          class:lost={(flash?.kind === 'pick' && !chosen) || flash?.kind === 'none' || (flash?.kind === 'reject' && !chosen)}
          class:rejected={chosen && flash?.kind === 'reject'}
        >
          <div class="pic" use:put={img}></div>
          {#if pointer && !flash}
            {@const iri = current.slate.candidates[i].imageId}
            <button
              class="iri"
              class:done={copied === iri}
              tabindex="-1"
              title="copy <{iri}>"
              onmousedown={(e) => e.preventDefault()}
              onclick={(e) => copyIri(e, iri)}>{copied === iri ? 'copied' : `iri · ${iri.split('/').pop()}`}</button
            >
          {/if}
          {#if !flash}
            {@const arrow = LABELS[format][i]}
            <span class="hint at{ARROW_OF.indexOf(arrow)}">{arrow}</span>
          {/if}
          {#if flash?.kind === 'reject' && chosen}
            <span class="stamp">
              rejected
              <small>out of Pan · screen discarded</small>
            </span>
          {:else if flash && (chosen || flash.kind === 'none')}
            <span class="mark {flash.kind === 'none' ? 'x' : 'tick'}">{flash.kind === 'none' ? '✕' : '✓'}</span>
          {/if}
        </div>
      {/each}
      {#if flash?.kind === 'skip'}<span class="mark skip">skip</span>{/if}
      <!-- The key labels are always on: they are small, and a control nobody
           can see is a control nobody can use (goodlux, 2026-11-27). -->
      {#if !flash}
        <span class="strip">
          arrow picks &nbsp;·&nbsp; shift+arrow rejects that one &nbsp;·&nbsp; {format === 'quad' ? 'n' : '↓ or n'} none of these &nbsp;·&nbsp; space skip
        </span>
        <button
          class="meta"
          class:done={copied === 'meta'}
          tabindex="-1"
          title={trialMetadata(current.slate)}
          onmousedown={(e) => e.preventDefault()}
          onclick={(e) => current && copyText(e, trialMetadata(current.slate), 'meta')}
          >{copied === 'meta' ? 'copied' : 'copy trial metadata'}</button
        >
      {/if}
    {:else if waiting}
      <span class="wait"></span>
    {/if}
    {#if !flash}
      <!-- Always shown: nobody should have to guess the way out. -->
      <span class="exit">
        <kbd>esc</kbd> finish
        <span class="why">· each choice saves as you make it</span>
      </span>
    {/if}
    {#if help}
      <aside class="keys">
        <p class="small">{axisNow?.title ?? axis}: {axisNow?.prompt ?? ''} · the clock is stopped while this is open</p>
        <p><b>arrow</b> pick that one <b>shift + arrow</b> reject that one</p>
        <p><b>{format === 'quad' ? 'n' : '↓ or n'}</b> none of these <b>space</b> skip <b>esc</b> finish <b>?</b> hide, then choose</p>
        <p class="small">
          recording to {health?.judge}
          {#if pending.length} · {pending.length} waiting to send{/if}
          {#if failing} · {failing}{/if}
        </p>
      </aside>
    {/if}
  </main>
{:else}
  <main class="setup">
    <h1>punctum</h1>

    {#if ended}
      <section class="ended"><p>{ended}</p></section>
    {/if}

    {#if lastRun && (lastRun.choices || lastRun.rejects)}
      {@const n = lastRun.choices + lastRun.rejects}
      {@const words = [lastRun.choices ? plural(lastRun.choices, 'choice') : '', lastRun.rejects ? plural(lastRun.rejects, 'reject') : ''].filter(Boolean).join(' and ')}
      <section class="saved" class:busy={lastRunSending > 0}>
        {#if lastRunSending > 0}
          <p class="big">Saving… {lastRunSending} of {n} still to send</p>
          <p>
            {failing
              ? `punctumd is not answering (${failing}). They are kept in this browser and send by themselves when it is back; closing the tab is safe.`
              : 'This takes a moment. Leaving the page is safe; they send next time it opens.'}
          </p>
        {:else}
          <p class="big">✓ Saved in Punctum: {words} recorded on {axes.find((a) => a.slug === lastRun?.axis)?.title ?? lastRun.axis}.</p>
          <p>
            In {health?.judge ?? 'the judge'}'s Punctum store{lastRun.rejects ? '; rejected pictures are marked rejected in their own Pan stores' : ''}.
            {#if lastRun.refused}{lastRun.refused} refused by punctumd and not kept (see the browser console).{/if}
          </p>
        {/if}
      </section>
    {/if}

    {#if axes.length}
      <section class="axes">
        <p class="label">the question</p>
        {#each axes as a, i (a.slug)}
          <button class:on={axis === a.slug} onclick={() => (axis = a.slug)}>
            <kbd>{i + 1}</kbd>
            <span class="atitle">{a.title}</span>
            <span class="aprompt">{a.prompt}</span>
            <span class="atrials">{a.trials ? plural(a.trials, 'trial') : 'no trials yet'}</span>
          </button>
        {/each}
        {#if !axisKnown}<p class="nogo">punctumd has no axis called “{axis}”; choose one above</p>{/if}
      </section>
    {/if}

    <section class="formats">
      {#each [['duel', 'd', 'two pictures'], ['trio', 't', 'three in a row'], ['quad', 'q', 'four in a cross']] as [f, key, what] (f)}
        <button class:on={format === f} onclick={() => (format = f as Format)}>
          <span class="fname">{f}</span>
          <span class="fwhat">{what}</span>
          <kbd>{key}</kbd>
        </button>
      {/each}
    </section>

    <section class="filters">
      <label>
        <span>from</span>
        <select bind:value={store}>
          <option value="">every squaddie</option>
          {#each stores as s (s.id)}<option value={s.id}>{s.id.split('/')[1]}</option>{/each}
        </select>
      </label>
      {#if store}
        <div class="setpick">
          <div class="sethead">
            <span>set</span>
            <b class="chosen-set">{set ? setName : 'all of it'}</b>
            {#if set}<button class="clear" onclick={() => (set = '')}>all of it</button>{/if}
          </div>
          <div class="setbar">
            <input
              type="search"
              placeholder={setsLoading ? 'loading sets…' : `search ${sets.length} sets`}
              bind:value={setQuery}
              spellcheck="false"
              autocomplete="off"
            />
            <span class="sort">
              <button class:on={setSort === 'za'} title="dated names: newest first" onclick={() => (setSort = 'za')}>z–a</button><button
                class:on={setSort === 'az'}
                title="dated names: oldest first"
                onclick={() => (setSort = 'az')}>a–z</button
              ><button
                class:on={setSort === 'size'}
                onclick={() => (setSort = 'size')}>biggest</button
              >
            </span>
          </div>
          <ul class="setlist" class:loading={setsLoading}>
            {#if setsLoading}
              <li class="note">loading sets from pand…</li>
            {:else if !shownSets.length}
              <li class="note">{sets.length ? 'no set matches' : 'no sets in this store'}</li>
            {/if}
            {#each shownSets as s (s.id)}
              <li>
                <button class:on={set === s.id} onclick={() => (set = s.id)}>
                  <span class="sname">{s.name}</span><span class="scount">{s.count}</span>
                </button>
              </li>
            {/each}
          </ul>
        </div>
      {/if}
    </section>

    <button class="go" disabled={!canBegin} onclick={start}>begin <kbd>enter</kbd></button>
    {#if health && !(health.pan.up && health.punctum.up)}<p class="nogo">{!health.pan.up ? 'pand is not answering, so there are no pictures' : 'punctumd is not answering, so there are no screens to judge'}</p>{/if}

    <section class="keys-ref">
      <p><b>pick</b> the arrow that points at it: ← → on duel, ← ↑ → on trio, ← ↑ ↓ → on quad</p>
      <p><b>reject</b> shift + that arrow: a misgeneration that should not be in the data. Marks it rejected in Pan; that screen counts for nothing</p>
      <p><b>none</b> n, or ↓ on duel and trio: none of these will do. Counts as a mild dislike of every picture shown</p>
      <p><b>skip</b> space: cannot call it. Nothing is learned from that screen</p>
      <p><b>always</b> esc finish, back here · ? keys, and the clock stops while they show</p>
      <p><b>here</b> 1–{Math.max(axes.length, 1)} the question · d t q the format · enter begin</p>
    </section>

    <section class="state">
      {#if healthError}
        <p class="bad">punctum-ui's own server is not answering: {healthError}</p>
      {:else if health}
        <p class:bad={!health.pan.up}>
          pand {health.pan.up ? `up${health.pan.version ? ` · ${health.pan.version}` : ''}` : 'down — no pictures'}
        </p>
        <p class:bad={!health.punctum.up}>
          punctumd {health.punctum.up ? `up${health.punctum.version ? ` · ${health.punctum.version}` : ''}` : 'down'}
        </p>
        <p class="mode" class:rec={recording}>
          {recording ? `choices are recorded to ${health.judge}` : 'punctumd is not serving screens, so a sitting cannot start'}
        </p>
      {/if}
      {#if recorded || pending.length}
        <p class="small">
          this sitting: {recorded} recorded{pending.length ? ` · ${pending.length} waiting to send` : ''}
        </p>
      {/if}
    </section>
  </main>
{/if}

<style>
  :global(html, body) {
    margin: 0;
    height: 100%;
    background: #fff;
    color: #000;
    font-family: 'American Typewriter', 'Courier New', monospace;
  }
  :global(body:has(.stage)) {
    background: #141414;
    cursor: none;
  }
  kbd {
    font-family: ui-monospace, Menlo, monospace;
    font-size: 0.75em;
    border: 1px solid currentColor;
    padding: 0 0.35em;
    opacity: 0.6;
  }

  /* ---- setup ---- */
  .setup {
    max-width: 44rem;
    margin: 0 auto;
    padding: 12vh 1.5rem 4rem;
  }
  h1 {
    font-size: 3.2rem;
    font-weight: normal;
    letter-spacing: 0.02em;
    margin: 0 0 3rem;
  }
  .formats {
    display: grid;
    grid-template-columns: repeat(3, 1fr);
    gap: 0;
    border: 1px solid #000;
  }
  .formats button {
    font: inherit;
    background: #fff;
    color: #000;
    border: 0;
    border-right: 1px solid #000;
    padding: 1.1rem 1rem;
    text-align: left;
    cursor: pointer;
    display: grid;
    gap: 0.3rem;
  }
  .formats button:last-child {
    border-right: 0;
  }
  .formats button.on {
    background: #000;
    color: #fff;
  }
  .fname {
    font-size: 1.4rem;
  }
  .fwhat {
    font-size: 0.85rem;
    opacity: 0.75;
  }
  .formats kbd {
    justify-self: start;
    margin-top: 0.4rem;
  }
  .axes {
    display: grid;
    margin: 0 0 2rem;
    border: 1px solid #000;
  }
  .axes .label {
    margin: 0;
    padding: 0.4rem 0.8rem;
    font-size: 0.85rem;
    opacity: 0.6;
    border-bottom: 1px solid #000;
  }
  .axes button {
    font: inherit;
    background: #fff;
    color: #000;
    border: 0;
    border-top: 1px solid #ddd;
    padding: 0.45rem 0.8rem;
    text-align: left;
    cursor: pointer;
    display: grid;
    grid-template-columns: 2rem 11rem 1fr auto;
    gap: 0.6rem;
    align-items: baseline;
  }
  .axes .label + button {
    border-top: 0;
  }
  .axes button:hover {
    background: #eee;
  }
  .axes button.on {
    background: #000;
    color: #fff;
  }
  .aprompt {
    font-size: 0.85rem;
    opacity: 0.75;
  }
  .atrials {
    font-size: 0.8rem;
    opacity: 0.6;
    white-space: nowrap;
  }
  .axes .nogo {
    margin: 0;
    padding: 0.4rem 0.8rem;
  }
  .filters {
    display: flex;
    gap: 2rem;
    margin: 2rem 0;
    flex-wrap: wrap;
  }
  .filters label {
    display: flex;
    gap: 0.75rem;
    align-items: baseline;
  }
  .filters label > span {
    font-size: 0.85rem;
    opacity: 0.6;
  }
  select {
    font: inherit;
    background: #fff;
    color: #000;
    border: 0;
    border-bottom: 1px solid #000;
    padding: 0.2rem 0;
    max-width: 18rem;
  }
  .go {
    font: inherit;
    font-size: 1.3rem;
    background: #000;
    color: #fff;
    border: 0;
    padding: 0.8rem 1.6rem;
    cursor: pointer;
  }
  .go:disabled {
    opacity: 0.3;
    cursor: default;
  }
  .keys-ref {
    margin-top: 3rem;
    font-size: 0.9rem;
    line-height: 1.7;
  }
  .keys-ref p,
  .state p {
    margin: 0;
  }
  .keys-ref b {
    display: inline-block;
    width: 4.5rem;
    font-weight: normal;
    opacity: 0.55;
  }
  .state {
    margin-top: 2.5rem;
    padding-top: 1rem;
    border-top: 1px solid #000;
    font-size: 0.85rem;
    line-height: 1.7;
  }
  .bad {
    color: #c00;
  }
  .mode.rec::before {
    content: '● ';
  }
  .small {
    font-size: 0.78rem;
    opacity: 0.6;
  }

  .saved {
    border: 2px solid #000;
    padding: 1rem 1.2rem;
    margin: -1.5rem 0 2.5rem;
    animation: arrive 0.3s ease-out;
  }
  .saved p {
    margin: 0;
    font-size: 0.85rem;
    line-height: 1.6;
  }
  .saved .big {
    font-size: 1.35rem;
    margin-bottom: 0.3rem;
  }
  .saved.busy {
    border-style: dashed;
  }
  .ended {
    border-left: 3px solid #000;
    padding: 0.2rem 0 0.2rem 1rem;
    margin: 0 0 2rem;
  }
  .ended p {
    margin: 0;
  }
  .nogo {
    font-size: 0.85rem;
    color: #a00;
    margin: 0.6rem 0 0;
  }
  @keyframes arrive {
    from {
      opacity: 0;
      transform: translateY(-6px);
    }
  }

  /* ---- the trial: pictures and nothing else ---- */
  .stage {
    position: fixed;
    inset: 0;
    display: grid;
    gap: 1.2vmin;
    padding: 1.2vmin;
    box-sizing: border-box;
  }
  .stage.duel {
    grid-template: 1fr / 1fr 1fr;
  }
  /* Quad is a cross, so each arrow points at its picture. Four equal boxes:
     every box is one column wide and two rows tall, the side ones centred
     on the middle line. Equal boxes keep it a fair fight: a picture shown
     bigger looks more detailed, and would win for that alone. */
  /* Trio: three equal boxes in a row; ↑ takes the middle one. */
  .stage.trio {
    grid-template: 1fr / repeat(3, 1fr);
  }
  .stage.quad {
    grid-template: repeat(4, 1fr) / repeat(3, 1fr);
  }
  .quad .s0 {
    grid-area: 2 / 1 / 4 / 2;
  }
  .quad .s1 {
    grid-area: 1 / 2 / 3 / 3;
  }
  .quad .s2 {
    grid-area: 3 / 2 / 5 / 3;
  }
  .quad .s3 {
    grid-area: 2 / 3 / 4 / 4;
  }
  .slot {
    position: relative;
    min-width: 0;
    min-height: 0;
  }
  .pic {
    position: absolute;
    inset: 0;
    display: flex;
    align-items: center;
    justify-content: center;
  }
  .pic :global(img) {
    max-width: 100%;
    max-height: 100%;
    object-fit: contain;
    user-select: none;
    transition: opacity 0.08s;
  }
  /* the choice, a flicker you cannot miss */
  .chosen .pic :global(img) {
    outline: 8px solid #fff;
    outline-offset: -8px;
  }
  .lost .pic :global(img) {
    opacity: 0.22;
  }
  .mark {
    position: absolute;
    top: 50%;
    left: 50%;
    transform: translate(-50%, -50%);
    width: 22vmin;
    height: 22vmin;
    border-radius: 50%;
    display: flex;
    align-items: center;
    justify-content: center;
    font: 14vmin/1 system-ui, sans-serif;
    pointer-events: none;
    z-index: 2;
    animation: pop 0.08s ease-out;
  }
  .mark.tick {
    background: #fff;
    color: #000;
  }
  .mark.x {
    background: rgba(0, 0, 0, 0.75);
    color: #e0604f;
    border: 3px solid #e0604f;
  }
  .mark.skip {
    position: fixed;
    width: auto;
    height: auto;
    border-radius: 0;
    padding: 0.4em 1em;
    background: rgba(0, 0, 0, 0.75);
    color: #ccc;
    font: 5vmin/1 'American Typewriter', 'Courier New', monospace;
  }
  @keyframes pop {
    from {
      transform: translate(-50%, -50%) scale(0.7);
      opacity: 0.4;
    }
  }
  .hint {
    position: absolute;
    bottom: 1.2vmin;
    padding: 0.15em 0.6em;
    background: rgba(0, 0, 0, 0.55);
    color: rgba(255, 255, 255, 0.75);
    font: 1.05rem/1.4 ui-monospace, Menlo, monospace;
    pointer-events: none;
  }
  /* each label sits on the edge its arrow points to */
  .hint.at0,
  .hint.at3 {
    bottom: auto;
    top: 50%;
    transform: translateY(-50%);
  }
  .hint.at0 {
    left: 0.6vmin;
  }
  .hint.at3 {
    right: 0.6vmin;
  }
  .hint.at1,
  .hint.at2 {
    left: 50%;
    transform: translateX(-50%);
  }
  .hint.at1 {
    top: 0.6vmin;
    bottom: auto;
  }
  .hint.at2 {
    bottom: 0.6vmin;
  }
  .strip {
    position: fixed;
    bottom: 0;
    left: 50%;
    transform: translateX(-50%);
    padding: 0.2em 1em;
    color: rgba(255, 255, 255, 0.45);
    font: 0.8rem/1.6 ui-monospace, Menlo, monospace;
    white-space: nowrap;
    pointer-events: none;
  }
  /* Always on: everything that identifies this screen, as one line of text. */
  .meta {
    position: fixed;
    bottom: 4px;
    right: 8px;
    z-index: 3;
    font: 0.68rem ui-monospace, Menlo, monospace;
    background: none;
    color: rgba(255, 255, 255, 0.45);
    border: 1px solid #3a3a3a;
    padding: 0.1rem 0.45rem;
    cursor: pointer;
  }
  .meta:hover {
    color: #fff;
    border-color: #888;
  }
  .meta.done {
    color: #8c8;
    border-color: #8c8;
  }
  .exit {
    position: fixed;
    top: 6px;
    right: 10px;
    z-index: 2;
    color: rgba(255, 255, 255, 0.55);
    font: 0.8rem/1.4 ui-monospace, Menlo, monospace;
    pointer-events: none;
  }
  .exit kbd {
    opacity: 1;
    margin-right: 0.3em;
  }
  .exit .why {
    color: rgba(255, 255, 255, 0.35);
  }
  /* a reject: the picture greys out under a red stamp */
  .rejected .pic :global(img) {
    filter: grayscale(1) brightness(0.45);
    outline: 8px solid #e0604f;
    outline-offset: -8px;
  }
  .stamp {
    position: absolute;
    top: 50%;
    left: 50%;
    transform: translate(-50%, -50%) rotate(-8deg);
    z-index: 2;
    pointer-events: none;
    padding: 0.25em 0.7em 0.35em;
    border: 0.6vmin solid #e0604f;
    color: #e0604f;
    background: rgba(0, 0, 0, 0.7);
    font: 9vmin/1 'American Typewriter', 'Courier New', monospace;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    text-align: center;
    animation: slam 0.1s ease-out;
  }
  .stamp small {
    display: block;
    margin-top: 0.4em;
    font-size: 1.5vmin;
    letter-spacing: 0.1em;
  }
  .quad .stamp {
    font-size: 6vmin;
  }
  @keyframes slam {
    from {
      transform: translate(-50%, -50%) rotate(-8deg) scale(1.6);
      opacity: 0;
    }
  }
  /* The question, in the top-left corner beside the dot. Off the arrows'
     edges: no picture's label sits in a corner. */
  .ask {
    position: fixed;
    top: 4px;
    left: 76px;
    max-width: calc(50vw - 90px);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    z-index: 2;
    color: rgba(255, 255, 255, 0.5);
    font: 0.8rem/1.4 'American Typewriter', 'Courier New', monospace;
    pointer-events: none;
  }
  .dot {
    position: fixed;
    top: 8px;
    left: 8px;
    width: 6px;
    height: 6px;
    border-radius: 50%;
    z-index: 2;
  }
  .dot.rec {
    background: #3a3a3a;
  }
  .dot.fail {
    background: #a00;
  }
  /* Something is happening in the background: screens on their way, or
     choices being sent. Quiet, beside the dot, never over a picture. */
  .busy {
    position: fixed;
    top: 4px;
    left: 20px;
    font-size: 0.62rem;
    letter-spacing: 0.08em;
    color: #555;
    z-index: 2;
    animation: breathe 1.2s ease-in-out infinite;
  }
  @keyframes breathe {
    50% {
      opacity: 0.25;
    }
  }
  :global(body:has(.stage.pointer)) {
    cursor: default;
  }
  /* The picture's Pan address, shown only while the mouse is moving. */
  .iri {
    position: absolute;
    left: 6px;
    bottom: 6px;
    z-index: 3;
    font: 0.68rem ui-monospace, Menlo, monospace;
    background: rgba(0, 0, 0, 0.7);
    color: #ddd;
    border: 1px solid #555;
    padding: 0.15rem 0.45rem;
    cursor: pointer;
  }
  .iri:hover {
    color: #fff;
    border-color: #aaa;
  }
  .iri.done {
    color: #8c8;
    border-color: #8c8;
  }
  .setpick {
    flex: 1 1 100%;
    display: grid;
    gap: 0.5rem;
  }
  .setpick .sethead {
    display: flex;
    gap: 0.75rem;
    align-items: baseline;
  }
  .setpick .sethead > span {
    font-size: 0.85rem;
    opacity: 0.6;
  }
  .chosen-set {
    font-weight: normal;
    border-bottom: 1px solid #000;
  }
  .setpick button {
    font: inherit;
    background: #fff;
    color: #000;
    border: 0;
    cursor: pointer;
  }
  .setpick .clear {
    font-size: 0.8rem;
    opacity: 0.6;
    text-decoration: underline;
    padding: 0;
  }
  .setbar {
    display: flex;
    gap: 1rem;
    align-items: center;
  }
  .setbar input {
    flex: 1;
    font: inherit;
    border: 0;
    border-bottom: 1px solid #000;
    padding: 0.25rem 0;
    outline: none;
    background: #fff;
    color: #000;
  }
  .sort {
    display: flex;
    border: 1px solid #000;
  }
  .sort button {
    font-size: 0.8rem;
    padding: 0.15rem 0.6rem;
  }
  .sort button.on {
    background: #000;
    color: #fff;
  }
  .setlist {
    list-style: none;
    margin: 0;
    padding: 0;
    max-height: 15rem;
    overflow-y: auto;
    border: 1px solid #000;
  }
  .setlist button {
    width: 100%;
    display: flex;
    justify-content: space-between;
    gap: 1rem;
    padding: 0.3rem 0.6rem;
    text-align: left;
  }
  .setlist button:hover {
    background: #eee;
  }
  .setlist button.on {
    background: #000;
    color: #fff;
  }
  .setlist .sname {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .setlist .scount {
    opacity: 0.6;
    font-size: 0.85rem;
    flex-shrink: 0;
  }
  .setlist .note {
    padding: 0.4rem 0.6rem;
    font-size: 0.85rem;
    opacity: 0.6;
  }
  .setlist.loading .note {
    animation: breathe 1.2s ease-in-out infinite;
  }
  .wait {
    position: fixed;
    top: 50%;
    left: 50%;
    width: 6px;
    height: 6px;
    margin: -3px;
    border-radius: 50%;
    background: #3a3a3a;
    animation: breathe 1.6s ease-in-out infinite;
  }
  @keyframes breathe {
    50% {
      opacity: 0.2;
    }
  }
  .keys {
    position: fixed;
    bottom: 1.5rem;
    left: 50%;
    transform: translateX(-50%);
    background: rgba(0, 0, 0, 0.85);
    color: #ddd;
    padding: 0.8rem 1.2rem;
    font-size: 0.9rem;
    line-height: 1.7;
    z-index: 3;
  }
  .keys p {
    margin: 0;
  }
  .keys b {
    font-weight: normal;
    color: #fff;
    margin: 0 0.3rem 0 0.9rem;
  }
  .keys b:first-child {
    margin-left: 0;
  }
</style>
