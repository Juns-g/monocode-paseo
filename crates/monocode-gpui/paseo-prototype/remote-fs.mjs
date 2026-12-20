import {normalizePosixPath} from './worktrees.mjs';

const MAX_TEXT_BYTES=1024*1024;
const MAX_BINARY_BYTES=10*1024*1024;
const MAX_STAT_FILES=64;
const MAX_PROJECT_FILES=1500;
const MAX_PROJECT_DIRS=200;
const MAX_PROJECT_DEPTH=6;
const PROJECT_FILES_CONCURRENCY=6;
const PROJECT_FILES_TTL_MS=15_000;
const COMMITS_TTL_MS=5_000;
const FILE_CACHE_MAX_ENTRIES=24;
const FILE_CACHE_MAX_BYTES=8*1024*1024;
const FILE_CACHE_MAX_ENTRY_BYTES=2*1024*1024;
const READONLY_ERROR='远程宿主机暂不支持写入或修改本地文件与 Git，请在 Paseo 完成。';
const UNSUPPORTED_ERROR='远程宿主机暂不支持该操作，请在 Paseo 查看。';

const SKIP_INDEX_DIRS=new Set([
  '.git',
  'node_modules',
  'target',
  'dist',
  'build',
  '.next',
  '.nuxt',
  '.turbo',
  '.cache',
  '.venv',
  'venv',
  '__pycache__',
  'vendor',
  '.idea',
  '.vscode',
  '.gradle',
  'Pods',
  'DerivedData',
  '.svelte-kit',
  '.output',
  'coverage',
]);

const hostCaches=new WeakMap();
function cacheFor(host){
  let state=hostCaches.get(host);
  if(!state){
    state={files:new Map(),fileBytes:0,index:new Map(),commits:new Map()};
    hostCaches.set(host,state);
  }
  return state;
}

const READONLY_WORKSPACE_COMMANDS=new Set([
  'list_dir',
  'list_project_files',
  'read_text_file',
  'read_binary_file',
  'read_file_preview',
  'stat_files',
  'git_diff_index',
  'git_diff_files',
  'git_diff_stats',
  'git_file_diff',
  'git_branches',
  'git_history',
  'git_commit_files',
  'git_commit_file_diff',
  'git_head_message',
  'git_worktrees',
  'git_pr_status',
]);

const WRITE_WORKSPACE_COMMANDS=new Set([
  'write_text_file',
  'create_path',
  'rename_path',
  'delete_path',
  'copy_path',
  'move_path',
  'git_stage_contents',
  'git_stage_file',
  'git_unstage_file',
  'git_discard_file',
  'git_discard_all',
  'git_stage_all',
  'git_unstage_all',
  'git_commit',
  'git_push',
  'git_pull',
  'git_sync',
  'git_pr_create',
  'git_checkout',
  'git_create_branch',
  'git_stash',
]);

export function remoteFsCapabilities(client){
  const caps=[];
  const add=cap=>{if(!caps.includes(cap))caps.push(cap);};
  const hasRead=typeof client?.readFile==='function';
  const hasList=typeof client?.listDirectory==='function';
  const hasDiff=typeof client?.getCheckoutDiff==='function';
  const hasStatus=typeof client?.getCheckoutStatus==='function';
  const hasWorktrees=typeof client?.listCheckoutWorktrees==='function';
  const hasCommits=typeof client?.listCheckoutCommits==='function';
  if(hasRead)add('files.read');
  if(hasList){
    add('files.list');
    add('files.index');
  }
  if(hasDiff){
    add('diff');
    add('git.index');
    add('git.fileDiff');
  }
  if(hasStatus)add('git.branches');
  if(hasWorktrees)add('git.worktrees');
  if(hasRead||hasList||hasDiff||hasStatus||hasWorktrees||hasCommits)add('workspace.run');
  return caps;
}

function assertPosixPath(raw,label='path'){
  if(typeof raw!=='string'||!raw.trim()||raw.includes('\0')||raw.length>4096)
    throw Error(`Invalid ${label}`);
  let trimmed=raw.trim();
  if(trimmed==='/~'||trimmed.startsWith('/~/'))trimmed=trimmed.slice(1);
  if(trimmed==='~'||trimmed.startsWith('~/')){
    const parts=[];
    for(const seg of trimmed.slice(1).split('/')){
      if(!seg||seg==='.')continue;
      if(seg==='..'){
        if(!parts.length)throw Error(`Invalid remote ${label}`);
        parts.pop();
      }else parts.push(seg);
    }
    return parts.length?`~/${parts.join('/')}`:'~';
  }
  const normalized=normalizePosixPath(trimmed);
  if(!normalized.startsWith('/'))throw Error(`Invalid remote ${label}`);
  return normalized;
}

