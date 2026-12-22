import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {nextVersion,updateLockVersion,stableBase} from './release-version.mjs';
import {manifest,updateMessage} from './publish-release.mjs';
assert.equal(nextVersion('0.2.15',[]),'0.2.15');
assert.equal(nextVersion('0.2.15',['v0.2.14']),'0.2.15');
assert.equal(nextVersion('0.2.15',['v0.2.15','v0.2.16','v0.2.100-beta','invalid']),'0.2.17');
assert.equal(nextVersion('0.2.15',['v1.0.0']),'1.0.1');
assert.equal(nextVersion('1.0.0',['v0.99.99']),'1.0.0');
assert.throws(()=>nextVersion('bad',[]));
assert.equal(stableBase('0.3.0-beta.1',undefined),'0.3.0-beta.1');
assert.equal(stableBase('0.3.0-beta.1','0.2.28'),'0.2.28');
assert.equal(nextVersion(stableBase('0.3.0-beta.1','0.2.28'),['v0.2.27','v0.3.0-beta.1']),'0.2.28');
assert.equal(nextVersion(stableBase('0.3.0-beta.1','0.2.28'),['v0.2.28']),'0.2.29');
assert.throws(()=>stableBase('0.3.0-beta.1','0.3.0-beta.1'));
assert.throws(()=>stableBase('0.3.0-beta.1',''));
for(const newline of ['\n','\r\n']){
  const lock=`name = "whispera-desktop"${newline}version = "0.2.23"${newline}`;
  assert.equal(updateLockVersion(lock,'0.2.23'),lock,'Preparing the same version is idempotent');
  assert.equal(updateLockVersion(lock,'0.2.24'),lock.replace('0.2.23','0.2.24'));
}
assert.throws(()=>updateLockVersion('name = "other"','0.2.23'));
const m=manifest('0.2.15','kazu00001/Whispera-K','signature','Cambios');
assert.equal(m.platforms['windows-x86_64'].url,'https://github.com/kazu00001/Whispera-K/releases/download/v0.2.15/Whispera_0.2.15_x64-setup.exe');
assert.equal(m.platforms['windows-x86_64'].signature,'signature');
assert.throws(()=>manifest('0.2.15','kazu00001/Whispera-K','',''));
// Installed versions reject any other prefix, whatever name the repository has today.
const installedPrefix='https://github.com/SikJa/Whispera/releases/download/';
for(const repo of ['SikJa/Whispera','SikJa/Whisperra'])
  assert.equal(manifest('0.2.51',repo,'signature','').platforms['windows-x86_64'].url,`${installedPrefix}v0.2.51/Whispera_0.2.51_x64-setup.exe`);
assert.ok(readFileSync(new URL('../apps/desktop/src-tauri/src/updates.rs',import.meta.url),'utf8').includes(`"${installedPrefix}"`));
assert.equal(updateMessage(' Un mensaje breve. '),'Un mensaje breve.');
assert.throws(()=>updateMessage(''));
assert.throws(()=>updateMessage('x'.repeat(281)));
assert.throws(()=>updateMessage('uno\ndos\ntres\ncuatro\ncinco'));
console.log('PASS: release version increments and complete updater manifests. No publication performed.');
