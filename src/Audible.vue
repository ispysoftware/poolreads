<script setup>
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { open } from '@tauri-apps/plugin-dialog'

// settings is the app's saved settings object; busy is true while
// the Convert tab is converting or copying; active is true while this tab is showing.
const props = defineProps({ settings: Object, busy: Boolean, active: Boolean })
const emit = defineEmits(['use'])

const COUNTRIES = {
  au: 'Australia', us: 'United States', uk: 'United Kingdom', ca: 'Canada', de: 'Germany', fr: 'France',
  it: 'Italy', es: 'Spain', in: 'India', jp: 'Japan', br: 'Brazil',
}

const status = ref(undefined) // undefined while looking; then { cli, country, booksDir }
const installing = ref(null) // { done, total } in bytes while audible-cli is being installed
const books = ref([])
const loading = ref(false)
const query = ref('')
const login = ref(null) // { url, step: 'window' | 'paste' | 'finishing', pasted } while signing in
const job = ref(null) // { asin, stage, done, total, cancelling } while a book is being fetched
const message = ref(null) // { kind: 'error' | 'done', text }

const shown = computed(() => {
  const words = query.value.toLowerCase().split(/\s+/).filter(Boolean)
  if (!words.length) return books.value
  return books.value.filter((b) => {
    const text = `${b.title} ${b.authors} ${b.series} ${b.narrators}`.toLowerCase()
    return words.every((w) => text.includes(w))
  })
})
const percent = computed(() => {
  const j = job.value
  return j?.total ? Math.min(100, Math.floor((j.done / j.total) * 100)) : null
})
const jobText = computed(() => {
  const j = job.value
  if (!j) return ''
  if (j.cancelling) return 'Stopping'
  if (j.stage === 'unlock') return `Unlocking, ${percent.value ?? 0}%`
  if (percent.value != null) return `Downloading, ${percent.value}%`
  return j.done ? `Downloading, ${Math.round(j.done / 1e6)} MB` : 'Asking Audible for the book'
})

function length(minutes) {
  const h = Math.floor(minutes / 60), m = minutes % 60
  return h ? `${h} h ${m} min` : `${m} min`
}
const fail = (e) => { message.value = { kind: 'error', text: String(e) } }
const folders = () => ({ folder: props.settings.audibleFolder, books: props.settings.booksFolder })

async function refreshStatus() {
  try {
    status.value = await invoke('audible_status', folders())
  } catch (e) { status.value = { cli: null, country: null, booksDir: '' }; fail(e) }
  if (status.value.cli && status.value.country && !books.value.length) load(false)
}
// Installs audible-cli the first time this tab is showing and there's no copy to use.
// If that fails, trying again is left to the button.
let tried = false
watch(() => props.active && status.value && !status.value.cli, (needed) => {
  if (needed && !tried) install()
})
async function install() {
  tried = true
  message.value = null
  installing.value = { done: 0, total: 0 }
  try {
    await invoke('audible_install')
    await refreshStatus()
  } catch (e) { fail(e) }
  installing.value = null
}
const installText = computed(() => {
  const { done, total } = installing.value
  if (!done) return 'Looking for the newest version'
  return done < total ? `Downloading, ${Math.floor((done / total) * 100)}%` : 'Installing, which can take a minute or two'
})
async function chooseCli() {
  const folder = await open({ directory: true, title: 'Folder that contains audible-cli' })
  if (!folder) return
  props.settings.audibleFolder = folder
  status.value = undefined
  await refreshStatus()
}
async function chooseBooks() {
  const folder = await open({ directory: true, title: 'Where should unlocked books be kept?' })
  if (!folder) return
  props.settings.booksFolder = folder
  await refreshStatus()
  if (status.value.country) load(false)
}

async function load(refresh) {
  loading.value = true
  if (refresh) message.value = null
  try {
    books.value = await invoke('audible_library', { refresh, books: props.settings.booksFolder })
  } catch (e) { fail(e) }
  loading.value = false
}

