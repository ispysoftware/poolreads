<script setup>
import { computed, onMounted, onUnmounted, reactive, ref, watch } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { getCurrentWebview } from '@tauri-apps/api/webview'
import { open } from '@tauri-apps/plugin-dialog'
import Audible from './Audible.vue'

const QUALITY = {
  voice: { label: 'Voice (mono, 64 kbps)', bitrateKbps: 64, mono: true },
  clear: { label: 'Clearer voice (mono, 96 kbps)', bitrateKbps: 96, mono: true },
  music: { label: 'Music (stereo, 192 kbps)', bitrateKbps: 192, mono: false },
}

const ANNOUNCE = { none: 'None', chapter: 'Chapter and Part', time: 'Time' }

const saved = (() => {
  try { return JSON.parse(localStorage.getItem('settings')) || {} } catch { return {} }
})()
// This used to be a tick box.
if (typeof saved.announce === 'boolean') saved.announce = saved.announce ? 'chapter' : 'none'
const settings = reactive({
  useChapters: true, targetMinutes: 8, quality: 'voice', keepMp3: true, announce: 'chapter', ownFolder: true, showHelp: true,
  audibleFolder: null, audibleCountry: 'au', booksFolder: null,
  skippedUpdate: null, // the newer version whose notice was closed
  ...saved,
})
watch(settings, (s) => {
  try { localStorage.setItem('settings', JSON.stringify(s)) } catch { /* not essential */ }
})

const tab = ref('convert') // or 'audible'
const sources = ref([])
const parts = ref([])
const folderName = ref('')
const drives = ref([])
const dest = ref(null) // { path, name, free }
const reading = ref(false)
const planning = ref(false)
const running = ref(false)
const cancelling = ref(false)
const progress = ref(null)
const message = ref(null) // { kind: 'error' | 'done', text }
const dragging = ref(false)
const update = ref(null) // { version, problem } when there's a newer PoolReads

const usable = computed(() => sources.value.filter((s) => !s.problem))
const totalBytes = computed(() => parts.value.reduce((n, p) => n + p.estBytes, 0))
const totalTime = computed(() => parts.value.reduce((n, p) => n + p.end - p.start, 0))
const roughCuts = computed(() => parts.value.filter((p) => !p.cleanEnd).length)
const tooBig = computed(() => dest.value?.free != null && totalBytes.value > dest.value.free)
const percent = computed(() => {
  const p = progress.value
  return p && p.total ? Math.min(100, Math.floor((p.done / p.total) * 100)) : 0
})
const options = computed(() => {
  const { bitrateKbps, mono } = QUALITY[settings.quality] ?? QUALITY.voice
  return {
    useChapters: settings.useChapters, targetMinutes: Number(settings.targetMinutes),
    bitrateKbps, mono, keepMp3: settings.keepMp3, announce: settings.announce,
  }
})
const canStart = computed(() =>
  parts.value.length && dest.value && !tooBig.value && !planning.value && !reading.value && !running.value)
const status = computed(() => {
  if (running.value) {
    if (cancelling.value) return 'Cancelling and removing copied files'
    return progress.value?.stage === 'copy'
      ? `Copying to ${dest.value.name}, ${percent.value}%`
      : `Converting, ${percent.value}%`
  }
  if (reading.value) return 'Reading files'
  if (planning.value) return progress.value ? `Listening for pauses, ${percent.value}%` : 'Working out the parts'
  return ''
})

function time(s) {
  s = Math.round(s)
  const h = Math.floor(s / 3600), m = Math.floor((s % 3600) / 60), sec = String(s % 60).padStart(2, '0')
  return h ? `${h}:${String(m).padStart(2, '0')}:${sec}` : `${m}:${sec}`
}
function size(b) {
  return b >= 1e9 ? `${(b / 1e9).toFixed(1)} GB` : `${Math.max(1, Math.round(b / 1e6))} MB`
}
const fail = (e) => { message.value = { kind: 'error', text: String(e) } }