function posixDirname(p){
  const clean=assertPosixPath(p);
  if(clean==='/'||clean==='~')return clean;
  const idx=clean.lastIndexOf('/');
  if(clean.startsWith('~/'))return idx<=1?'~':clean.slice(0,idx);
  return idx<=0?'/':clean.slice(0,idx);
}

function posixBasename(p){
  const clean=assertPosixPath(p);
  if(clean==='/'||clean==='~')return '';
  const idx=clean.lastIndexOf('/');
  return idx<0?clean:clean.slice(idx+1);
}

function joinPosix(base,name){
  const cleanName=String(name||'').replace(/^\/+/,'');
  if(!cleanName)return base;
  return base==='/'?`/${cleanName}`:`${base.replace(/\/+$/,'')}/${cleanName}`;
}

function knownHostRoots(host){
  const roots=new Set();
  for(const p of host?.projects?.values?.()??[]){
    if(typeof p?.cwd==='string'&&p.cwd.startsWith('/'))roots.add(normalizePosixPath(p.cwd));
  }
  for(const e of host?.entries?.values?.()??[]){
    const cwd=e?.agent?.cwd??e?.project?.checkout?.cwd;
    if(typeof cwd==='string'&&cwd.startsWith('/'))roots.add(normalizePosixPath(cwd));
  }
  return [...roots].sort((a,b)=>b.length-a.length);
}

export function resolveRemoteFileTarget(rawPath,roots=[],isDirectory=false){
  const clean=assertPosixPath(rawPath);
  if(clean==='~')return {cwd:'~',relative:'.'};
  if(clean.startsWith('~/'))return {cwd:'~',relative:clean.slice(2)};
  for(const root of roots){
    if(clean===root)return {cwd:root,relative:'.'};
    const prefix=root==='/'?'/':`${root}/`;
    if(clean.startsWith(prefix))return {cwd:root,relative:clean.slice(prefix.length)};
  }
  if(isDirectory)return {cwd:clean,relative:'.'};
  const dir=posixDirname(clean);
  const name=posixBasename(clean);
  return name?{cwd:dir,relative:name}:{cwd:'/',relative:'.'};
}

function normalizeRelativeInput(root,input){
  if(typeof input!=='string'||input.includes('\0'))throw Error('Invalid workspace path');
  const trimmed=input.trim();
  if(!trimmed||trimmed==='.')return '.';
  if(trimmed.startsWith('/')){
    const clean=normalizePosixPath(trimmed);
    if(clean===root)return '.';
    const prefix=root==='/'?'/':`${root}/`;
    if(!clean.startsWith(prefix))throw Error('Path is outside the workspace');
    return clean.slice(prefix.length);
  }
  const parts=[];
  for(const seg of trimmed.replace(/\\/g,'/').split('/')){
    if(!seg||seg==='.')continue;
    if(seg==='..'){
      if(!parts.length)throw Error('Path is outside the workspace');
      parts.pop();
    }else parts.push(seg);
  }
  return parts.length?parts.join('/'):'.';
}

function parseBytes(file){
  const raw=file?.bytes;
  if(raw instanceof Uint8Array)return Buffer.from(raw.buffer,raw.byteOffset,raw.byteLength);
  if(Array.isArray(raw))return Buffer.from(raw);
  throw Error('Remote file bytes unavailable');
}

function rememberFileCache(state,key,revision,bytes){
  if(!revision||bytes.byteLength>FILE_CACHE_MAX_ENTRY_BYTES)return;
  const existing=state.files.get(key);
  if(existing){
    state.fileBytes-=existing.bytes.byteLength;
    state.files.delete(key);
  }
  state.files.set(key,{revision,bytes});
  state.fileBytes+=bytes.byteLength;
  while(state.files.size>FILE_CACHE_MAX_ENTRIES||state.fileBytes>FILE_CACHE_MAX_BYTES){
    const oldest=state.files.keys().next().value;
    if(oldest===undefined)break;
    const removed=state.files.get(oldest);
    state.files.delete(oldest);
    if(removed)state.fileBytes-=removed.bytes.byteLength;
  }
}

