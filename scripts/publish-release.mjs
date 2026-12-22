import {readFileSync,writeFileSync,existsSync,copyFileSync} from 'node:fs';
import {createHash} from 'node:crypto';
import {execFileSync} from 'node:child_process';
import {pathToFileURL} from 'node:url';
// Installed versions up to 0.2.50 accept only installers under the name the repository had
// before it was renamed, and GitHub redirects it. Keep publishing that name, or those
// versions reject the update.
const UPDATE_REPOS={'SikJa/Whisperra':'SikJa/Whispera'};
export function manifest(version,repo,signature,notes){
  if(!/^\d+\.\d+\.\d+$/.test(version)||!/^[-\w]+\/[-\w]+$/.test(repo)||!signature.trim())throw Error('Datos de actualización incompletos');
  return {version,notes,pub_date:new Date().toISOString(),platforms:{'windows-x86_64':{signature:signature.trim(),url:`https://github.com/${UPDATE_REPOS[repo]??repo}/releases/download/v${version}/Whispera_${version}_x64-setup.exe`}}};
}
export function updateMessage(text){
  const value=text.trim();
  if(!value||value.length>280||value.split(/\r?\n/).length>4)throw Error('Redactá un mensaje de actualización de hasta 280 caracteres y 4 líneas');
  return value;
}
export function publish(){
  const gh=process.env.WHISPERA_GH||'gh';
  const info=JSON.parse(readFileSync('.local/release.json','utf8'));
  const {version,sha,repo}=info,tag=`v${version}`;
  const target=process.env.CARGO_TARGET_DIR||'apps/desktop/src-tauri/target';
  const dir=target.replaceAll('\\','/').replace(/\/$/,'')+'/release/bundle/nsis';
  const name=`Whispera_${version}_x64-setup.exe`,exe=`${dir}/${name}`,sig=exe+'.sig';
  if(!existsSync(exe)||!existsSync(sig))throw Error('Falta el instalador firmado');
  const notes=readFileSync('.local/release-notes.md','utf8');
  // The user-approved in-app message is independent of the full GitHub changelog.
  const message=updateMessage(readFileSync('.local/update-message.txt','utf8'));
  const latest=`${dir}/latest.json`,checksum=exe+'.sha256';
  writeFileSync(latest,JSON.stringify(manifest(version,repo,readFileSync(sig,'utf8'),message),null,2)+'\n');
  const hash=createHash('sha256').update(readFileSync(exe)).digest('hex');
  writeFileSync(checksum,`${hash}  ${name}\n`);
  // Keep a stable, direct download URL for the README across release versions.
  const directName='Whispera-setup.exe',direct=`${dir}/${directName}`;
  copyFileSync(exe,direct);
  copyFileSync(sig,direct+'.sig');
  writeFileSync(direct+'.sha256',`${hash}  ${directName}\n`);
  const files=[exe,sig,checksum,latest,direct,direct+'.sig',direct+'.sha256'];
  const findRelease=()=>{
    // The by-tag API returns 404 for a draft whose Git tag is not created yet.
    const value=execFileSync(gh,['api',`repos/${repo}/releases`,'--paginate','--jq',`.[] | select(.tag_name == "${tag}") | @json`],{encoding:'utf8'}).trim();
    return value?JSON.parse(value.split('\n')[0]):undefined;
  };
  let release=findRelease();
  if(release&&!release.draft)throw Error('Esta versión ya está publicada; no se reemplaza un instalador anunciado');
  if(!release)execFileSync(gh,['release','create',tag,'--repo',repo,'--target',sha,'--draft','--title',`Whispera ${version} - Windows`,'--notes-file','.local/release-notes.md'],{stdio:'inherit'});
  const pending=files.filter(file=>{
    const asset=release?.assets.find(a=>a.name===file.split('/').at(-1));
    return !asset||asset.digest!=='sha256:'+createHash('sha256').update(readFileSync(file)).digest('hex');
  });
  if(pending.length)execFileSync(gh,['release','upload',tag,...pending,'--repo',repo,'--clobber'],{stdio:'inherit'});
  release=findRelease();
  for(const file of files){
    const asset=release.assets.find(a=>a.name===file.split('/').at(-1));
    const data=readFileSync(file),digest='sha256:'+createHash('sha256').update(data).digest('hex');
    if(!asset||asset.state!=='uploaded'||asset.size!==data.length||asset.digest!==digest)throw Error('GitHub no confirmó el archivo completo: '+file);
  }
  execFileSync(gh,['release','edit',tag,'--repo',repo,'--draft=false','--latest'],{stdio:'inherit'});
  console.log(`Publicada y verificable desde Whispera: https://github.com/${repo}/releases/tag/${tag}`);
}
if(process.argv[1]&&import.meta.url===pathToFileURL(process.argv[1]).href)publish();
