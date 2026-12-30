import { existsSync } from 'node:fs'
import { spawnSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'

const projectRoot = fileURLToPath(new URL('..', import.meta.url))
const required = ['vite', 'react', 'typescript']
const missing = required.filter((name) => !existsSync(`${projectRoot}/node_modules/${name}`))

if (missing.length > 0) {
  console.log(`Installing missing web dependencies: ${missing.join(', ')}`)
  const result = spawnSync('npm', ['install', '--prefer-offline', '--no-audit', '--no-fund'], {
    cwd: projectRoot,
    stdio: 'inherit',
  })
  if (result.error) throw result.error
  if (result.status !== 0) process.exit(result.status ?? 1)
}