async function readRemoteBytes(host,rawPath,maxBytes,roots){
  if(typeof host.client.readFile!=='function'&&typeof host.client.readFileConditional!=='function')
    throw Error(UNSUPPORTED_ERROR);
  const {cwd,relative}=resolveRemoteFileTarget(rawPath,roots,false);
  if(relative==='.')throw Error('Not a file');
  const state=cacheFor(host);
  const cacheKey=`${cwd}\0${relative}\0${maxBytes}`;
  if(typeof host.client.readFileConditional==='function'){
    const cached=state.files.get(cacheKey);
    const res=await host.client.readFileConditional(cwd,relative,{
      maxBytes,
      ...(cached?{ifRevision:cached.revision}:{}),
    });
    host.identity();
    if(res?.status==='not_modified'&&cached){
      // Touch LRU position.
      state.files.delete(cacheKey);
      state.files.set(cacheKey,cached);
      return cached.bytes;
    }
    if(res?.status!=='modified')throw Error('File unavailable.');
    const bytes=parseBytes(res);
    if(bytes.byteLength>maxBytes)
      throw Error(`File is too large (maximum ${Math.round(maxBytes/1024/1024)} MB).`);
    rememberFileCache(state,cacheKey,typeof res.revision==='string'?res.revision:null,bytes);
    return bytes;
  }
  const file=await host.client.readFile(cwd,relative,undefined,maxBytes);
  host.identity();
  const bytes=parseBytes(file);
  if(bytes.byteLength>maxBytes)
    throw Error(`File is too large (maximum ${Math.round(maxBytes/1024/1024)} MB).`);
  return bytes;
}

async function readRemoteText(host,rawPath,roots){
  const bytes=await readRemoteBytes(host,rawPath,MAX_TEXT_BYTES,roots);
  if(bytes.includes(0))throw Error('Binary files cannot be previewed.');
  try{
    return new TextDecoder('utf-8',{fatal:true}).decode(bytes);
  }catch{
    throw Error('File is not valid UTF-8.');
  }
}

async function listRemoteDir(host,rawPath,roots){
  if(typeof host.client.listDirectory!=='function')throw Error(UNSUPPORTED_ERROR);
  const dirPath=assertPosixPath(rawPath);
  const {cwd,relative}=resolveRemoteFileTarget(dirPath,roots,true);
  const payload=await host.client.listDirectory(cwd,relative);
  host.identity();
  const entries=(Array.isArray(payload?.entries)?payload.entries:[])
    .filter(e=>e&&e.name&&e.name!=='.DS_Store')
    .map(e=>({
      name:String(e.name),
      path:joinPosix(dirPath,e.name),
      isDir:e.kind==='directory',
      ignored:e.name==='.git',
    }));
  entries.sort((a,b)=>
    Number(b.isDir)-Number(a.isDir)||
    a.name.localeCompare(b.name,undefined,{numeric:true,sensitivity:'base'})
  );
  return entries;
}

async function listRemoteProjectFiles(host,rawCwd){
  if(typeof host.client.listDirectory!=='function')throw Error(UNSUPPORTED_ERROR);
  const cwd=assertPosixPath(rawCwd,'cwd');
  const state=cacheFor(host);
  const cached=state.index.get(cwd);
  const now=Date.now();
  if(cached&&now-cached.at<PROJECT_FILES_TTL_MS)return cached.files;
  const queue=[{rel:'.',depth:0}];
  const files=[];
  let dirsVisited=0;
  let rootFailed=null;
  const worker=async()=>{
    while(queue.length&&dirsVisited<MAX_PROJECT_DIRS&&files.length<MAX_PROJECT_FILES){
      const item=queue.shift();
      if(!item)break;
      dirsVisited++;
      let payload;
      try{
        payload=await host.client.listDirectory(cwd,item.rel);
      }catch(error){
        if(item.rel==='.')rootFailed=error;
        continue;
      }
      for(const entry of Array.isArray(payload?.entries)?payload.entries:[]){
        if(!entry?.name||entry.name==='.DS_Store')continue;
        const name=String(entry.name);
        const rel=item.rel==='.'?name:`${item.rel}/${name}`;
        if(entry.kind==='directory'){
          if(!SKIP_INDEX_DIRS.has(name)&&item.depth<MAX_PROJECT_DEPTH&&dirsVisited+queue.length<MAX_PROJECT_DIRS){
            queue.push({rel,depth:item.depth+1});
          }
        }else if(entry.kind==='file'&&files.length<MAX_PROJECT_FILES){
          files.push({
            name,
            path:joinPosix(cwd,rel),
            relative:rel,
          });
        }
      }
    }
  };
  await Promise.all(Array.from({length:PROJECT_FILES_CONCURRENCY},()=>worker()));
  host.identity();
  if(rootFailed)throw rootFailed;
  files.sort((a,b)=>a.relative.localeCompare(b.relative,undefined,{numeric:true,sensitivity:'base'}));
  state.index.set(cwd,{at:Date.now(),files});
  return files;
}

