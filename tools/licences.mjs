// Writes the licences of every library in the app to one file, to go in the installers:
//   node tools/licences.mjs src-tauri/gen/libraries.txt
// Run `npm ci` first. Rust libraries used on only one system are listed for all of them.
import { execFileSync } from 'node:child_process'
import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs'
import { basename, dirname, join } from 'node:path'

const out = process.argv[2]
const run = (cmd, args, options = {}) =>
  execFileSync(cmd, args, { encoding: 'utf8', maxBuffer: 2 ** 30, ...options })

const metadata = JSON.parse(run('cargo', ['metadata', '--locked', '--format-version', '1'], { cwd: 'src-tauri' }))
const rust = metadata.packages
  .filter((p) => p.source)
  .map((p) => ({ name: `${p.name} ${p.version}`, licence: p.license, home: p.repository, dir: dirname(p.manifest_path) }))

// Windows can only start npm through a shell.
const web = run('npm', ['ls', '--omit=dev', '--all', '--parseable'], { shell: process.platform === 'win32' })
  .split(/\r?\n/)
  .filter((dir) => dir.includes('node_modules'))
  .map((dir) => {
    const p = JSON.parse(readFileSync(join(dir, 'package.json'), 'utf8'))
    return { name: `${p.name} ${p.version}`, licence: p.license, home: p.repository?.url ?? p.homepage, dir }
  })

// LAME and FDK AAC sit one folder down, inside the Rust libraries that build them.
function licenceFiles(dir, depth = 1) {
  return readdirSync(dir, { withFileTypes: true }).flatMap((f) => {
    const path = join(dir, f.name)
    if (f.isDirectory()) return depth || /^licen[cs]es?$/i.test(f.name) ? licenceFiles(path, depth - 1) : []
    const inLicenceFolder = /^licen[cs]es?$/i.test(basename(dir))
    return inLicenceFolder || /^(licen[cs]e|copying|copyright|notice|unlicense)/i.test(f.name) ? [path] : []
  })
}

const libraries = [...rust, ...web].sort((a, b) => a.name.localeCompare(b.name))
const texts = new Map()
for (const { name, dir } of libraries) {
  for (const file of existsSync(dir) ? licenceFiles(dir) : []) {
    const text = readFileSync(file, 'utf8').replaceAll('\r\n', '\n').trim()
    if (text) texts.set(text, (texts.get(text) ?? new Set()).add(name))
  }
}
if (libraries.length < 100 || ![...texts.values()].some((names) => [...names].some((n) => n.startsWith('mp3lame-sys')))) {
  throw new Error('Some libraries are missing')
}

const line = '='.repeat(80)
mkdirSync(dirname(out), { recursive: true })
writeFileSync(
  out,
  [
    'Libraries used by PoolReads, with the licence each one names, then the licence texts they come with.',
    '',
    ...libraries.map((l) => `${l.name}: ${l.licence ?? 'see its text below'}${l.home ? ` (${l.home})` : ''}`),
    ...[...texts].flatMap(([text, names]) => ['', line, [...names].join(', '), line, '', text]),
    '',
  ].join('\n'),
)
console.log(`${libraries.length} libraries and ${texts.size} licence texts in ${out}`)
