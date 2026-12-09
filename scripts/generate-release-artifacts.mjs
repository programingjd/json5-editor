import { copyFile, lstat, readFile, readdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { createInterface } from 'node:readline/promises';
import { fileURLToPath } from 'node:url';
import { licenseArchive } from './license-archive.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
export const EXTENSIONS = ['editor', 'http_client'];
const USAGE = `Usage: node scripts/generate-release-artifacts.mjs [${EXTENSIONS.join('|')}]`;

export function parseExtensionChoice(value, { allowIndex = false } = {}) {
  const trimmed = String(value ?? '').trim();
  if (EXTENSIONS.includes(trimmed)) return trimmed;
  if (allowIndex && /^[1-9]\d*$/.test(trimmed)) {
    return EXTENSIONS[Number(trimmed) - 1] ?? null;
  }
  return null;
}

export function archivesFor(extension) {
  return [
    [`extensions/${extension}/dist`, 'chrome-extension-unpacked.zip'],
    [`extensions/${extension}/dist-firefox`, 'firefox-extension-unpacked.zip'],
    [`${extension}/dist`, 'standalone.zip'],
  ];
}

export async function resolveExtension(args, { input = process.stdin, output = process.stdout } = {}) {
  if (args.length > 1) {
    throw new Error(`Expected at most one argument.\n${USAGE}`);
  }
  if (args.length === 1) {
    const extension = parseExtensionChoice(args[0]);
    if (!extension) {
      throw new Error(`Unknown extension "${args[0]}". Expected one of: ${EXTENSIONS.join(', ')}.\n${USAGE}`);
    }
    return extension;
  }

  const rl = createInterface({ input, output, terminal: Boolean(input.isTTY) });
  try {
    output.write('Select extension:\n');
    EXTENSIONS.forEach((name, index) => {
      output.write(`  ${index + 1}. ${name}\n`);
    });
    const prompt = `Choice (1-${EXTENSIONS.length}): `;
    const lines = rl[Symbol.asyncIterator]();
    for (;;) {
      output.write(prompt);
      const { value, done } = await lines.next();
      if (done) {
        throw new Error(`No extension selected.\n${USAGE}`);
      }
      const trimmed = value.trim();
      const extension = parseExtensionChoice(trimmed, { allowIndex: true });
      if (extension) return extension;
      output.write(`Invalid choice "${trimmed}". Enter 1 for ${EXTENSIONS[0]} or 2 for ${EXTENSIONS[1]}.\n`);
    }
  } finally {
    rl.close();
  }
}

async function collectFiles(directory, prefix = '', files = new Map()) {
  for (const entry of await readdir(directory, { withFileTypes: true })) {
    const filename = path.join(directory, entry.name);
    const name = prefix + entry.name;
    if (entry.isDirectory()) {
      await collectFiles(filename, `${name}/`, files);
    } else if (entry.isFile()) {
      files.set(name, await readFile(filename));
    } else {
      throw new Error(`Unsupported release input: ${filename}`);
    }
  }
  return files;
}

async function main(args = process.argv.slice(2)) {
  if (args.length === 1 && (args[0] === '--help' || args[0] === '-h')) {
    console.log(USAGE);
    return;
  }
  const extension = await resolveExtension(args);
  const archives = archivesFor(extension);

  console.log(`Packaging release artifacts for ${extension}...`);
  for (const [source] of archives) {
    if (!(await lstat(path.join(root, source))).isDirectory()) {
      throw new Error(`Expected build directory: ${source}`);
    }
  }
  const sbom = path.join(root, 'assets', 'sbom.json');
  if (!(await lstat(sbom)).isFile()) throw new Error('Expected assets/sbom.json');

  for (const [source, output] of archives) {
    const files = await collectFiles(path.join(root, source));
    await writeFile(path.join(root, output), licenseArchive(files));
    console.log(`Created ${output} (${files.size} files, maximum compression)`);
  }
  await copyFile(sbom, path.join(root, 'sbom.json'));
  console.log('Copied sbom.json');
}

function isMainModule() {
  if (!process.argv[1]) return false;
  const entry = path.resolve(process.argv[1]);
  const self = path.resolve(fileURLToPath(import.meta.url));
  return process.platform === 'win32'
    ? entry.toLowerCase() === self.toLowerCase()
    : entry === self;
}

if (isMainModule()) {
  main().catch(error => {
    console.error(`Release artifacts failed: ${error.message}`);
    process.exitCode = 1;
  });
}