async function statRemoteFiles(host,paths){
  if(!Array.isArray(paths)||paths.length>MAX_STAT_FILES)throw Error('Too many paths');
  if(typeof host.client.listDirectory!=='function')throw Error(UNSUPPORTED_ERROR);
  const cleanPaths=paths.map(p=>assertPosixPath(p));
  const byDir=new Map();
  for(const p of cleanPaths){
    const dir=posixDirname(p);
    if(!byDir.has(dir))byDir.set(dir,[]);
    byDir.get(dir).push(p);
  }
  const listings=new Map();
  await Promise.all([...byDir.keys()].map(async dir=>{
    try{
      const payload=await host.client.listDirectory(dir,'.');
      const map=new Map();
      for(const entry of payload?.entries??[]){
        if(entry?.name)map.set(entry.name,entry);
      }
      listings.set(dir,{ok:true,map});
    }catch{
      listings.set(dir,{ok:false,map:new Map()});
    }
  }));
  host.identity();
  return cleanPaths.map(p=>{
    const dir=posixDirname(p),name=posixBasename(p);
    const listing=listings.get(dir);
    if(!listing?.ok)return {path:p,mtimeMs:null};
    const entry=listing.map.get(name);
    if(!entry)return {path:p,mtimeMs:null,missing:true};
    if(entry.kind!=='file')return {path:p,mtimeMs:null};
    const parsed=Date.parse(entry.modifiedAt);
    return {
      path:p,
      mtimeMs:Number.isFinite(parsed)?parsed:null,
      ...(Number.isFinite(entry.size)?{size:entry.size}:{}),
    };
  });
}

function diffFileStatus(file){
  if(file.isNew)return 'added';
  if(file.isDeleted)return 'deleted';
  return 'modified';
}

function checkCheckoutDiffError(diff){
  if(diff?.error?.message)throw Error(diff.error.message);
  if(typeof diff?.error==='string'&&diff.error)throw Error(diff.error);
}

async function readRemoteDiffIndex(host,rawCwd,includeBranch){
  if(typeof host.client.getCheckoutDiff!=='function')throw Error(UNSUPPORTED_ERROR);
  const cwd=assertPosixPath(rawCwd,'cwd');
  const [diff,status]=await Promise.all([
    host.client.getCheckoutDiff(cwd,{mode:'uncommitted'}),
    includeBranch&&typeof host.client.getCheckoutStatus==='function'
      ?host.client.getCheckoutStatus(cwd).catch(()=>null)
      :Promise.resolve(null),
  ]);
  host.identity();
  checkCheckoutDiffError(diff);
  const files=(Array.isArray(diff?.files)?diff.files:[]).map(f=>({
    path:String(f.path),
    relative:String(f.path),
    status:diffFileStatus(f),
    additions:Number(f.additions)||0,
    deletions:Number(f.deletions)||0,
    staged:false,
    unstaged:true,
  }));
  const additions=files.reduce((sum,f)=>sum+f.additions,0);
  const deletions=files.reduce((sum,f)=>sum+f.deletions,0);
  const isGit=status?.isGit===true;
  return {
    branch:isGit?(status.currentBranch??null):null,
    head:null,
    files,
    additions,
    deletions,
    remote:isGit&&status.hasRemote?'origin':null,
    upstream:null,
    defaultBranch:isGit?(status.baseRef??null):null,
    ahead:isGit?(status.aheadOfOrigin??status.aheadBehind?.ahead??0):0,
    behind:isGit?(status.behindOfOrigin??status.aheadBehind?.behind??0):0,
    aheadOfDefault:isGit?(status.aheadBehind?.ahead??0):0,
    headPushed:false,
  };
}