// Signing in happens on Amazon's own page. audible-cli says which page, a window shows it,
// and the address it ends on goes back to audible-cli. If the window route doesn't work,
// the same thing can be done by hand in any browser.
async function signIn() {
  message.value = null
  try {
    const url = await invoke('audible_login_begin', { country: props.settings.audibleCountry })
    login.value = { url, step: 'window', pasted: '' }
    await openWindow()
  } catch (e) { login.value = null; fail(e) }
}
async function openWindow() {
  login.value.step = 'window'
  try {
    await finish(await invoke('audible_login_window'))
  } catch (e) {
    if (!login.value) return
    login.value.step = 'paste'
    if (e !== 'Cancelled') fail(e)
  }
}
async function finish(address) {
  login.value.step = 'finishing'
  try {
    await invoke('audible_login_finish', { address })
    login.value = null
    await refreshStatus()
  } catch (e) {
    // A refused code can't be tried twice, so this attempt is over either way.
    const hadCode = !String(e).startsWith('That address')
    if (hadCode) { login.value = null; invoke('audible_login_cancel') } else login.value.step = 'paste'
    fail(e)
  }
}
async function copyUrl() {
  try { await navigator.clipboard.writeText(login.value.url) } catch { fail("Couldn't copy. Select the address and copy it yourself.") }
}
function cancelLogin() {
  login.value = null
  invoke('audible_login_cancel')
}
async function signOut() {
  message.value = null
  try {
    const note = await invoke('audible_sign_out')
    if (note) message.value = { kind: 'error', text: note }
  } catch (e) { fail(e) }
  books.value = []
  await refreshStatus()
}

async function get(book) {
  job.value = { asin: book.asin, stage: 'download', done: 0, total: 0, cancelling: false }
  message.value = null
  try {
    book.files = await invoke('audible_fetch', { book, books: props.settings.booksFolder })
    message.value = { kind: 'done', text: `"${book.title}" is ready.` }
  } catch (e) {
    fail(e === 'Cancelled' ? 'Stopped. The download will carry on from here next time.' : e)
  }
  job.value = null
}
function cancel() {
  job.value.cancelling = true
  invoke('cancel')
}

let stop, stopInstall
onMounted(async () => {
  stop = await listen('audible-progress', (e) => {
    if (job.value?.asin === e.payload.asin) Object.assign(job.value, e.payload)
  })
  stopInstall = await listen('audible-install', (e) => {
    if (installing.value) Object.assign(installing.value, e.payload)
  })
  refreshStatus()
})
onUnmounted(() => { stop?.(); stopInstall?.() })
</script>