async function add(paths) {
  if (!paths?.length || running.value || reading.value) return
  tab.value = 'convert'
  reading.value = true
  message.value = null
  try {
    const have = new Set(sources.value.map((s) => s.path))
    const found = (await invoke('read_files', { paths })).filter((s) => !have.has(s.path))
    if (!found.length) fail('No new audio files there.')
    sources.value.push(...found)
    const first = usable.value[0]
    if (!folderName.value && first) folderName.value = first.album || first.title
  } catch (e) { fail(e) }
  reading.value = false
}
async function addFiles() {
  add(await open({
    multiple: true,
    filters: [{ name: 'Audio', extensions: ['mp3', 'm4a', 'm4b', 'flac', 'wav', 'ogg', 'aac'] }],
  }))
}
async function addFolder() {
  const folder = await open({ directory: true })
  if (folder) add([folder])
}
function move(i, by) {
  const list = sources.value
  ;[list[i], list[i + by]] = [list[i + by], list[i]]
}
function remove(i) {
  sources.value.splice(i, 1)
  if (!sources.value.length) folderName.value = ''
}
function clear() {
  sources.value = []
  folderName.value = ''
}

// Any change to the files or splitting settings makes a new plan. Pause scans are
// cached by the back end, so only the first plan for a long file is slow.
let planId = 0
let planTimer
watch([sources, options], () => {
  clearTimeout(planTimer)
  const id = ++planId
  message.value = null
  progress.value = null
  planning.value = usable.value.length > 0
  if (!planning.value) { parts.value = [] }
  planTimer = setTimeout(async () => {
    try {
      const made = await invoke('make_plan', { sources: usable.value, options: options.value })
      if (id === planId) parts.value = made
    } catch (e) {
      if (id === planId) { parts.value = []; fail(e) }
    }
    if (id === planId) { planning.value = false; progress.value = null }
  }, 200)
}, { deep: true })

async function refreshDrives() {
  if (running.value) return
  try { drives.value = await invoke('list_drives') } catch { drives.value = [] }
  const d = dest.value
  if (!d) {
    const player = drives.value.find((x) => /shokz|swim|xtrainerz/i.test(`${x.name} ${x.path}`))
    if (player) dest.value = player
  } else if (d.custom) {
    d.free = await invoke('free_space', { path: d.path })
  } else {
    dest.value = drives.value.find((x) => x.path === d.path) ?? null
  }
}
async function chooseDest() {
  const path = await open({ directory: true, title: 'Where should the files go?' })
  if (!path) return
  const name = path.split(/[\\/]/).filter(Boolean).pop() || path
  dest.value = { path, name, custom: true, free: await invoke('free_space', { path }) }
}

async function start() {
  running.value = true
  cancelling.value = false
  progress.value = null
  message.value = null
  const count = parts.value.length
  try {
    const where = await invoke('start', {
      parts: parts.value, dest: dest.value.path, options: options.value,
      folder: settings.ownFolder ? folderName.value || 'Audio' : null,
    })
    message.value = {
      kind: 'done',
      text: `${count} ${count === 1 ? 'file' : 'files'} copied to ${where}. ` +
        'Eject the player before you unplug it.',
    }
  } catch (e) {
    fail(e === 'Cancelled' ? 'Cancelled. Nothing was left on the player.' : e)
  }
  running.value = false
  progress.value = null
  refreshDrives()
}
function cancel() {
  cancelling.value = true
  invoke('cancel')
}

// Being offline, or GitHub not answering, isn't worth a message.
async function checkUpdate() {
  try {
    const version = await invoke('check_update')
    if (version && version !== settings.skippedUpdate) update.value = { version, problem: '' }
  } catch { /* it looks again next time the app opens */ }
}
async function openDownloadPage() {
  try { await invoke('open_download_page') } catch (e) { update.value.problem = String(e) }
}
function skipUpdate() {
  settings.skippedUpdate = update.value.version
  update.value = null
}