function reconstructOriginalFromCurrent(currentText,hunks){
  const hadTrailingNl=currentText.endsWith('\n');
  const currentLines=currentText===''
    ?[]
    :(hadTrailingNl?currentText.slice(0,-1):currentText).split('\n');
  const originalLines=[];
  let cursor=0;
  for(const hunk of hunks??[]){
    const newStart=Math.max(0,(Number(hunk.newStart)||1)-1);
    const target=hunk.newCount===0?Math.min(currentLines.length,Number(hunk.newStart)||0):newStart;
    if(target<cursor||target>currentLines.length)return null;
    while(cursor<target)originalLines.push(currentLines[cursor++]);
    for(const line of hunk.lines??[]){
      if(line.type==='header')continue;
      if(line.type==='context'){
        if(cursor>=currentLines.length||currentLines[cursor]!==line.content)return null;
        originalLines.push(line.content);
        cursor++;
      }else if(line.type==='add'){
        if(cursor>=currentLines.length||currentLines[cursor]!==line.content)return null;
        cursor++;
      }else if(line.type==='remove'){
        originalLines.push(line.content);
      }
    }
  }
  while(cursor<currentLines.length)originalLines.push(currentLines[cursor++]);
  if(!originalLines.length)return '';
  return originalLines.join('\n')+(hadTrailingNl?'\n':'');
}

function hunksOnlyTexts(hunks){
  const orig=[],curr=[];
  for(const hunk of hunks??[]){
    for(const line of hunk.lines??[]){
      if(line.type==='header')continue;
      if(line.type==='context'){orig.push(line.content);curr.push(line.content);}
      else if(line.type==='remove'){orig.push(line.content);}
      else if(line.type==='add'){curr.push(line.content);}
    }
  }
  return {
    original:orig.length?orig.join('\n')+'\n':'',
    current:curr.length?curr.join('\n')+'\n':'',
  };
}

async function readRemoteFileDiff(host,rawCwd,relative){
  if(typeof host.client.getCheckoutDiff!=='function')throw Error(UNSUPPORTED_ERROR);
  const cwd=assertPosixPath(rawCwd,'cwd');
  const rel=normalizeRelativeInput(cwd,relative);
  if(rel==='.')throw Error('Invalid workspace path');
  const diff=await host.client.getCheckoutDiff(cwd,{mode:'uncommitted'});
  host.identity();
  checkCheckoutDiffError(diff);
  const file=(diff?.files??[]).find(f=>f.path===rel);
  if(!file)throw Error('File has no uncommitted changes');
  const status=diffFileStatus(file);
  if(file.status==='binary'||file.status==='too_large'){
    return {
      path:rel,
      relative:rel,
      status,
      original:'',
      current:'',
      binary:file.status==='binary',
      tooLarge:file.status==='too_large',
    };
  }
  let fullCurrent=null;
  if(!file.isDeleted&&typeof host.client.readFile==='function'){
    try{
      const bytes=parseBytes(await host.client.readFile(cwd,rel,undefined,MAX_TEXT_BYTES));
      if(!bytes.includes(0))fullCurrent=new TextDecoder('utf-8',{fatal:true}).decode(bytes);
    }catch{
      fullCurrent=null;
    }
  }
  if(file.isDeleted){
    const {original}=hunksOnlyTexts(file.hunks);
    return {path:rel,relative:rel,status,original,current:'',binary:false,tooLarge:false};
  }
  if(file.isNew){
    const current=fullCurrent??hunksOnlyTexts(file.hunks).current;
    return {path:rel,relative:rel,status,original:'',current,binary:false,tooLarge:false};
  }
  if(fullCurrent!=null){
    const original=reconstructOriginalFromCurrent(fullCurrent,file.hunks);
    if(original!=null){
      return {path:rel,relative:rel,status,original,current:fullCurrent,binary:false,tooLarge:false};
    }
  }
  const fallback=hunksOnlyTexts(file.hunks);
  return {path:rel,relative:rel,status,original:fallback.original,current:fallback.current,binary:false,tooLarge:false};
}