<template>
  <div class="audible">
    <div v-if="status === undefined" class="empty small"><p>Looking for audible-cli</p></div>

    <div v-else-if="installing" class="setup">
      <h2>Getting audible-cli</h2>
      <p>It's a separate, free program that talks to Audible. This only happens once.</p>
      <div class="progress">
        <div class="lane" role="progressbar" aria-label="audible-cli download" :aria-valuenow="installing.total ? Math.floor((installing.done / installing.total) * 100) : undefined" aria-valuemin="0" aria-valuemax="100">
          <div :style="{ width: (installing.total ? (installing.done / installing.total) * 100 : 0) + '%' }" />
        </div>
        <span>{{ installText }}</span>
      </div>
    </div>

    <div v-else-if="!status.cli" class="setup">
      <h2>audible-cli is needed for this tab</h2>
      <p>
        It's a separate, free program that talks to Audible. The app can install it, or you can choose
        the folder of a copy you already have.
      </p>
      <div class="buttons">
        <button class="primary" @click="install">Install it</button>
        <button @click="chooseCli">Choose folder</button>
        <button @click="status = undefined; refreshStatus()">Look again</button>
      </div>
    </div>

    <div v-else-if="!status.country" class="setup">
      <h2>Sign in to Audible</h2>
      <template v-if="!login">
        <p>
          You sign in on Amazon's own page, in a separate window. This computer is then added to your
          Amazon account as a device, the same as installing the Audible app would. Signing out removes it.
        </p>
        <label class="row">
          <span>Store</span>
          <select v-model="settings.audibleCountry">
            <option v-for="(name, code) in COUNTRIES" :key="code" :value="code">{{ name }}</option>
          </select>
        </label>
        <div class="buttons"><button class="primary" @click="signIn">Sign in</button></div>
      </template>
      <template v-else-if="login.step === 'window'">
        <p>Carry on in the sign-in window. Close it to cancel or to sign in with your own browser.</p>
      </template>
      <template v-else-if="login.step === 'finishing'">
        <p>Finishing sign-in with Audible</p>
      </template>
      <template v-else>
        <p>To sign in with your own browser instead:</p>
        <ol class="steps">
          <li>
            Copy this address and open it in your browser.
            <span class="row">
              <input :value="login.url" type="text" readonly aria-label="Amazon sign-in address" @focus="$event.target.select()" />
              <button @click="copyUrl">Copy</button>
            </span>
          </li>
          <li>Sign in. Amazon then shows a page saying it can't be found. That's expected.</li>
          <li>Copy that page's whole address from the address bar and paste it here.</li>
        </ol>
        <input v-model="login.pasted" type="text" placeholder="https://www.amazon…/ap/maplanding?…" aria-label="Address of the page Amazon ended on" />
        <div class="buttons">
          <button class="primary" :disabled="!login.pasted.trim()" @click="finish(login.pasted)">Finish signing in</button>
          <button @click="openWindow">Open the sign-in window again</button>
          <button class="quiet" @click="cancelLogin">Cancel</button>
        </div>
      </template>
    </div>

    <section v-else class="library" aria-labelledby="h-library">
      <header>
        <h2 id="h-library">Your Audible library</h2>
        <input v-model="query" type="search" placeholder="Search" aria-label="Search your library" />
        <button :disabled="loading || !!job" @click="load(true)">Refresh</button>
        <button class="quiet" :disabled="!!job" @click="signOut">Sign out</button>
      </header>
      <div v-if="!shown.length" class="empty small">
        <p>{{ loading ? 'Fetching your library from Audible' : books.length ? 'Nothing matches that search' : 'No books found' }}</p>
      </div>
      <ol v-else class="books" :class="{ stale: loading }">
        <li v-for="b in shown" :key="b.asin">
          <img v-if="b.coverUrl" :src="b.coverUrl" alt="" loading="lazy" width="48" height="48" />
          <span v-else class="nocover" aria-hidden="true" />
          <div class="grow">
            <span class="name" :title="b.title">{{ b.title }}</span>
            <small>
              {{ b.authors }}<template v-if="b.series">, {{ b.series }}</template>, {{ length(b.minutes) }}
            </small>
            <div v-if="job?.asin === b.asin" class="progress">
              <div class="lane" role="progressbar" :aria-label="`Progress for ${b.title}`" :aria-valuenow="percent ?? undefined" aria-valuemin="0" aria-valuemax="100">
                <div :style="{ width: (percent ?? 0) + '%' }" />
              </div>
              <span>{{ jobText }}</span>
            </div>
          </div>
          <button v-if="job?.asin === b.asin" :disabled="job.cancelling" @click="cancel">Stop</button>
          <button v-else-if="b.files.length" class="primary" :disabled="busy" @click="emit('use', b.files)">Add to Convert</button>
          <button v-else :disabled="!!job || busy" @click="get(b)">Get</button>
        </li>
      </ol>
      <p class="where">
        <span>Unlocked books are kept in <span class="path">{{ status.booksDir }}</span></span>
        <button :disabled="!!job" @click="chooseBooks">Change</button>
      </p>
    </section>

    <p v-if="message" class="message" :class="message.kind" :role="message.kind === 'error' ? 'alert' : 'status'">
      {{ message.text }}
    </p>
  </div>
</template>
