// `main` holds code npm doesn't serve yet, and `release` what it does. So a link to an example, and a
// command that installs a skill, names `release`, on every page the site serves, in the README and in the skills.
import { existsSync, globSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

process.chdir(fileURLToPath(new URL('../../', import.meta.url)));
const files = globSync(['site/build/client/**/*.{html,md,txt,js}', 'README.md', 'skills/**/*.md']);
const problems = new Set();
let count = 0;
for (const file of files) {
  const text = readFileSync(file, 'utf8');
  for (const [link, ref, path] of text.matchAll(/github\.com\/reylosql\/reylo\/(?:tree|blob|raw)\/([\w.-]+)\/((?:examples|skills)(?:\/[\w.-]*\w)*)/g)) {
    count++;
    if (ref === 'main') problems.add(`${file}: ${link} is unreleased code: link to tree/release`);
    else if (ref === 'release' && !existsSync(path)) problems.add(`${file}: ${link} doesn't exist`);
  }
  for (const [command] of text.matchAll(/skills add (?:https:\/\/github\.com\/)?reylosql\/reylo(?:\/tree\/main)?(?![\w/#-])/g)) {
    problems.add(`${file}: \`${command}\` installs the unreleased skill: use https://github.com/reylosql/reylo/tree/release`);
  }
}
if (!count) problems.add('no link to an example found: has the build moved?');
if (problems.size) {
  console.error([...problems].join('\n'));
  process.exit(1);
}
console.log(`check-released-links: ${count} links to examples, none to main`);