async function readRemoteBranches(host,rawCwd){
  if(typeof host.client.getCheckoutStatus!=='function')throw Error(UNSUPPORTED_ERROR);
  const cwd=assertPosixPath(rawCwd,'cwd');
  const [status,suggestions]=await Promise.all([
    host.client.getCheckoutStatus(cwd),
    typeof host.client.getBranchSuggestions==='function'
      ?host.client.getBranchSuggestions({cwd,limit:200}).catch(()=>null)
      :Promise.resolve(null),
  ]);
  host.identity();
  const current=status?.isGit===true?(status.currentBranch??null):null;
  const localSet=new Set();
  if(current)localSet.add(current);
  const remotes=[];
  const seenRemote=new Set();
  if(Array.isArray(suggestions?.branchDetails)&&suggestions.branchDetails.length){
    for(const detail of suggestions.branchDetails){
      if(!detail?.name)continue;
      const name=String(detail.name);
      if(detail.hasLocal!==false)localSet.add(name);
      else if(detail.hasRemote&&!seenRemote.has(name)){
        seenRemote.add(name);
        remotes.push({name,remote:'origin'});
      }
    }
  }else if(Array.isArray(suggestions?.branches)){
    for(const name of suggestions.branches){
      if(typeof name==='string'&&name)localSet.add(name);
    }
  }
  return {
    current,
    branches:[...localSet],
    remotes,
  };
}

async function readRemoteCommits(host,cwd){
  if(typeof host.client.listCheckoutCommits!=='function')throw Error(UNSUPPORTED_ERROR);
  const state=cacheFor(host);
  const cached=state.commits.get(cwd);
  if(cached&&Date.now()-cached.at<COMMITS_TTL_MS)return cached.commits;
  const res=await host.client.listCheckoutCommits(cwd);
  host.identity();
  const commits=Array.isArray(res?.commits)?res.commits:[];
  state.commits.set(cwd,{at:Date.now(),commits});
  return commits;
}

async function readRemoteHistory(host,rawCwd,limit){
  const cwd=assertPosixPath(rawCwd,'cwd');
  const commits=await readRemoteCommits(host,cwd);
  const cap=Math.min(500,Math.max(1,Number(limit)||200));
  const mapped=commits.slice(0,cap).map((c,ix)=>{
    const parsed=Date.parse(c.authorDate);
    const sha=String(c.sha??'');
    return {
      sha,
      shortSha:String(c.shortSha||sha.slice(0,7)),
      parents:[],
      author:String(c.authorName??''),
      timestamp:Number.isFinite(parsed)?Math.floor(parsed/1000):0,
      subject:String(c.subject??''),
      refs:[],
      head:ix===0,
    };
  });
  return {
    head:mapped[0]?.sha??null,
    commits:mapped,
  };
}

async function readRemoteCommitFiles(host,rawCwd,sha){
  if(typeof sha!=='string'||!sha.trim()||sha.startsWith('-'))throw Error('Not a commit');
  const cwd=assertPosixPath(rawCwd,'cwd');
  const commits=await readRemoteCommits(host,cwd);
  const target=sha.trim();
  const commit=commits.find(c=>c?.sha===target||c?.shortSha===target||String(c?.sha||'').startsWith(target));
  if(!commit)throw Error('Commit not found');
  return (Array.isArray(commit.files)?commit.files:[]).map(f=>({
    path:String(f.path),
    relative:String(f.path),
    status:String(f.status||'modified'),
    additions:Number(f.additions)||0,
    deletions:Number(f.deletions)||0,
    staged:false,
    unstaged:false,
  }));
}

async function readRemoteCommitFileDiff(host,rawCwd,sha,relative){
  if(typeof host.client.getCommitFileDiff!=='function')throw Error(UNSUPPORTED_ERROR);
  if(typeof sha!=='string'||!sha.trim()||sha.startsWith('-'))throw Error('Not a commit');
  const cwd=assertPosixPath(rawCwd,'cwd');
  const rel=normalizeRelativeInput(cwd,relative);
  if(rel==='.')throw Error('Invalid workspace path');
  const res=await host.client.getCommitFileDiff(cwd,sha.trim(),rel);
  host.identity();
  const file=res?.file;
  if(!file){
    return {path:rel,relative:rel,status:'modified',original:'',current:'',binary:true,tooLarge:false};
  }
  const status=diffFileStatus(file);
  if(file.status==='binary'||file.status==='too_large'){
    return {
      path:rel,
      relative:rel,
      status,
      original:'',
      current:'',
      binary:file.status==='binary',
      tooLarge:file.status==='too_large',
    };
  }
  const {original,current}=hunksOnlyTexts(file.hunks);
  return {path:rel,relative:rel,status,original,current,binary:false,tooLarge:false};
}

async function readRemoteHeadMessage(host,rawCwd){
  const cwd=assertPosixPath(rawCwd,'cwd');
  const commits=await readRemoteCommits(host,cwd);
  if(!commits.length)throw Error('No commits yet');
  return String(commits[0].subject??'');
}

