// One local ONNX session per worker. Only paths travel through the terminal.
import { readFile, writeFile, rename } from 'node:fs/promises'
import { fileURLToPath, pathToFileURL } from 'node:url'

const [modulePath, modelDir] = process.argv.slice(2)
const directory = fileURLToPath(new URL('.', import.meta.url))
const started = new Date()
const transcript = {
  agent: 'laya', file: directory + 'transcript.json', model: modelDir,
  started: started.toISOString(), input_tokens: 0, output_tokens: 0, replies: 0,
}

async function run() {
  const { Laya } = await import(pathToFileURL(modulePath))
  const input = JSON.parse(await readFile(directory + 'input.json', 'utf8'))
  const jobs = Array.isArray(input) ? input : [input]
  const model = await Laya.load({
    modelDir, executionProviders: ['cpu'],
    sessionOptions: { intraOpNumThreads: 2, interOpNumThreads: 1 },
  })
  const results = []
  try {
    for (const job of jobs) {
      const result = await model.systemOne(job.state, job.questions)
      transcript.input_tokens += result.usage.input_tokens
      transcript.output_tokens += result.usage.output_tokens
      results.push({ id: job.id ?? results.length, ...result })
    }
  } finally {
    await model.close()
  }
  await writeFile(directory + 'results.json', JSON.stringify(results, null, 2))
  const date = new Date().toISOString().slice(0, 16).replace('T', ' ')
  const summary = 'Laya processed ' + results.length + ' item(s).'
  const handoff = [
    '# Handoff — ' + date + ' UTC', '',
    'These claims were true when written and may have moved on. Check state before acting.', '',
    '## In flight', summary, '', '## References', '- ' + directory + 'results.json', '',
    '## Suggested skills', '- laya-integration', '', '## Next session focus',
    'Review the answers and probabilities against the original task before acting.', '',
  ]
  await writeFile(directory + 'handoff.md', handoff.join('\n'))
  const text = summary + ' Results ' + directory + 'results.json\nHandoff ' + directory + 'handoff.md'
  transcript.last_reply = { text, t: new Date().toISOString() }
  transcript.replies = 1
  console.log(text)
}

try {
  await run()
} catch (error) {
  transcript.error = { message: error.message }
  console.error(error.message)
  process.exitCode = 1
}
transcript.ended = new Date().toISOString()
transcript.wall_s = Math.round((Date.now() - started.getTime()) / 1000)
await writeFile(transcript.file + '.tmp', JSON.stringify(transcript))
await rename(transcript.file + '.tmp', transcript.file)
