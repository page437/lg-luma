// Runs `home.sh early` and `boot` in a pretended TV: every absolute path points into a temporary
// directory and the TV's programs are small stand-ins.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';

const source = fs.readFileSync(new URL('../tv/home.sh', import.meta.url), 'utf8');

function tv(t, { alive = true, draws = true } = {}) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'luma-early-'));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const at = (name) => path.join(root, name);
  for (const name of ['state', 'tmp', 'exe', 'run', 'prefs', 'bin', 'app']) fs.mkdirSync(at(name));
  const app = at('app');
  fs.writeFileSync(path.join(app, 'luma'), 'luma', { mode: 0o755 });
  fs.writeFileSync(at('exe/com.webos.app.home'), 'lg');
  fs.writeFileSync(at('mounts'), '');
  fs.writeFileSync(at('state/state.json'), JSON.stringify({ appDir: app, enabled: true, homeId: 'com.webos.app.home', method: 'executable' }, null, 2) + '\n');
  if (draws) fs.writeFileSync(at('tmp/luma-home.log'), 'Luma startup: first frame\n');
  const bin = (name, body) => fs.writeFileSync(at(`bin/${name}`), `#!/bin/sh\n${body}\n`, { mode: 0o755 });
  bin('id', 'echo 0');
  bin('mount', `ln -f "$2" "$3"; echo "x $3 x" >>${at('mounts')}`);
  bin('umount', `rm -f "$1"; echo lg >"$1"; : >${at('mounts')}`);
  bin('pgrep', alive ? 'echo 99999999' : 'exit 1');
  bin('kill', ':');
  bin('usleep', ':');
  bin('sleep', ':');
  bin('luna-send', `echo "$@" >>${at('launched')}`);
  const stat = spawnSync('sh', ['-c', 'command -v stat'], { encoding: 'utf8' }).stdout.trim();
  bin('stat', `[ "$2" = %u ] && { echo 0; exit; }; exec ${stat} "$@"`);
  // /tmp first: the temporary directory itself may live there.
  const script = source
    .replaceAll('/tmp/', `${at('tmp')}/`)
    .replaceAll('/var/lib/luma-home', at('state'))
    .replaceAll('/var/run/luma-home', at('run/luma-home'))
    .replaceAll('/var/luna/preferences', at('prefs'))
    .replaceAll('/proc/mounts', at('mounts'))
    .replaceAll('/var/log/messages', at('messages'))
    .replaceAll('/usr/bin/$HOME_ID', `${at('exe')}/$HOME_ID`);
  fs.writeFileSync(at('state/home.sh'), script);
  const has = (name) => fs.existsSync(at(name));
  return {
    at,
    has,
    write: (name, text = '') => fs.writeFileSync(at(name), text),
    age: (name, seconds) => fs.utimesSync(at(name), seconds, seconds),
    run: (command) =>
      spawnSync('sh', [at('state/home.sh'), command], {
        encoding: 'utf8',
        env: { ...process.env, PATH: `${at('bin')}:${process.env.PATH}` },
      }).status,
    mounted: () => fs.readFileSync(at('exe/com.webos.app.home'), 'utf8') === 'luma',
    log: () => (has('state/boot.log') ? fs.readFileSync(at('state/boot.log'), 'utf8') : ''),
  };
}
const until = async (done) => {
  for (let i = 0; i < 200 && !done(); i++) await new Promise((resolve) => setTimeout(resolve, 30));
  assert.ok(done());
};

test('a normal cold boot mounts Luma and clears the attempt once it stays up', async (t) => {
  const box = tv(t);
  assert.equal(box.run('early'), 0);
  assert.ok(box.mounted());
  await until(() => !box.has('state/boot-tries'));
});