async function readRemoteWorktrees(host,rawCwd){
  if(typeof host.client.listCheckoutWorktrees!=='function')throw Error(UNSUPPORTED_ERROR);
  const cwd=assertPosixPath(rawCwd,'cwd');
  const list=await host.client.listCheckoutWorktrees(cwd);
  host.identity();
  const worktrees=(Array.isArray(list)?list:[]).map((w,ix)=>({
    path:assertPosixPath(String(w.path||cwd),'worktree'),
    branch:w.branchName??null,
    head:String(w.head??''),
    main:ix===0,
    missing:false,
  }));
  return {defaultRoot:cwd,worktrees};
}

async function readRemotePrStatus(host,rawCwd){
  if(typeof host.client.checkoutPrStatus!=='function')throw Error(UNSUPPORTED_ERROR);
  const cwd=assertPosixPath(rawCwd,'cwd');
  const payload=await host.client.checkoutPrStatus(cwd);
  host.identity();
  if(payload?.error)return null;
  const pr=payload?.status;
  if(!pr?.url)return null;
  return {
    number:Number(pr.number)||0,
    title:String(pr.title??''),
    url:String(pr.url),
    state:String(pr.state??''),
  };
}

function formatUnifiedDiff(diff){
  const chunks=[];
  for(const file of diff?.files??[]){
    const oldPath=file.isNew?'/dev/null':`a/${file.oldPath??file.path}`;
    const newPath=file.isDeleted?'/dev/null':`b/${file.path}`;
    chunks.push(`diff --git a/${file.path} b/${file.path}`);
    chunks.push(`--- ${oldPath}`);
    chunks.push(`+++ ${newPath}`);
    if(file.status==='binary'){chunks.push('Binary files differ');continue;}
    for(const hunk of file.hunks??[]){
      for(const line of hunk.lines??[]){
        if(line.type==='header')chunks.push(line.content);
        else if(line.type==='add')chunks.push(`+${line.content}`);
        else if(line.type==='remove')chunks.push(`-${line.content}`);
        else chunks.push(` ${line.content}`);
      }
    }
  }
  return chunks.length?chunks.join('\n')+'\n':'';
}

function resolveProjectRoot(host,params){
  if(params?.projectId!=null){
    const p=host.projects.get(params.projectId);
    if(!p)throw Error('Unknown Paseo project');
    return normalizePosixPath(typeof params.cwd==='string'&&params.cwd.trim()?params.cwd:p.cwd);
  }
  if(typeof params?.cwd==='string'&&params.cwd.trim())return assertPosixPath(params.cwd,'cwd');
  throw Error('Missing remote project cwd');
}

