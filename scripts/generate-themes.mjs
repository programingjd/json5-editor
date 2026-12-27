import { spawnSync } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

// Bundles the themes which the editor's Theme dialog has without a search, from
// VS Code extensions in the Open VSX Registry. Their colors are read by the
// importer of the editor, which needs a local Rust toolchain.
const EXTENSIONS = [
  { extension: 'arcticicestudio.nord-visual-studio-code', version: '0.19.0', repository: 'nordtheme/visual-studio-code' },
  { extension: 'akamud.vscode-theme-onedark', version: '2.3.0', repository: 'akamud/vscode-theme-onedark' },
  { extension: 'GitHub.github-vscode-theme', version: '6.8.0', repository: 'primer/github-vscode-theme' },
  { extension: 'dracula-theme.theme-dracula', version: '2.25.1', repository: 'dracula/visual-studio-code' },
  { extension: 'IllegalStudio.nord-light-theme', version: '1.0.1', repository: 'nord-light/vscode' },
  { extension: 'akamud.vscode-theme-onelight', version: '2.3.0', repository: 'akamud/vscode-theme-onelight' },
  { extension: 'Mopsgamer.dracula-highlighting', version: '0.3.0', repository: 'Mopsgamer/dracula-highlighting' },
];

// In the order of the dialog, which puts those of the current mode first.
const THEMES = [
  ['nord', 'Nord', 'arcticicestudio.nord-visual-studio-code', 'themes/nord-color-theme.json'],
  ['onedark', 'One Dark', 'akamud.vscode-theme-onedark', 'themes/OneDark.json'],
  ['github-dark', 'GitHub Dark', 'GitHub.github-vscode-theme', 'themes/dark.json'],
  ['dracula', 'Dracula', 'dracula-theme.theme-dracula', 'theme/dracula.json'],
  ['nord-light', 'Nord Light', 'IllegalStudio.nord-light-theme', 'themes/nord-light-color-theme.json'],
  ['one-light', 'One Light', 'akamud.vscode-theme-onelight', 'themes/OneLight.json'],
  ['github-light', 'GitHub Light', 'GitHub.github-vscode-theme', 'themes/light.json'],
  ['dracula-light', 'Dracula Light', 'Mopsgamer.dracula-highlighting', 'themes/light-modern-dracula.json'],
];

async function download(extension, file) {
  const { version } = EXTENSIONS.find(entry => entry.extension === extension);
  const url = `https://open-vsx.org/vscode/unpkg/${extension.replace('.', '/')}/${version}/extension/${file}`;
  const response = await fetch(url);
  if (!response.ok) throw new Error(`Download failed: ${response.status} ${url}`);
  return (await response.text()).replaceAll('\r\n', '\n');
}

const files = await Promise.all(THEMES.map(async ([id, name, extension, file]) =>
  [id, name, await download(extension, file)]));
const licenses = await Promise.all(EXTENSIONS.map(async ({ extension, repository }) => {
  const license = await download(extension, 'LICENSE.txt');
  if (!license.includes('Permission is hereby granted, free of charge')) throw new Error(`${extension} no longer has the MIT license`);
  return `${extension}\nhttps://github.com/${repository}\n\n${license.trim()}\n`;
}));

const root = fileURLToPath(new URL('../', import.meta.url));
const converted = spawnSync('cargo', ['+stable', 'run', '--quiet', '--locked', '--target', 'host-tuple',
  '-p', 'gpui-json5-processor', '--example', 'convert_themes'],
{ cwd: root, input: JSON.stringify(files), encoding: 'utf8', stdio: ['pipe', 'pipe', 'inherit'] });
if (converted.error) throw converted.error;
if (converted.status !== 0) throw new Error('The themes could not be converted');

const output = new URL('../assets/themes/', import.meta.url);
writeFileSync(new URL('bundled.json', output), converted.stdout);
writeFileSync(new URL('LICENSE', output), licenses.join(`\n${'-'.repeat(72)}\n\n`));
// For the software bill of materials.
writeFileSync(new URL('sources.json', output), JSON.stringify(EXTENSIONS.map(entry => ({
  ...entry, repository: `https://github.com/${entry.repository}`, license: 'MIT',
})), null, 2) + '\n');
console.log(`Bundled ${JSON.parse(readFileSync(new URL('bundled.json', output), 'utf8')).length} themes.`);