test('the flag a normal start sets for itself does not count as failsafe', (t) => {
  const box = tv(t);
  box.write('tmp/webosbrew_startup');
  box.write('prefs/webosbrew_failsafe');
  box.age('tmp/webosbrew_startup', 1000);
  box.age('prefs/webosbrew_failsafe', 1001);
  assert.equal(box.run('early'), 0);
  assert.ok(box.mounted());
});

for (const [name, started] of [['before', false], ['after', true]]) {
  test(`failsafe keeps LG Home when Luma asks ${name} the Homebrew startup script`, (t) => {
    const box = tv(t);
    box.write('prefs/webosbrew_failsafe');
    box.age('prefs/webosbrew_failsafe', 1000);
    if (started) {
      box.write('tmp/webosbrew_startup');
      box.age('tmp/webosbrew_startup', 1001);
    }
    assert.equal(box.run('early'), 1);
    // Homebrew Channel clears the flag while the TV runs; the decision stays for this boot.
    fs.rmSync(box.at('prefs/webosbrew_failsafe'));
    assert.equal(box.run('early'), 1);
    assert.equal(box.run('boot'), 0);
    assert.ok(!box.mounted());
    assert.match(box.log(), /LG Home for this boot, failsafe mode/);
  });
}

test('after two boots that ended early the third shows LG Home, the fourth tries again', async (t) => {
  const box = tv(t);
  box.write('state/boot-tries', '2\n');
  assert.equal(box.run('early'), 1);
  assert.ok(!box.mounted());
  await until(() => /LG Home shown/.test(box.log()));
  fs.rmSync(box.at('tmp/luma-home-skip'));
  assert.equal(box.run('early'), 0);
  assert.ok(box.mounted());
});

for (const [name, options] of [['crashes', { alive: false }], ['never draws', { draws: false }]]) {
  test(`when Luma ${name}, the same boot returns to LG Home`, async (t) => {
    const box = tv(t, options);
    box.write('messages');
    assert.equal(box.run('early'), 0);
    await until(() => /back to LG Home[^]*LG Home shown/.test(box.log()));
    assert.ok(!box.mounted());
    assert.match(fs.readFileSync(box.at('launched'), 'utf8'), /com\.webos\.app\.home/);
    assert.equal(box.run('boot'), 0);
    assert.equal(box.run('early'), 1);
    assert.ok(!box.mounted());
  });
}

test('LG Home opens when the Luma app was removed', async (t) => {
  const box = tv(t);
  fs.rmSync(box.at('app'), { recursive: true });
  assert.equal(box.run('early'), 1);
  await until(() => /Luma is not installed[^]*LG Home shown/.test(box.log()));
  assert.match(fs.readFileSync(box.at('launched'), 'utf8'), /com\.webos\.app\.home/);
});

test('failsafe opens LG Home itself and stops once it is on screen', async (t) => {
  const box = tv(t);
  box.write('prefs/webosbrew_failsafe');
  box.write('bin/luna-send', `#!/bin/sh\necho call "$@" >>${box.at('launched')}\n[ $(wc -l <${box.at('launched')}) -lt 2 ] || echo NL_HOME_SHOWN >>${box.at('messages')}\n`);
  assert.equal(box.run('early'), 1);
  await until(() => /LG Home shown: yes after 2 launches/.test(box.log()));
  assert.match(fs.readFileSync(box.at('launched'), 'utf8'), /"id":"com\.webos\.app\.home"/);
});

test('the start app opens after a normal boot and never in failsafe mode', async (t) => {
  const box = tv(t);
  box.write('state/start-app', 'com.webos.app.hdmi1\n');
  assert.equal(box.run('early'), 0);
  await until(() => box.has('launched'));
  const safe = tv(t);
  safe.write('state/start-app', 'com.webos.app.hdmi1\n');
  safe.write('prefs/webosbrew_failsafe');
  assert.equal(safe.run('early'), 1);
  await new Promise((resolve) => setTimeout(resolve, 200));
  assert.ok(!fs.readFileSync(safe.at('launched'), 'utf8').includes('hdmi1'));
});