export async function runRemoteWorkspaceCommand(host,command,args={}){
  if(WRITE_WORKSPACE_COMMANDS.has(command))throw Error(READONLY_ERROR);
  if(!READONLY_WORKSPACE_COMMANDS.has(command))throw Error(UNSUPPORTED_ERROR);
  if(['read_binary_file','read_text_file','read_file_preview'].includes(command)&&typeof host.client.readFile!=='function'&&typeof host.client.readFileConditional!=='function')
    throw Error(UNSUPPORTED_ERROR);
  if(['list_dir','list_project_files','stat_files'].includes(command)&&typeof host.client.listDirectory!=='function')
    throw Error(UNSUPPORTED_ERROR);
  if(['git_diff_index','git_diff_files','git_diff_stats','git_file_diff'].includes(command)&&typeof host.client.getCheckoutDiff!=='function')
    throw Error(UNSUPPORTED_ERROR);
  if(command==='git_branches'&&typeof host.client.getCheckoutStatus!=='function')
    throw Error(UNSUPPORTED_ERROR);
  if(['git_history','git_commit_files','git_head_message'].includes(command)&&typeof host.client.listCheckoutCommits!=='function')
    throw Error(UNSUPPORTED_ERROR);
  if(command==='git_commit_file_diff'&&typeof host.client.getCommitFileDiff!=='function')
    throw Error(UNSUPPORTED_ERROR);
  if(command==='git_worktrees'&&typeof host.client.listCheckoutWorktrees!=='function')
    throw Error(UNSUPPORTED_ERROR);
  if(command==='git_pr_status'&&typeof host.client.checkoutPrStatus!=='function')
    throw Error(UNSUPPORTED_ERROR);
  const input=args&&typeof args==='object'&&!Array.isArray(args)?args:{};
  const roots=knownHostRoots(host);
  switch(command){
    case 'read_binary_file':
      return (await readRemoteBytes(host,input.path,MAX_BINARY_BYTES,roots)).toString('base64');
    case 'read_text_file':
      return readRemoteText(host,input.path,roots);
    case 'read_file_preview':{
      const text=await readRemoteText(host,input.path,roots);
      const limit=Math.min(12,Math.max(1,Number(input.maxLines)||6));
      const start=Math.max(1,Number(input.startLine)||1);
      return text.split(/\r?\n/).slice(start-1,start-1+limit).map(line=>line.length>200?`${line.slice(0,199)}…`:line);
    }
    case 'list_dir':
      return listRemoteDir(host,input.path,roots);
    case 'list_project_files':
      return listRemoteProjectFiles(host,input.cwd);
    case 'stat_files':
      return statRemoteFiles(host,input.paths);
    case 'git_diff_index':
      return readRemoteDiffIndex(host,input.cwd,true);
    case 'git_diff_files':
      return readRemoteDiffIndex(host,input.cwd,false);
    case 'git_diff_stats':{
      const idx=await readRemoteDiffIndex(host,input.cwd,false);
      return {files:idx.files.length,additions:idx.additions,deletions:idx.deletions};
    }
    case 'git_file_diff':
      return readRemoteFileDiff(host,input.cwd,input.relative);
    case 'git_branches':
      return readRemoteBranches(host,input.cwd);
    case 'git_history':
      return readRemoteHistory(host,input.cwd,input.limit);
    case 'git_commit_files':
      return readRemoteCommitFiles(host,input.cwd,input.sha);
    case 'git_commit_file_diff':
      return readRemoteCommitFileDiff(host,input.cwd,input.sha,input.relative);
    case 'git_head_message':
      return readRemoteHeadMessage(host,input.cwd);
    case 'git_worktrees':
      return readRemoteWorktrees(host,input.cwd);
    case 'git_pr_status':
      return readRemotePrStatus(host,input.cwd);
    default:
      throw Error(UNSUPPORTED_ERROR);
  }
}

export async function runRemoteHostMethod(host,method,params={}){
  if(method==='files.read'&&typeof host.client.readFile!=='function'&&typeof host.client.readFileConditional!=='function')
    throw Error(UNSUPPORTED_ERROR);
  if(['files.list','files.index'].includes(method)&&typeof host.client.listDirectory!=='function')
    throw Error(UNSUPPORTED_ERROR);
  if(['git.index','git.fileDiff','git.diff'].includes(method)&&typeof host.client.getCheckoutDiff!=='function')
    throw Error(UNSUPPORTED_ERROR);
  if(method==='git.branches'&&typeof host.client.getCheckoutStatus!=='function')
    throw Error(UNSUPPORTED_ERROR);
  if(method==='git.worktrees'&&typeof host.client.listCheckoutWorktrees!=='function')
    throw Error(UNSUPPORTED_ERROR);
  const root=resolveProjectRoot(host,params);
  switch(method){
    case 'files.read':{
      const rel=normalizeRelativeInput(root,params.path);
      if(rel==='.')throw Error('Path is not a file');
      return {result:await readRemoteText(host,joinPosix(root,rel),[root])};
    }
    case 'files.list':{
      const rel=normalizeRelativeInput(root,params.path??'.');
      const target=rel==='.'?root:joinPosix(root,rel);
      const entries=await listRemoteDir(host,target,[root]);
      return {result:entries.map(e=>({...e,path:e.path.slice(root==='/'?1:root.length+1)}))};
    }
    case 'files.index':{
      const files=await listRemoteProjectFiles(host,root);
      return {result:files.map(f=>f.relative)};
    }
    case 'git.index':
      return {result:await readRemoteDiffIndex(host,root,true)};
    case 'git.fileDiff':
      return {result:await readRemoteFileDiff(host,root,params.path)};
    case 'git.branches':
      return {result:await readRemoteBranches(host,root)};
    case 'git.worktrees':
      return {result:await readRemoteWorktrees(host,root)};
    case 'git.diff':{
      if(typeof host.client.getCheckoutDiff!=='function')throw Error(UNSUPPORTED_ERROR);
      const diff=await host.client.getCheckoutDiff(root,{mode:'uncommitted'});
      host.identity();
      checkCheckoutDiffError(diff);
      return {result:formatUnifiedDiff(diff)};
    }
    default:
      throw Error(UNSUPPORTED_ERROR);
  }
}