const stops = []
let driveTimer
onMounted(async () => {
  stops.push(await listen('progress', (e) => {
    const forRun = e.payload.stage !== 'scan'
    if (forRun ? running.value : planning.value) progress.value = e.payload
  }))
  stops.push(await getCurrentWebview().onDragDropEvent(({ payload }) => {
    dragging.value = payload.type === 'enter' || payload.type === 'over'
    if (payload.type === 'drop') add(payload.paths)
  }))
  checkUpdate()
  refreshDrives()
  driveTimer = setInterval(refreshDrives, 3000)
  add(await invoke('startup_files'))
})
onUnmounted(() => { stops.forEach((s) => s()); clearInterval(driveTimer) })
</script>

<template>
  <div class="app" :class="{ dragging }">
    <nav class="tabs">
      <div role="tablist" aria-label="Sections">
        <button role="tab" :aria-selected="tab === 'convert'" @click="tab = 'convert'">Convert</button>
        <button role="tab" :aria-selected="tab === 'audible'" @click="tab = 'audible'">Audible</button>
      </div>
      <button class="help-toggle" :aria-expanded="settings.showHelp" aria-controls="help" @click="settings.showHelp = !settings.showHelp">
        {{ settings.showHelp ? 'Hide help' : 'Show help' }}
      </button>
    </nav>

    <div v-if="update" class="update" role="status">
      <p>PoolReads {{ update.version }} is available. <span v-if="update.problem">{{ update.problem }}</span></p>
      <button @click="openDownloadPage">Open download page</button>
      <button class="quiet" @click="skipUpdate">Skip this version</button>
    </div>

    <aside v-show="settings.showHelp" id="help" class="help" aria-label="Help">
      <p>
        PoolReads turns audiobooks, podcasts and music into short, numbered MP3s and copies them to a
        swim player or any simple MP3 player. Each file can start by saying its chapter and part, or
        how far into the book it is, so you know where you are without a screen.
      </p>
      <ol>
        <li><b>Add a book.</b> Drop files into the Convert tab. For a book in your own Audible library, sign in on the Audible tab, choose Get, then Add to Convert.</li>
        <li><b>Choose how to split it.</b> Set a length for each file. The list on the right shows the MP3s you'll get.</li>
        <li><b>Copy it over.</b> Plug in your player, pick it under Copy to, then choose Convert and copy. Eject the player before you unplug it.</li>
      </ol>
      <p><small>Audible books are for your own personal use.</small></p>
    </aside>

    <Audible v-show="tab === 'audible'" :active="tab === 'audible'" :settings="settings" :busy="running" @use="add" />

    <div v-show="tab === 'convert'" class="view">
    <main>
      <section class="files" aria-labelledby="h-files">
        <header>
          <h2 id="h-files">Files to convert</h2>
          <button :disabled="running" @click="addFiles">Add files</button>
          <button :disabled="running" @click="addFolder">Add folder</button>
          <button v-if="sources.length" class="quiet" :disabled="running" @click="clear">Clear</button>
        </header>

        <div v-if="!sources.length" class="empty">
          <p>Drop audiobooks, podcasts or music here</p>
          <small>MP3, M4A, M4B, FLAC, WAV or OGG. Audible books come in through the Audible tab.</small>
        </div>
        <ol v-else class="sources">
          <li v-for="(s, i) in sources" :key="s.path" :class="{ bad: s.problem }">
            <div class="grow">
              <span class="name" :title="s.path">{{ s.name }}</span>
              <small v-if="s.problem">{{ s.problem }}</small>
              <small v-else>
                {{ time(s.duration) }}<template v-if="s.chapters.length > 1">, {{ s.chapters.length }} chapters</template>
              </small>
            </div>
            <button class="icon" :disabled="i === 0 || running" :aria-label="`Move ${s.name} up`" @click="move(i, -1)">↑</button>
            <button class="icon" :disabled="i === sources.length - 1 || running" :aria-label="`Move ${s.name} down`" @click="move(i, 1)">↓</button>
            <button class="icon" :disabled="running" :aria-label="`Remove ${s.name}`" @click="remove(i)">×</button>
          </li>
        </ol>

        <fieldset :disabled="running" aria-labelledby="h-split">
          <h3 id="h-split">Splitting</h3>
          <label class="row">
            <span>Aim for</span>
            <input v-model="settings.targetMinutes" type="range" min="2" max="20" step="1" />
            <output>{{ settings.targetMinutes }} min</output>
          </label>
          <label class="check">
            <input v-model="settings.useChapters" type="checkbox" />
            <span>Start a new file at each chapter</span>
          </label>
          <label class="row">
            <span>Announce</span>
            <select v-model="settings.announce">
              <option v-for="(name, k) in ANNOUNCE" :key="k" :value="k">{{ name }}</option>
            </select>
          </label>
          <label class="row">
            <span>Quality</span>
            <select v-model="settings.quality">
              <option v-for="(q, k) in QUALITY" :key="k" :value="k">{{ q.label }}</option>
            </select>
          </label>
          <label class="check">
            <input v-model="settings.keepMp3" type="checkbox" />
            <span>Cut MP3s without re-encoding <small>Faster, and no quality loss</small></span>
          </label>
        </fieldset>
      </section>

      <section class="parts" aria-labelledby="h-parts">
        <header>
          <h2 id="h-parts">MP3s to make</h2>
          <span v-if="parts.length" class="sum">
            {{ parts.length }} {{ parts.length === 1 ? 'file' : 'files' }}, {{ time(totalTime) }}, about {{ size(totalBytes) }}
          </span>
        </header>
        <p v-if="roughCuts" class="hint">
          {{ roughCuts }} {{ roughCuts === 1 ? 'cut has' : 'cuts have' }} no pause nearby and may land mid-sentence.
        </p>
        <div v-if="!parts.length" class="empty small">
          <p>{{ planning ? status : 'The MP3s will be listed here before you copy them' }}</p>
        </div>
        <ol v-else class="list" :class="{ stale: planning }">
          <li v-for="p in parts" :key="p.fileName">
            <span class="name">{{ p.fileName }}</span>
            <span v-if="!p.cleanEnd" class="rough" title="No pause found near the end of this part">rough cut</span>
            <span class="len">{{ time(p.end - p.start) }}</span>
          </li>
        </ol>
      </section>
    </main>

    <footer>
      <p v-if="message" class="message" :class="message.kind" :role="message.kind === 'error' ? 'alert' : 'status'">
        {{ message.text }}
      </p>
      <div class="dest">
        <label class="field">
          <span>Copy to</span>
          <select :value="dest?.path ?? ''" :disabled="running"
            @change="dest = drives.find((d) => d.path === $event.target.value) ?? dest">
            <option value="" disabled>{{ drives.length ? 'Choose a drive' : 'No USB drive found' }}</option>
            <option v-if="dest?.custom" :value="dest.path">{{ dest.path }}</option>
            <option v-for="d in drives" :key="d.path" :value="d.path">{{ d.name }} ({{ size(d.free) }} free)</option>
          </select>
        </label>
        <button :disabled="running" @click="chooseDest">Other folder</button>
        <label class="field grow">
          <span class="check">
            <input v-model="settings.ownFolder" type="checkbox" :disabled="running" /> In a folder called
          </span>
          <input v-model="folderName" type="text" :disabled="!settings.ownFolder || running" aria-label="Folder name" />
        </label>
        <button v-if="running" :disabled="cancelling" @click="cancel">Cancel</button>
        <button v-else class="primary" :disabled="!canStart" @click="start">Convert and copy</button>
      </div>
      <p v-if="tooBig && !running" class="message error" role="alert">
        This needs about {{ size(totalBytes) }}, but {{ dest.name }} only has {{ size(dest.free) }} free.
      </p>
      <div v-if="running || planning || reading" class="progress">
        <div class="lane" role="progressbar" aria-label="Progress" :aria-valuenow="percent" aria-valuemin="0" aria-valuemax="100">
          <div :style="{ width: percent + '%' }" />
        </div>
        <span>{{ status }}</span>
      </div>
    </footer>
    </div>
  </div>
</template>
