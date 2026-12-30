// Paseo owns execution/history. This module translates the existing Host contract.
import {deriveAgentStateBucket} from 'paseo-source/packages/protocol/src/agent-state-bucket.ts';
import {createHash} from 'node:crypto';
import {readFileSync,writeFileSync,renameSync,mkdirSync,realpathSync,statSync} from 'node:fs';
import {join,isAbsolute,resolve,dirname,basename} from 'node:path';
import {Controller,STEER_ATTACHMENTS_ERROR,boundedEntries,isBusy,joinEntries} from './controller.mjs';
import {parseQuestionFormQuestions} from 'paseo-source/packages/app/src/components/question-form-card-core.ts';
import {fullAccessMode,nativeModel,nativeSettings,configuration} from './configuration.mjs';
import {SyncTransfers} from '../../../host/sync-transfer.ts';
import {PaseoUsageTracker} from './usage.mjs';
import {AttachmentStore} from './attachments.mjs';
import {PaseoBackgroundWork} from './background-work.mjs';
import {buildPaseoForkContext} from './fork.mjs';
import {normalizePosixPath,validateWorktreeSpec,listProjectWorktrees,verifyExistingWorktreeCwd} from './worktrees.mjs';
import {supportedRewindModes,extractUserMessageId,rewindPaseoAgent} from './rewind.mjs';
import {queryDescendants} from './descendants.mjs';
import {
  parseProviderSubagentId,
  formatProviderSubagentId,
  buildProviderSubagentSummary,
  providerSubagentSupportsList,
  providerSubagentSupportsTimeline,
  normalizeProviderSubagentRows,
} from './provider-subagents.mjs';
import {TimelineBreaker,isTimelineDisconnectError} from './timeline-breaker.mjs';
import {remoteFsCapabilities,runRemoteWorkspaceCommand,runRemoteHostMethod} from './remote-fs.mjs';

export const SERVER='fixture-server'; // Synthetic test identity; runtime learns and pins the handshake.
const WORKSPACE_CHOICE_LIMIT=20; // Menu shows recent workspaces; creation still validates the full list.
const CLEAR_ATTENTION_TIMEOUT_MS=5000; // The daemon can swallow a failed resume and never answer (its own wait is 60 s).
export const LOCAL_FS_CAPABILITIES=['files.read','files.list','files.index','files.search','files.searchContent','diff','git.branches','git.worktrees',
  'git.index','git.fileDiff','workspace.run'];
export const BASE_CAPABILITIES=['sessions','approvals','questions','paseo.preserve-prose','paseo.configure','paseo.steer','paseo.project-icons','paseo.workspaces','paseo.worktrees','paseo.history-pages','sessions.no-delete','sessions.list-revision',
  'attachments.upload','attachments.read','paseo.text-attachments','paseo.read-image','paseo.descendants','paseo.usage','paseo.rewind','paseo.nextInput'];
export const CAPABILITIES=[...BASE_CAPABILITIES,'paseo.hosts',...LOCAL_FS_CAPABILITIES];
const MAX_READ_IMAGE_BYTES=20*1024*1024;
const MAX_READ_IMAGE_CHUNK=3*1024*1024;
const IMAGE_CACHE_TTL_MS=60000;
const IMAGE_CACHE_MAX_ENTRIES=8;
const PROVIDER_CACHE_TTL_MS=5*60*1000;
const CATALOG_CACHE_TTL_MS=30*60*1000;
const FEATURE_ERROR_TTL_MS=5*60*1000;
const FEATURE_CONCURRENCY=2;
const COLD_PROVIDER_TIMEOUT_MS=8000;
// ACP listControls ignores model and spawns a fresh session probe (creating a blank DB on disk per call),
// while OMP listControls spawns an RPC subprocess per model. Avoid fanning out per-model probes during models.list.
const PROVIDER_LEVEL_FEATURE_PROVIDERS=new Set(['antigravity','agy','agy-polish']);
const SINGLE_PROBE_CATALOG_PROVIDERS=new Set(['omp']);
async function mapBoundedWithBudget(items,limit,deadlineMs,fn,fallback){
  const out=items.map((item,i)=>fallback(item,i));
  let next=0,stopped=false;
  const remaining=()=>deadlineMs-Date.now();
  const raceDeadline=promise=>{
    const left=remaining();
    if(left<=0){stopped=true;return Promise.resolve({timedOut:true});}
    let timer;
    const timeout=new Promise(resolve=>{timer=setTimeout(()=>{stopped=true;resolve({timedOut:true});},left);timer.unref?.();});
    return Promise.race([promise.then(value=>({timedOut:false,value})),timeout]).finally(()=>clearTimeout(timer));
  };
  const workers=Array.from({length:Math.min(limit,items.length)},async()=>{
    while(!stopped&&next<items.length){
      if(remaining()<=0){stopped=true;break;}
      const i=next++;
      const res=await raceDeadline(fn(items[i],i));
      if(res.timedOut)break;
      out[i]=res.value;
    }
  });
  await Promise.all(workers);
  return out;
}
// Remote timelines are payload-bound (~20 KB/s through the relay): first open is one small tail page, older rows come via
// sessions.historyBefore (40 per page), and a contiguous refresh pulls only rows after the last known seq.
const REMOTE_HISTORY_TAIL=40,REMOTE_HISTORY_BEFORE=40,REMOTE_HISTORY_AFTER=40;
// While the daemon link is down these answer from the last directory snapshot instead of failing (the GUI's startup
// and host switcher need them; the remote host UI must not be blocked by a stopped local daemon).
const OFFLINE_METHODS=new Set(['environment.describe','projects.list','sessions.list','projects.open','paseo.projectIcons','paseo.workspaces','paseo.hosts.list','paseo.hosts.connect']);
const SNAPSHOT_SAVE_MS=5*60*1000;
const DIRECTORY_TTL_MS=2500,REMOTE_DIRECTORY_TTL_MS=30000,DAY_MS=86400000;
// prototype.json `directoryRecentDays`: absent -> remote hosts 7 days, local host full scan; a positive number -> that window on every host;
// 0, negative or non-numeric -> full scan everywhere. A windowed directory lists only unarchived agents updated within the window.
export function directoryRecentDays(value,isRemoteHost){
  if(value===undefined||value===null)return isRemoteHost?7:0;
  return typeof value==='number'&&Number.isFinite(value)&&value>0?value:0;
}
function isAbsAnyPath(p){return p.startsWith('/')||/^[A-Za-z]:[\\/]/.test(p)||p.startsWith('\\\\');}
function trimSep(p){return p==='/'||/^[A-Za-z]:[\\/]?$/.test(p)?p.replace(/\\/g,'/'):p.replace(/[\\/]+$/,'');}
function normCmp(p){const n=trimSep(p.replace(/\\/g,'/'));return /^[A-Za-z]:\//.test(n)?n[0].toUpperCase()+n.slice(1):n;}
function pathWithin(candidate,root){
  const c=normCmp(candidate),r=normCmp(root);
  if(!c||!r)return false;
  if(r==='/')return c.startsWith('/');
  return c===r||c.startsWith(`${r}/`);
}
function fsRootFor(p){
  if(p.startsWith('/'))return '/';
  const drive=/^([A-Za-z]:)[\\/]/.exec(p);if(drive)return `${drive[1]}/`;
  const unc=/^(\\\\[^\\]+\\[^\\]+)/.exec(p);if(unc)return unc[1];
  return null;
}
export function resolveImageReadTarget(rawPath,workspaceRoot){
  const path=typeof rawPath==='string'?rawPath.trim():'';
  if(!path)throw Error('Missing image path');
  if(path==='~'||path.startsWith('~/')||path.startsWith('~\\'))return {cwd:'~',path};
  const root=typeof workspaceRoot==='string'?workspaceRoot.trim():'';
  if(!isAbsAnyPath(path)){
    if(!root||!isAbsAnyPath(root))throw Error('Relative image path requires workspace cwd');
    return {cwd:root,path};
  }
  if(root&&isAbsAnyPath(root)&&pathWithin(path,root))return {cwd:root,path};
  const fsRoot=fsRootFor(path);
  if(!fsRoot)throw Error('Unsupported image path');
  return {cwd:fsRoot,path};
}
const stamp=value=>{const n=typeof value==='number'?value:Date.parse(value);return Number.isFinite(n)?n:0;};
// Only the filesystem boundary canonicalizes paths; recorded Paseo identity stays intact.
function canonicalPath(path) {
  try{return realpathSync.native(path);}
  catch(error){
    if(['ENOENT','ENOTDIR'].includes(error.code))throw Object.assign(Error('目录或文件已不存在，请在 Paseo 中确认项目路径。'),{code:error.code});
    throw error;
  }
}
function navigationPath(path) {
  try{return realpathSync.native(path);}
  catch(error){if(['ENOENT','ENOTDIR'].includes(error.code))return path;throw error;}
}
function linkedRepositoryRoot(cwd) {
  try{
    // Only a linked worktree's .git is a file. A repository's own .git directory is never opened: one folder
    // whose opens stall would freeze every directory refresh.
    if(!statSync(join(cwd,'.git')).isFile())return null;
    const marker=readFileSync(join(cwd,'.git'),'utf8').trim().match(/^gitdir:\s*(.+)$/);
    if(!marker)return null;
    const git=resolve(cwd,marker[1]),common=resolve(git,readFileSync(join(git,'commondir'),'utf8').trim());
    return basename(common)==='.git'?navigationPath(dirname(common)):null;
  }catch(error){if(['ENOENT','ENOTDIR','EISDIR'].includes(error.code))return null;throw error;}
}
export function harness(provider='') {
  if(provider==='hermes'||provider.includes('-hermes-'))return 'hermes';
  return provider==='claude-code'?'claude':provider;
}
// Paseo reports side-question support only while an agent's runtime is loaded, so a top-level Claude or Codex agent
// is offered even when dormant (collected after an idle hour, or not reloaded since a daemon restart); asking loads
// it first. The daemon refuses side questions on sub-agents, so /btw explains that before asking.
function sideQuestionsOffered(agent){
  if(agent.archivedAt||agent.labels?.['paseo.parent-agent-id'])return false;
  return agent.capabilities?.supportsSideQuestions===true||['claude','codex'].includes(harness(agent.provider));
}
const mode=agent=>['dont_ask','bypassPermissions','full-access','full'].includes(agent.currentModeId)?'full-access':'supervised';
const UUID_TITLE_RE=/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
function readableAgentTitle(a) {
  const raw=typeof a?.title==='string'?a.title.trim():'';
  if(raw && !UUID_TITLE_RE.test(raw))return raw;
  for(const candidate of [a?.runtimeInfo?.extra?.title,a?.persistence?.metadata?.title]){
    const text=typeof candidate==='string'?candidate.trim():'';
    if(text && !UUID_TITLE_RE.test(text))return text;
  }
  return raw;
}
const MONOCODE_FOLDER_ID_MAX=128,MONOCODE_FOLDER_NAME_MAX=80,MONOCODE_FOLDER_COLOR_MAX=32;
export function normalizeMonocodeFolder(raw){
  if(!raw||typeof raw!=='object'||Array.isArray(raw))return null;
  const id=typeof raw.id==='string'?raw.id.trim():'';
  const name=typeof raw.name==='string'?raw.name.trim():'';
  if(!id||id.length>MONOCODE_FOLDER_ID_MAX||!name||name.length>MONOCODE_FOLDER_NAME_MAX)return null;
  const out={id,name};
  if(Number.isSafeInteger(raw.colorIndex)&&raw.colorIndex>=1&&raw.colorIndex<=8)out.colorIndex=raw.colorIndex;
  if(typeof raw.customColor==='string'){
    const customColor=raw.customColor.trim();
    if(customColor&&customColor.length<=MONOCODE_FOLDER_COLOR_MAX)out.customColor=customColor;
  }
  out.updatedAt=Number.isSafeInteger(raw.updatedAt)&&raw.updatedAt>=0?raw.updatedAt:0;
  return out;
}
function monocodeFolderEqual(a,b){
  if(a===b)return true;
  if(!a||!b)return false;
  return a.id===b.id&&a.name===b.name&&(a.colorIndex??null)===(b.colorIndex??null)&&(a.customColor??null)===(b.customColor??null)&&a.updatedAt===b.updatedAt;
}
export function summary(entry,projectId) {
  const a=entry.agent,provider=harness(a.provider),cwd=a.cwd||entry.project.checkout.cwd,agentTitle=readableAgentTitle(a);
  return {id:a.id,projectId,title:((a.labels?.['paseo.parent-agent-id']||(entry.paseoWorkspaceAnchorId&&entry.paseoWorkspaceAnchorId!==a.id))&&agentTitle)||entry.workspace?.title||entry.project.workspaceName||agentTitle||'Paseo agent',harness:provider,cwd,
    model:`${provider}:${a.model||''}`,runtimeMode:mode(a),createdAt:stamp(a.createdAt),updatedAt:stamp(a.updatedAt),
    status:a.activeTurn||a.status==='running'||a.pendingPermissions?.length?'running':'idle',
    needsInput:!!a.pendingPermissions?.length,pinned:!!entry.workspace?.pinnedAt&&!a.archivedAt&&entry.paseoWorkspaceAnchorId===a.id,archived:!!a.archivedAt,
    paseoWorkspaceAnchor:entry.paseoWorkspaceAnchorId===a.id,paseoWorkspaceId:a.workspaceId??null,paseoParentAgentId:entry.paseoParentAgentId??null,paseoArchiveParentAgentId:a.labels?.['paseo.parent-agent-id']??null,paseoSubagentParentId:a.labels?.['paseo.parent-agent-id']??a.labels?.['collab.by']??a.labels?.['parent_agent']??null,paseoSubagentParentServerId:a.labels?.['paseo.parent-server-id']??a.labels?.['collab.server']??null,
    paseoBucket:entry.paseoBucket,paseoStatusEnteredAt:entry.paseoStatusEnteredAt,
    paseoFolder:normalizeMonocodeFolder(a.metadata?.monocodeFolder),
    branch:entry.project.checkout.currentBranch,providerSessionId:a.persistence?.sessionId};
}
// The newest unanswered next-input placeholder of this agent; a later user message, another agent's row or any other plugin row never counts.
export function nextInputToken(entries,agentId) {
  for(let i=entries.length-1;i>=0;i--){
    const item=entries[i].item;
    if(item.type==='user_message')return null;
    const d=item.data;
    if(item.type==='plugin'&&item.pluginId==='next-input'&&item.kind==='next-input'&&item.version===1&&d?.agentId===agentId&&typeof d.token==='string'&&d.token)return d.token;
  }
  return null;
}
function projectMetrics(metrics){
  return metrics.map(({label,value,tone})=>({label,value,...(tone?{tone}:{})}));
}
const PERMISSION_TITLE_MAX_CHARS=160;
function formatPermissionBlock(request){
  const rawTitle=String(request.title||request.name||'Approval required').trim();
  const rawDetail=String(request.description||'').trim();
  const oversized=/[\r\n]/.test(rawTitle)||rawTitle.length>PERMISSION_TITLE_MAX_CHARS;
  if(!oversized)return {title:rawTitle,detail:rawDetail};
  if(rawDetail&&!/[\r\n]/.test(rawDetail)&&rawDetail.length<=PERMISSION_TITLE_MAX_CHARS){
    return {title:rawDetail,detail:rawTitle};
  }
  const firstLine=rawTitle.split(/\r?\n/).map(line=>line.trim()).find(Boolean)||String(request.name||'Approval required').trim();
  const title=firstLine.length>PERMISSION_TITLE_MAX_CHARS?`${firstLine.slice(0,PERMISSION_TITLE_MAX_CHARS-1)}…`:firstLine;
  return {title,detail:rawDetail?`${rawDetail}\n\n${rawTitle}`:rawTitle};
}
export function projectBlocks(page,entries=page.displayEntries??page.entries,requestNumber=()=>null,attachmentsFor=()=>null) {
  const blocks=[];let prompt,last=0;
  for(const entry of boundedEntries(entries)) {
    const item=entry.item,role={user_message:'user',assistant_message:'assistant',reasoning:'reasoning',tool_call:'tool',error:'error'}[item.type];
    const at=stamp(entry.timestamp);
    if(!role){if(at&&item.type!=='plugin')last=at;continue;} // next-input appends its placeholder seconds after the turn ends.
    if(role==='user'){
      if(prompt && last>=prompt.startedAt)prompt.durationMs=last-prompt.startedAt;
      prompt=null;
    }
    const block={id:`${page.epoch}:${entry.seqStart}`,role,text:item.text??item.message??'',sentAt:at};
    if(Number.isSafeInteger(entry.seqEnd))block.paseoCursor={epoch:page.epoch,seq:entry.seqEnd};
    if(role==='assistant'&&item.messageId)block.paseoMessageId=item.messageId;
    // Turns no prompt started (agent notices, heartbeats, autonomous continuations) stamp their own metrics: keep them off the prompt's turn.
    if(entry.turnMetrics?.length&&!(prompt?.providerTurnId&&entry.turnId&&entry.turnId!==prompt.providerTurnId)){
      block.paseoTurnMetrics=projectMetrics(entry.turnMetrics);
      // Before the page's first prompt the client checks the turn against the previous page's prompt.
      if(!prompt&&entry.turnId)block.paseoMetricsTurnId=entry.turnId;
    }
    if(role==='user'){
      block.startedAt=at;block.providerTurnId=entry.turnId??undefined;
      const messageId=extractUserMessageId(entry);
      if(messageId)block.paseoMessageId=messageId;
      if(entry.prototypeTruncated)block.paseoTruncated=true;
      prompt=block;
      const files=item.clientMessageId?attachmentsFor(item.clientMessageId):null;
      if(files?.length)block.attachments=files;
    }
    if(role==='tool') {
      const d=item.detail??{};
      const output=d.output??d.content??d.unifiedDiff??d.result??d.text??d.log??item.error??'';
      const input={};for(const key of ['filePath','path','command','cwd','offset','limit','query','url','description'])if(d[key]!=null)input[key]=d[key];
      block.tool={callId:item.callId,nativeName:item.name,title:item.metadata?.title,kind:item.metadata?.kind,
        status:item.status,nativeInput:JSON.stringify(input),nativePresentation:item.metadata,
        detail:(typeof output==='string'?output:JSON.stringify(output)).slice(0,32000)};
    }
    blocks.push(block);if(at)last=at;
  }
  // An older page ends mid-history: its trailing prompt's turn may continue past the boundary.
  if(prompt && !page.partial && !page.agent?.activeTurn && page.agent?.status!=='running' && last>=prompt.startedAt)prompt.durationMs=last-prompt.startedAt;
  for(const request of page.agent?.pendingPermissions??[]) {
    if(request.kind==='question')continue;
    const formatted=formatPermissionBlock(request);
    blocks.push({id:`permission:${request.id}`,role:'tool',text:formatted.title,
      tool:{title:formatted.title,status:'running',detail:formatted.detail},
      approval:{requestId:requestNumber(request.id)}});
  }
  return blocks;
}

// The native durable outbox may retry after a lost HTTP response or restart.
// Journal BEFORE any remote mutation; unknown/pending outcomes never execute again.
export class Attempts {
  constructor(directory) {
    this.path=join(directory,'paseo-command-attempts.json');mkdirSync(directory,{recursive:true,mode:0o700});
    try{this.values=JSON.parse(readFileSync(this.path,'utf8'));}catch(e){if(e.code!=='ENOENT')throw e;this.values={};}
    this.active=new Map();
  }
  save(){const temp=this.path+'.tmp';writeFileSync(temp,JSON.stringify(this.values),{mode:0o600});renameSync(temp,this.path);}
  async run(command,action) {
    if(!command.commandId||typeof command.commandId!=='string')throw Error('Missing command identity');
    const key=command.commandId,hash=createHash('sha256').update(JSON.stringify(command)).digest('hex');
    const prior=this.values[key];
    if(prior){
      if(prior.hash!==hash)throw Error('Command identity reused for different content');
      if(this.active.has(key))return this.active.get(key);
      if(prior.state==='accepted')return prior.receipt;
      throw Error('Previous command outcome unknown or rejected. No replay. Check canonical history in Paseo before an explicit new send.');
    }
    this.values[key]={hash,state:'pending'};this.save();
    const work=Promise.resolve().then(async()=>{
      try{const receipt=await action();
        // A pre-send deferral performed no mutation; the same message may later queue-send.
        if(receipt.deferred===true)delete this.values[key];else this.values[key]={hash,state:'accepted',receipt};
        this.save();return receipt;}
      catch(error){this.values[key]={hash,state:'unknown'};this.save();throw error;}
      finally{this.active.delete(key);}
    });
    this.active.set(key,work);return work;
  }
}

export class PaseoHost {
  constructor(client,directory,projectTimeline=rows=>rows,options={}) {
    this.client=client;this.isRemoteHost=options.isRemoteHost===true;this.hostRegistry=options.hostRegistry??null;
    this.recentDays=directoryRecentDays(options.recentDays,this.isRemoteHost);this.directoryTtl=this.isRemoteHost?REMOTE_DIRECTORY_TTL_MS:DIRECTORY_TTL_MS;
    // Windowed hosts: agents opened by id outside the window stay listed; unknown status ids invalidate at most once.
    this.outside=new Map();this.missing=new Set();
    // Local host only: last directory persisted so a restart with the daemon down still lists projects/sessions (stale).
    this.snapshotPath=options.persistDirectory===true?join(directory,'paseo-directory-snapshot.json'):null;this.snapshotSavedAt=0;this.snapshotTried=false;
    this.descendantRegistry=options.descendantRegistry??this.hostRegistry??null;
    this.descendantSummaryCache=new Map();
    this.providerSubagents=new Map();
    this.serverId=options.expectedServerId??client.getLastServerInfoMessage()?.serverId??null;
    this.projectTimeline=projectTimeline;this.attempts=new Attempts(directory);
    this.statuses=new Map();this.entries=new Map();this.projects=new Map();this.histories=new Map();this.numbers=new Map();
    this.numberPath=join(directory,'paseo-permission-ids.json');
    try{this.numbers=new Map(JSON.parse(readFileSync(this.numberPath,'utf8')));}catch(e){if(e.code!=='ENOENT')throw e;}
    // Local overlay: agentId -> updatedAt (ms) of the attention episode the user already viewed. Paseo storage is never written.
    this.seenPath=join(directory,'paseo-seen-attention.json');this.seen=new Map();this.clearing=new Map();this.clearTimeoutMs=CLEAR_ATTENTION_TIMEOUT_MS;
    try{for(const [id,at] of JSON.parse(readFileSync(this.seenPath,'utf8')))if(typeof id==='string'&&Number.isFinite(at))this.seen.set(id,at);}catch{}
    this.transfers=new SyncTransfers();
    this.attachments=new AttachmentStore(directory);
    this.backgroundWork=new PaseoBackgroundWork(this,id=>{
      const h=this.histories.get(id);
      if(h){h.dirty=true;h.generation++;}
    });
    this.timelineBreaker=new TimelineBreaker(directory,options.timelineBreaker);
    this.timelineAttempts=new Map();
    this.timelineEpochSeq=0;
    this.closed=false;
    this.usage=new PaseoUsageTracker();
    this.agentObservation=null;this.agentPatches=new Map();this.directoryNeedsRescan=false;
    this.directoryAt=0;this.directoryRequests=0;this.directoryGeneration=0;this.statusSeq=0;this.mutationSeq=0;this.agentMutations=new Map();this.historyWork=new Map();this._connected=false;this.revision=Date.now();this.catalogs=new Map();this.icons=new Map();
    this.pathCache=new Map();this.repoRootCache=new Map();this.imageCache=new Map();
  }
  get connected(){return this._connected;}
  set connected(connected){
    if(this.closed||this._connected===connected)return;
    this._connected=connected;
    if(!connected){this.backgroundWork.close();this.stopAgentUpdates();return;}
    const observed=this.client.getLastServerInfoMessage()?.serverId;
    if(observed&&(!this.serverId||observed===this.serverId)){this.backgroundWork.observe();this.observeAgentUpdates();}
  }
  observeAgentUpdates(){
    if(this.closed||typeof this.client.observeAgents!=='function')return;
    this.stopAgentUpdates();
    const observation=this.client.observeAgents({filter:{includeArchived:false}});
    this.agentObservation=observation;
    observation.ready?.catch(()=>{});
    observation.subscribe({
      snapshot:()=>{},
      update:message=>{
        if(this.agentObservation!==observation||message?.type!=='agent_update')return;
        this.applyAgentUpdate(message);
      },
    });
  }
  stopAgentUpdates(){
    const observation=this.agentObservation;
    this.agentObservation=null;
    observation?.release?.().catch(()=>{});
  }
  sideQuestions(){return this.connected&&this.client.getLastServerInfoMessage()?.features?.agentSideQuestions===true;}
  capabilities(){
    const caps=this.isRemoteHost
      ?[...BASE_CAPABILITIES,...remoteFsCapabilities(this.client)]
      :[...CAPABILITIES];
    if(typeof this.client.listCommands==='function')caps.push('paseo.commands');
    if(this.sideQuestions())caps.push('paseo.sideQuestions');
    const features=this.connected?this.client.getLastServerInfoMessage()?.features:null;
    if(features?.agentBackgroundWork===true){
      caps.push('paseo.backgroundWork');
      if(features.agentBackgroundWorkStop===true)caps.push('paseo.backgroundWork.stop');
    }
    if(features?.agentForkContext===true)caps.push('paseo.fork');
    return caps;
  }
  comparePath(path){return this.isRemoteHost?normalizePosixPath(path):canonicalPath(path);}
  resolveNavigationPath(path){
    if(this.isRemoteHost)return normalizePosixPath(path);
    const now=Date.now(),cached=this.pathCache.get(path);
    if(cached && now-cached.at<30000)return cached.value;
    const value=navigationPath(path);
    this.pathCache.set(path,{at:now,value});
    return value;
  }
  resolveRepositoryRoot(cwd){
    if(this.isRemoteHost)return null;
    const now=Date.now(),cached=this.repoRootCache.get(cwd);
    if(cached && now-cached.at<30000)return cached.value;
    const value=linkedRepositoryRoot(cwd);
    this.repoRootCache.set(cwd,{at:now,value});
    return value;
  }
  fileProjects(){
    if(this.isRemoteHost)return [];
    return [...this.projects.keys()].flatMap(id=>{
      try{return [this.fileProject(id)];}catch(error){if(['ENOENT','ENOTDIR'].includes(error.code))return [];throw error;}
    });
  }
  fileProject(id){
    if(this.isRemoteHost)throw Error('Remote Paseo host filesystem is not mounted on this Mac');
    const p=this.projects.get(id);if(!p)throw Error('Unknown Paseo project');return {...p,cwd:canonicalPath(p.cwd)};
  }
  prepareFiles(params){
    if(this.isRemoteHost)throw Error('Remote Paseo host filesystem is not mounted on this Mac');
    if(params.projectId!=null)this.fileProject(params.projectId);
    for(const key of ['path','cwd'])if(typeof params[key]==='string' && isAbsolute(params[key]))params[key]=canonicalPath(params[key]);
  }
  identity(){const observed=this.client.getLastServerInfoMessage()?.serverId;if(!this.connected||!observed||(this.serverId&&observed!==this.serverId))throw Error('Paseo disconnected or daemon identity changed');this.serverId??=observed;}
  control(agent){const c=new Controller(this.client,()=>{});c.connected=this.connected;c.selected=agent;c.selectedServer=this.serverId;c.invalidate=()=>{};return c;}
  number(agent,id){const key=JSON.stringify([agent,id]);if(!this.numbers.has(key)){this.numbers.set(key,this.numbers.size+1);const temp=this.numberPath+'.tmp';writeFileSync(temp,JSON.stringify([...this.numbers]),{mode:0o600});renameSync(temp,this.numberPath);}return this.numbers.get(key);}
  saveSeen(){try{const temp=this.seenPath+'.tmp';writeFileSync(temp,JSON.stringify([...this.seen]),{mode:0o600});renameSync(temp,this.seenPath);}catch{}}
  // Bounded, single-flight, never fatal: a late rejection is absorbed by the stored promise.
  async clearAttention(control,agent){
    if(this.clearing.has(agent.id))return;
    const work=control.dispatch({serverId:this.serverId,agentId:agent.id,op:'clearAttention'}).then(()=>{},()=>{});
    this.clearing.set(agent.id,work);work.then(()=>{this.clearing.delete(agent.id);});
    let timer;try{await Promise.race([work,new Promise(done=>{timer=setTimeout(done,this.clearTimeoutMs);})]);}finally{clearTimeout(timer);}
  }
  agentMutationSeq(id){return this.mutationSeq+(this.agentMutations.get(id)??0);}
  bumpAgentMutation(id,invalidateDir=true){
    this.agentMutations.set(id,(this.agentMutations.get(id)??0)+1);
    const h=this.histories.get(id);
    if(h){h.dirty=true;h.generation=(h.generation??0)+1;}
    if(invalidateDir)this.directoryAt=0;
    this.directoryGeneration++;
  }
  invalidate(){this.mutationSeq++;this.directoryGeneration++;for(const h of this.histories.values()){h.dirty=true;h.generation=(h.generation??0)+1;}this.directoryAt=0;}
  resolveProjectForAgent(agent,project,entries=this.entries,projects=this.projects){
    if(agent.workspaceId){
      for(const row of entries.values()){
        if(row.agent.workspaceId===agent.workspaceId){
          return {projectId:row.projectId,project:project??row.project,workspace:row.workspace};
        }
      }
    }
    const projectKey=project?.projectKey;
    const cwd=project?.checkout?.cwd;
    if(projectKey){
      for(const row of entries.values()){
        if(row.project?.projectKey!==projectKey)continue;
        const base=projects.get(row.projectId)?.cwd;
        if(!cwd||(base&&this.resolveNavigationPath(cwd).startsWith(this.resolveNavigationPath(base).replace(/\/$/,'')+'/'))){
          return {projectId:row.projectId,project,workspace:undefined};
        }
      }
    }
    if(!cwd)return null;
    const directId=`paseo:${cwd}`;
    if(projects.has(directId))return {projectId:directId,project,workspace:undefined};
    const normCwd=this.resolveNavigationPath(cwd);
    for(const p of projects.values()){
      if(this.resolveNavigationPath(p.cwd)===normCwd)return {projectId:p.id,project,workspace:undefined};
    }
    if(this.isRemoteHost){
      const checkout=project?.checkout;
      const rawRoot=checkout?.isGit!==false?(checkout?.mainRepoRoot||checkout?.worktreeRoot):null;
      if(typeof rawRoot==='string'&&rawRoot.trim()){
        const normRoot=normalizePosixPath(rawRoot.trim());
        for(const row of entries.values()){
          const rc=row.project?.checkout;
          const rRoot=rc?.isGit!==false?(rc?.mainRepoRoot||rc?.worktreeRoot):null;
          if(typeof rRoot==='string'&&normalizePosixPath(rRoot.trim())===normRoot&&projects.has(row.projectId)){
            return {projectId:row.projectId,project,workspace:undefined};
          }
        }
      }
    }
    const created={id:directId,cwd,name:project.projectName};
    projects.set(directId,created);
    return {projectId:directId,project,workspace:undefined};
  }
  /** O(1) incremental handler for Paseo 0.22+ `agent_update` stream (`observeAgents`),
   *  discovering newly spawned subagents immediately without waiting for the 30 s remote TTL. */
  applyAgentUpdate(message){
    const payload=message?.payload;
    if(!payload||typeof payload!=='object')return;
    if(payload.kind==='remove'){
      const id=payload.agentId;
      if(!id)return;
      const seq=++this.statusSeq;
      this.agentPatches.set(id,{seq,kind:'remove',agentId:id});
      const existing=this.entries.get(id);
      if(!existing)return;
      if(this.recentDays){
        const wsKey=existing.agent.workspaceId??id;
        this.entries.delete(id);
        this.missing.delete(id);
        this.recomputeWorkspaceLinks(wsKey);
        for(const row of this.entries.values()){
          if(row.agent.labels?.['parent_agent']===id)this.recomputeWorkspaceLinks(row.agent.workspaceId??row.agent.id);
        }
      }else{
        this.directoryAt=0;
      }
      const h=this.histories.get(id);
      if(h){h.dirty=true;h.generation=(h.generation??0)+1;}
      return;
    }
    if(payload.kind!=='upsert')return;
    const info=payload.agent;
    const id=info?.id;
    if(!id||!info)return;
    const project=payload.project??null;
    const entry=this.entries.get(id);
    if(entry){
      const prevWs=entry.agent.workspaceId;
      const archivedChanged=Boolean(entry.agent.archivedAt)!==Boolean(info.archivedAt);
      const workspaceChanged=prevWs!==info.workspaceId;
      const labelsChanged=JSON.stringify(entry.agent.labels??null)!==JSON.stringify(info.labels??null);
      entry.agent=info;
      if(project)entry.project=project;
      const seq=++this.statusSeq;
      entry.statusSeq=seq;
      this.agentPatches.set(id,{seq,kind:'upsert',agent:info,project:entry.project});
      this.refreshEntryStatus(entry);
      if(archivedChanged||workspaceChanged||labelsChanged){
        if(prevWs)this.recomputeWorkspaceLinks(prevWs);
        this.recomputeWorkspaceLinks(info.workspaceId??id);
        if(archivedChanged){
          for(const row of this.entries.values()){
            if(row.agent.labels?.['parent_agent']===id)this.recomputeWorkspaceLinks(row.agent.workspaceId??row.agent.id);
          }
        }
      }
      const h=this.histories.get(id);
      if(h){h.dirty=true;h.generation=(h.generation??0)+1;}
      return;
    }
    if(this.recentDays&&(info.archivedAt||stamp(info.updatedAt)<Date.now()-this.recentDays*DAY_MS))return;
    const resolved=this.resolveProjectForAgent(info,project);
    if(resolved?.project){
      const seq=++this.statusSeq;
      const created={agent:info,project:resolved.project,projectId:resolved.projectId,workspace:resolved.workspace,statusSeq:seq};
      this.entries.set(id,created);
      this.missing.delete(id);
      this.recomputeWorkspaceLinks(info.workspaceId??id);
      this.refreshEntryStatus(created);
      this.agentPatches.set(id,{seq,kind:'upsert',agent:info,project:resolved.project});
      return;
    }
    if(this.missing.has(id))return;
    this.missing.add(id);
    this.directoryAt=0;
    if(this.directoryWork){this.directoryNeedsRescan=true;}
    else if(this.isRemoteHost&&this.directoryLoaded){this.directory(true).catch(()=>{});}
  }
  /** O(1) incremental handler for daemon `agent_status` broadcasts so active agent streaming
   *  never forces a 26-page full `fetchAgentHistory` directory rescan. */
  applyAgentStatus(message){
    const info=message?.payload?.info;
    const id=message?.payload?.agentId??info?.id;
    if(!id||!info){this.invalidate();return;}
    const entry=this.entries.get(id);
    if(!entry&&this.recentDays){
      // Out-of-window or archived agents are not listed by design; a new in-window id reloads once, not per broadcast.
      if(info.archivedAt||stamp(info.updatedAt)<Date.now()-this.recentDays*DAY_MS||this.missing.has(id))return;
      this.missing.add(id);
      // Do not discard an in-flight directory refresh when a second new agent arrives: schedule one follow-up if still absent.
      if(this.directoryWork){this.directoryNeedsRescan=true;this.directoryAt=0;return;}
      this.invalidate();
      if(this.isRemoteHost&&this.directoryLoaded)this.directory(true).catch(()=>{});
      return;
    }
    if(!entry||entry.agent.workspaceId!==info.workspaceId){this.invalidate();return;}
    const archivedChanged=Boolean(entry.agent.archivedAt)!==Boolean(info.archivedAt);
    const titleChanged=entry.agent.title!==info.title;
    const folderChanged=!monocodeFolderEqual(normalizeMonocodeFolder(entry.agent.metadata?.monocodeFolder),normalizeMonocodeFolder(info.metadata?.monocodeFolder));
    const statusChanged=entry.agent.status!==info.status
      ||(entry.agent.activeTurn?.turnId??null)!==(info.activeTurn?.turnId??null)
      ||(entry.agent.pendingPermissions?.length??0)!==(info.pendingPermissions?.length??0);
    entry.agent=info;
    this.refreshEntryStatus(entry);
    if(archivedChanged){
      this.recomputeWorkspaceLinks(info.workspaceId??id);
      for(const row of this.entries.values()){
        if(row.agent.labels?.['parent_agent']===id)this.recomputeWorkspaceLinks(row.agent.workspaceId??row.agent.id);
      }
    }
    const h=this.histories.get(id);
    if(h){h.dirty=true;h.generation=(h.generation??0)+1;}
    // Status-only patches survive an in-flight directory snapshot (merged on commit) instead of discarding it.
    if(archivedChanged||titleChanged||folderChanged)this.directoryGeneration++;
    else if(statusChanged)entry.statusSeq=++this.statusSeq;
  }
  // Stale directory while disconnected: in-memory snapshot, else (once) the persisted one for the same serverId.
  offlineDirectory(){
    if(this.directoryLoaded)return true;
    if(!this.snapshotPath||this.snapshotTried||!this.serverId)return false;
    this.snapshotTried=true;
    try{
      const saved=JSON.parse(readFileSync(this.snapshotPath,'utf8'));
      if(saved.serverId!==this.serverId||!Array.isArray(saved.projects)||!Array.isArray(saved.entries))return false;
      this.projects=new Map(saved.projects.map(p=>[p.id,p]));this.entries=new Map(saved.entries.map(e=>[e.agent.id,e]));
      this.directoryLoaded=true;return true;
    }catch{return false;}
  }
  saveDirectorySnapshot(){
    if(!this.snapshotPath||Date.now()-this.snapshotSavedAt<SNAPSHOT_SAVE_MS)return;
    this.snapshotSavedAt=Date.now();
    try{const temp=this.snapshotPath+'.tmp';writeFileSync(temp,JSON.stringify({serverId:this.serverId,at:Date.now(),projects:[...this.projects.values()],entries:[...this.entries.values()]}),{mode:0o600});renameSync(temp,this.snapshotPath);}catch{}
  }
  async directory(force=false){
    if(!this.connected&&this.offlineDirectory())return;
    this.identity();if(!force && Date.now()-this.directoryAt<this.directoryTtl)return;
    // Windowed remote: a stale (expired or invalidated) snapshot is served at once while one background refresh runs; failures keep it.
    if(!force&&this.isRemoteHost&&this.recentDays&&this.directoryLoaded){if(!this.directoryWork)this.directory(true).catch(()=>{});return;}
    // A forced refresh follows a mutation: never answer it from a fetch that started before it.
    const requested=++this.directoryRequests;
    while(this.directoryWork){
      if(!force||this.directoryWork.started>requested)return this.directoryWork;
      await this.directoryWork.catch(()=>{});
    }
    const started=++this.directoryRequests;
    const generation=this.directoryGeneration,statusStart=this.statusSeq;
    this.directoryWork=(async()=>{
      const entries=new Map(),projects=new Map();let cursor,olderProject;const seen=new Set();
      const cutoff=this.recentDays?Date.now()-this.recentDays*DAY_MS:null;
      const place=entry=>{
        const cwd=entry.project?.checkout?.cwd;if(!cwd)return;
        // Native remote project identities are cwd-qualified; merge same-cwd placements.
        const id=`paseo:${cwd}`;projects.set(id,{id,cwd,name:entry.project.projectName});entries.set(entry.agent.id,{...entry,projectId:id});
      };
      do{
        // Windowed: newest-first pages; the first entry older than the cutoff ends paging (server has no time filter).
        const page=await this.client.fetchAgentHistory(cutoff==null?{page:{limit:100,...(cursor?{cursor}:{})},filter:{includeArchived:true}}
          :{page:{limit:200,...(cursor?{cursor}:{})},filter:{includeArchived:false},sort:[{key:'updated_at',direction:'desc'}]});
        let older=false;
        for(const entry of page.entries){
          if(cutoff!=null&&stamp(entry.agent.updatedAt)<cutoff){
            older=true;
            if(!olderProject&&entry.project?.checkout?.cwd)olderProject=entry.project;
          }else place(entry);
        }
        cursor=older?null:page.pageInfo?.nextCursor;
        if(cursor && seen.has(JSON.stringify(cursor)))throw Error('Repeated directory cursor');
        seen.add(JSON.stringify(cursor));
      }while(cursor);
      for(const [id,pin] of this.outside)if(!entries.has(id))place({...pin,agent:this.entries.get(id)?.agent??pin.agent});
      const ids=new Set([...entries.values()].map(e=>e.agent.workspaceId).filter(Boolean));
      // Windowed remote: workspace lookup scans every remote workspace (~24 s on Byte), so publish with the prior snapshot's objects and attach later.
      const deferWorkspaces=this.isRemoteHost&&this.recentDays>0;
      if(deferWorkspaces){
        const known=new Map([...this.entries.values()].filter(e=>e.workspace&&e.agent.workspaceId).map(e=>[e.agent.workspaceId,e.workspace]));
        for(const entry of entries.values())entry.workspace=known.get(entry.agent.workspaceId);
      }else{
        const workspaces=await this.control(null).workspaces(ids);this.identity();
        for(const entry of entries.values())entry.workspace=workspaces.get(entry.agent.workspaceId);
      }
      // Workspace-owned controls appear once; preserve real agent identities underneath.
      const anchors=new Map();
      const ordered=[...entries.values()].sort((a,b)=>Number(!!a.agent.archivedAt)-Number(!!b.agent.archivedAt)
        ||Number(!!(a.agent.labels?.['paseo.parent-agent-id']||a.agent.labels?.['paseo.parent-server-id']||a.agent.labels?.['parent_agent']))
          -Number(!!(b.agent.labels?.['paseo.parent-agent-id']||b.agent.labels?.['paseo.parent-server-id']||b.agent.labels?.['parent_agent']))
        ||stamp(a.agent.createdAt)-stamp(b.agent.createdAt)||a.agent.id.localeCompare(b.agent.id));
      for(const e of ordered){
        const key=e.agent.workspaceId??e.agent.id;
        if(!anchors.has(key))anchors.set(key,e.agent.id);
      }
      for(const e of entries.values()){
        e.paseoWorkspaceAnchorId=anchors.get(e.agent.workspaceId??e.agent.id);
        const labels=e.agent.labels??{};
        const foreignParent=labels['paseo.parent-server-id']&&labels['paseo.parent-server-id']!==this.serverId;
        const labeledParent=labels['parent_agent']&&entries.has(labels['parent_agent'])&&!entries.get(labels['parent_agent']).agent.archivedAt
          ?labels['parent_agent']:null;
        const sameWorkspaceAnchor=e.agent.workspaceId&&e.paseoWorkspaceAnchorId&&e.paseoWorkspaceAnchorId!==e.agent.id
          ?e.paseoWorkspaceAnchorId:null;
        const resolvedParent=foreignParent?null:(labels['paseo.parent-agent-id']||labeledParent||sameWorkspaceAnchor||null);
        e.paseoParentAgentId=resolvedParent&&resolvedParent!==e.agent.id?resolvedParent:null;
      }
      // Linked Git checkouts share navigation, never their execution cwd or agent identity.
      const canonicalProjects=new Map(),aliases=new Map(),repositoryRoots=new Map();
      for(const p of projects.values())repositoryRoots.set(p.id,this.resolveRepositoryRoot(p.cwd));
      const placements=[...projects.values()].sort((a,b)=>Number(!!repositoryRoots.get(a.id))-Number(!!repositoryRoots.get(b.id))||a.cwd.localeCompare(b.cwd));
      for(const p of placements){
        const root=repositoryRoots.get(p.id),path=this.resolveNavigationPath(root??p.cwd),prior=canonicalProjects.get(path);
        if(prior){aliases.set(p.id,prior.id);projects.delete(p.id);}
        else{
          const canonical=root?{id:`paseo:${root}`,cwd:root,name:p.name}:p;
          canonicalProjects.set(path,canonical);
          if(canonical.id!==p.id){aliases.set(p.id,canonical.id);projects.delete(p.id);projects.set(canonical.id,canonical);}
        }
      }
      for(const entry of entries.values())entry.projectId=aliases.get(entry.projectId)??entry.projectId;
      // Remote hosts cannot run Mac realpath/git; use the daemon's own checkout root
      // (mainRepoRoot || worktreeRoot) so symlinked paths and linked worktrees share one
      // navigation project without changing existing project IDs or agent execution cwds.
      if(this.isRemoteHost){
        const stats=new Map();
        for(const entry of entries.values()){
          const pid=entry.projectId;
          let s=stats.get(pid);
          if(!s){s={id:pid,repoRoot:null,conflict:false,primary:false,unarchived:0,total:0,updatedAt:0};stats.set(pid,s);}
          if(!entry.agent.archivedAt)s.unarchived++;
          s.total++;
          s.updatedAt=Math.max(s.updatedAt,stamp(entry.agent.updatedAt));
          const checkout=entry.project?.checkout;
          const rawRoot=checkout?.isGit!==false?(checkout?.mainRepoRoot||checkout?.worktreeRoot):null;
          if(typeof rawRoot==='string'&&rawRoot.trim()){
            const normalized=normalizePosixPath(rawRoot.trim());
            if(s.repoRoot&&s.repoRoot!==normalized)s.conflict=true;
            else s.repoRoot=normalized;
            if(!checkout?.isPaseoOwnedWorktree&&!checkout?.mainRepoRoot)s.primary=true;
          }
        }
        const byRoot=new Map();
        for(const s of stats.values()){
          if(!projects.has(s.id)||!s.repoRoot||s.conflict)continue;
          let list=byRoot.get(s.repoRoot);
          if(!list){list=[];byRoot.set(s.repoRoot,list);}
          list.push(s);
        }
        const remoteAliases=new Map();
        for(const group of byRoot.values()){
          if(group.length<2)continue;
          group.sort((a,b)=>Number(b.primary)-Number(a.primary)
            ||b.unarchived-a.unarchived
            ||b.total-a.total
            ||b.updatedAt-a.updatedAt
            ||projects.get(a.id).cwd.length-projects.get(b.id).cwd.length
            ||a.id.localeCompare(b.id));
          const winner=group[0].id;
          for(let i=1;i<group.length;i++){
            remoteAliases.set(group[i].id,winner);
            projects.delete(group[i].id);
          }
        }
        if(remoteAliases.size){
          for(const entry of entries.values())entry.projectId=remoteAliases.get(entry.projectId)??entry.projectId;
        }
      }
      // Bots workspaces share one navigation project; execution remains agent-owned.
      const roots=[...projects.values()].sort((a,b)=>a.cwd.length-b.cwd.length);
      for(const root of roots){
        const base=this.resolveNavigationPath(root.cwd).replace(/\/$/,'');
        const key=[...entries.values()].find(e=>e.projectId===root.id)?.project.projectKey;
        if(!key)continue;
        for(const entry of entries.values()){
          if(entry.project.projectKey===key && this.resolveNavigationPath(entry.project.checkout.cwd).startsWith(base+'/'))entry.projectId=root.id;
        }
      }
      const liveProjects=new Set([...entries.values()].map(e=>e.projectId));
      for(const id of projects.keys())if(!liveProjects.has(id))projects.delete(id);
      // Keep a project available for creation without reintroducing out-of-window sessions.
      if(deferWorkspaces&&!projects.size){
        if(olderProject){
          const cwd=olderProject.checkout.cwd,id=`paseo:${cwd}`;
          projects.set(id,{id,cwd,name:olderProject.projectName});
        }else{
          const inventory=await this.client.listProjects();
          this.identity();
          for(const {projectRootPath:cwd,projectDisplayName:name} of inventory.projects){
            const id=`paseo:${cwd}`;projects.set(id,{id,cwd,name});
          }
        }
      }
      // Discard snapshots that started before a local mutation so stale rows
      // never mutate statuses/seen or overwrite confirmed in-memory patches.
      if(this.directoryGeneration!==generation){this.directoryAt=0;this.missing.clear();return;}
      for(const e of entries.values()){const live=this.entries.get(e.agent.id);if(live?.statusSeq>statusStart){e.agent=live.agent;e.statusSeq=live.statusSeq;}}
      const touchedWorkspaces=new Set();
      for(const [id,patch] of this.agentPatches){
        if(patch.seq<=statusStart)continue;
        if(patch.kind==='remove'){
          if(this.recentDays&&entries.has(id)){
            const old=entries.get(id);
            entries.delete(id);
            touchedWorkspaces.add(old.agent.workspaceId??id);
          }
          continue;
        }
        const existing=entries.get(id);
        if(existing){
          const wsChanged=existing.agent.workspaceId!==patch.agent.workspaceId
            ||Boolean(existing.agent.archivedAt)!==Boolean(patch.agent.archivedAt)
            ||JSON.stringify(existing.agent.labels??null)!==JSON.stringify(patch.agent.labels??null);
          if(wsChanged&&existing.agent.workspaceId)touchedWorkspaces.add(existing.agent.workspaceId);
          existing.agent=patch.agent;
          if(patch.project)existing.project=patch.project;
          existing.statusSeq=patch.seq;
          if(wsChanged)touchedWorkspaces.add(patch.agent.workspaceId??id);
        }else if(!(this.recentDays&&(patch.agent.archivedAt||stamp(patch.agent.updatedAt)<Date.now()-this.recentDays*DAY_MS))){
          const resolved=this.resolveProjectForAgent(patch.agent,patch.project,entries,projects);
          if(resolved?.project){
            entries.set(id,{agent:patch.agent,project:resolved.project,projectId:resolved.projectId,workspace:resolved.workspace,statusSeq:patch.seq});
            touchedWorkspaces.add(patch.agent.workspaceId??id);
          }
        }
      }
      for(const [id,patch] of [...this.agentPatches.entries()])if(patch.seq<=statusStart)this.agentPatches.delete(id);
      if(touchedWorkspaces.size){
        for(const wsKey of touchedWorkspaces){
          const group=[...entries.values()].filter(e=>(e.agent.workspaceId??e.agent.id)===wsKey);
          if(!group.length)continue;
          const ordered=[...group].sort((a,b)=>Number(!!a.agent.archivedAt)-Number(!!b.agent.archivedAt)
            ||Number(!!(a.agent.labels?.['paseo.parent-agent-id']||a.agent.labels?.['paseo.parent-server-id']||a.agent.labels?.['parent_agent']))
              -Number(!!(b.agent.labels?.['paseo.parent-agent-id']||b.agent.labels?.['paseo.parent-server-id']||b.agent.labels?.['parent_agent']))
            ||stamp(a.agent.createdAt)-stamp(b.agent.createdAt)||a.agent.id.localeCompare(b.agent.id));
          const anchorId=ordered[0].agent.id;
          for(const e of group){
            e.paseoWorkspaceAnchorId=anchorId;
            const labels=e.agent.labels??{};
            const foreignParent=labels['paseo.parent-server-id']&&labels['paseo.parent-server-id']!==this.serverId;
            const labeledParent=labels['parent_agent']&&entries.has(labels['parent_agent'])&&!entries.get(labels['parent_agent']).agent.archivedAt
              ?labels['parent_agent']:null;
            const sameWorkspaceAnchor=e.agent.workspaceId&&anchorId&&anchorId!==e.agent.id?anchorId:null;
            const resolvedParent=foreignParent?null:(labels['paseo.parent-agent-id']||labeledParent||sameWorkspaceAnchor||null);
            e.paseoParentAgentId=resolvedParent&&resolvedParent!==e.agent.id?resolvedParent:null;
          }
        }
      }
      for(const id of entries.keys())this.missing.delete(id);
      for(const e of entries.values()){
        const bucket=deriveAgentStateBucket({...e.agent,status:e.agent.status==='error'?'error':e.agent.activeTurn?'running':e.agent.status,pendingPermissionCount:e.agent.pendingPermissions?.length??0});
        const old=this.statuses.get(e.agent.id);const entered=old?.bucket===bucket?old.entered:stamp(e.agent.updatedAt)||Date.now();
        this.statuses.set(e.agent.id,{bucket,entered});e.paseoStatusEnteredAt=entered;
        // updatedAt is stable while idle and advances on a newer finish, which makes attention reappear.
        e.paseoBucket=bucket==='attention'&&stamp(e.agent.updatedAt)<=(this.seen.get(e.agent.id)??-1)?'done':bucket;
      }
      // Drop episodes Paseo no longer reports as attention (cleared, resumed, gone); the file changes only then.
      let pruned=false;
      for(const id of [...this.seen.keys()])if(this.statuses.get(id)?.bucket!=='attention'||!entries.has(id)){this.seen.delete(id);pruned=true;}
      if(pruned)this.saveSeen();
      if(!this.recentDays)this.timelineBreaker.prune(new Set(entries.keys()));
      this.entries=entries;this.projects=projects;this.directoryAt=Date.now();this.directoryLoaded=true;this.saveDirectorySnapshot();
      if(deferWorkspaces&&ids.size)this.attachWorkspaces(entries,ids);
    })();
    const work=this.directoryWork;work.started=started;
    try{await work;}finally{if(this.directoryWork===work)this.directoryWork=null;}
    if(this.directoryNeedsRescan){
      this.directoryNeedsRescan=false;
      if(this.missing.size>0&&this.connected&&!this.closed)this.directory(true).catch(()=>{});
    }
  }
  // Serialized background workspace enrichment for the current snapshot only; a mutation meanwhile keeps its patched objects.
  attachWorkspaces(entries,ids){
    this.workspaceWork=(this.workspaceWork??Promise.resolve()).then(async()=>{
      if(this.entries!==entries)return;
      const generation=this.directoryGeneration,found=await this.control(null).workspaces(ids);this.identity();
      if(this.entries!==entries)return;
      const fillOnly=this.directoryGeneration!==generation;
      for(const e of entries.values()){const w=found.get(e.agent.workspaceId);if(w&&!(fillOnly&&e.workspace))e.workspace=w;}
    }).catch(()=>{});
  }
  refreshEntryStatus(e){
    const bucket=deriveAgentStateBucket({...e.agent,status:e.agent.status==='error'?'error':e.agent.activeTurn?'running':e.agent.status,pendingPermissionCount:e.agent.pendingPermissions?.length??0});
    const old=this.statuses.get(e.agent.id);const entered=old?.bucket===bucket?old.entered:stamp(e.agent.updatedAt)||Date.now();
    this.statuses.set(e.agent.id,{bucket,entered});e.paseoStatusEnteredAt=entered;
    e.paseoBucket=bucket==='attention'&&stamp(e.agent.updatedAt)<=(this.seen.get(e.agent.id)??-1)?'done':bucket;
  }
  recomputeWorkspaceLinks(workspaceKey){
    const group=[...this.entries.values()].filter(e=>(e.agent.workspaceId??e.agent.id)===workspaceKey);
    if(!group.length)return;
    const ordered=[...group].sort((a,b)=>Number(!!a.agent.archivedAt)-Number(!!b.agent.archivedAt)
      ||Number(!!(a.agent.labels?.['paseo.parent-agent-id']||a.agent.labels?.['paseo.parent-server-id']||a.agent.labels?.['parent_agent']))
        -Number(!!(b.agent.labels?.['paseo.parent-agent-id']||b.agent.labels?.['paseo.parent-server-id']||b.agent.labels?.['parent_agent']))
      ||stamp(a.agent.createdAt)-stamp(b.agent.createdAt)||a.agent.id.localeCompare(b.agent.id));
    const anchorId=ordered[0].agent.id;
    for(const e of group){
      e.paseoWorkspaceAnchorId=anchorId;
      const labels=e.agent.labels??{};
      const foreignParent=labels['paseo.parent-server-id']&&labels['paseo.parent-server-id']!==this.serverId;
      const labeledParent=labels['parent_agent']&&this.entries.has(labels['parent_agent'])&&!this.entries.get(labels['parent_agent']).agent.archivedAt
        ?labels['parent_agent']:null;
      const sameWorkspaceAnchor=e.agent.workspaceId&&anchorId&&anchorId!==e.agent.id?anchorId:null;
      const resolvedParent=foreignParent?null:(labels['paseo.parent-agent-id']||labeledParent||sameWorkspaceAnchor||null);
      e.paseoParentAgentId=resolvedParent&&resolvedParent!==e.agent.id?resolvedParent:null;
    }
  }
  async target(id){
    this.identity();if(!this.entries.has(id))await(this.recentDays?this.pin(id):this.directory(true));
    const entry=this.entries.get(id);if(!entry)throw Error('Unknown Paseo agent');
    const found=await this.client.fetchAgent(id);this.identity();
    if(found?.agent.id!==id||found.agent.workspaceId!==entry.agent.workspaceId)throw Error('Exact agent/workspace identity changed');
    entry.agent=found.agent;return entry;
  }
  isTimelineTripped(agentId,updatedAt=null,scope='tail'){return this.timelineBreaker.isTripped(agentId,updatedAt,scope);}
  beginTimelineAttempt(agentId){
    let slot=this.timelineAttempts.get(agentId);
    if(!slot){slot={epoch:++this.timelineEpochSeq,active:0};this.timelineAttempts.set(agentId,slot);}
    slot.active++;
    return slot.epoch;
  }
  endTimelineAttempt(agentId,epoch){
    const slot=this.timelineAttempts.get(agentId);
    if(!slot||slot.epoch!==epoch)return;
    slot.active--;
    if(slot.active<=0)this.timelineAttempts.delete(agentId);
  }
  recordTimelineSuccess(agentId,scope='tail'){this.timelineBreaker.recordSuccess(agentId,scope);}
  recordTimelineError(agentId,updatedAt,error,options={}){
    if(!this.closed&&isTimelineDisconnectError(error,this.connected))return this.timelineBreaker.recordDisconnect(agentId,updatedAt,error,options);
    return null;
  }
  // Opening an agent outside the recent window: fetch it by id and keep it listed across directory refreshes.
  async pin(id){
    const found=await this.client.fetchAgent(id);this.identity();
    if(found?.agent?.id!==id||!found.project?.checkout?.cwd)return;
    while(this.outside.size>=64)this.outside.delete(this.outside.keys().next().value);
    this.outside.set(id,{agent:found.agent,project:found.project});
    await this.directory(true);
  }
  async remoteHistory(id,h){
    const fetch=async o=>{const page=await this.client.fetchAgentTimeline(id,{projection:'canonical',...o});if(page.agent?.id!==id)throw Error('Timeline agent identity mismatch');return page;};
    if(h.page&&h.entries.length&&!h.reload){
      // `after` is exclusive of cursor.seq; endCursor advances only through contiguous source rows; a grown row keeps its seqStart.
      let rows=h.entries,end=h.page.endCursor?.seq??h.entries.at(-1).seqEnd,last=null,lastAdvanced=false,ok=true;
      for(let i=0;i<25;i++){
        const next=await fetch({direction:'after',cursor:{epoch:h.page.epoch,seq:end},limit:REMOTE_HISTORY_AFTER});
        if(next.epoch!==h.page.epoch||next.reset||next.staleCursor||next.gap){ok=false;break;}
        if(next.entries.length)rows=joinEntries(rows,next.entries);
        last=next;
        const nextEnd=next.endCursor?.seq??next.entries.at(-1)?.seqEnd;
        lastAdvanced=typeof nextEnd==='number'&&nextEnd>end;
        if(lastAdvanced)end=nextEnd;
        if(!next.hasNewer||!lastAdvanced)break;
      }
      if(ok){
        const kept=rows===h.entries?rows:rows.slice(-1000);
        return {entries:kept,hasMore:last?.hasNewer===true&&lastAdvanced,page:{...h.page,...(last?{window:last.window}:{}),endCursor:{epoch:h.page.epoch,seq:end},hasOlder:Boolean(h.page.hasOlder||kept.length<rows.length)}};
      }
    }
    const page=await fetch({direction:'tail',limit:REMOTE_HISTORY_TAIL});
    const entries=page.entries.slice(-1000);
    return {entries,page:{...page,hasOlder:Boolean(page.hasOlder||entries.length<page.entries.length)}};
  }
  async resolveProviderSubagent(syntheticId,force=false){
    const parsed=parseProviderSubagentId(syntheticId);
    if(!parsed)throw Error('Invalid Paseo provider subagent id');
    const parentEntry=await this.target(parsed.parentAgentId);
    const cached=this.providerSubagents.get(syntheticId);
    const fresh=cached&&!force&&cached.descriptor?.status!=='running'&&Date.now()-cached.fetchedAt<3000;
    if(fresh)return {parentEntry,descriptor:cached.descriptor,parsed};
    if(!providerSubagentSupportsList(this.client)){
      if(cached)return {parentEntry,descriptor:cached.descriptor,parsed};
      throw Error('Paseo host does not support provider subagents');
    }
    const listed=await this.client.listProviderSubagents(parsed.parentAgentId,{includeArchived:true});
    this.identity();
    if(listed?.error)throw Error(listed.error);
    const now=Date.now();
    let matched=null;
    for(const descriptor of listed?.subagents??[]){
      if(!descriptor?.id)continue;
      const key=formatProviderSubagentId(parsed.parentAgentId,descriptor.id);
      this.providerSubagents.set(key,{descriptor,parentAgentId:parsed.parentAgentId,subagentId:descriptor.id,fetchedAt:now});
      if(descriptor.id===parsed.subagentId)matched=descriptor;
    }
    if(!matched&&cached)matched=cached.descriptor;
    if(!matched)throw Error('Unknown Paseo provider subagent');
    return {parentEntry,descriptor:matched,parsed};
  }
  async loadProviderSubagentHistory(syntheticId){
    const {parentEntry,descriptor,parsed}=await this.resolveProviderSubagent(syntheticId,true);
    let page=null;
    let rows=[];
    let unsupportedNotice=null;
    if(providerSubagentSupportsTimeline(this.client)){
      page=await this.client.fetchProviderSubagentTimeline(parsed.parentAgentId,parsed.subagentId,{
        direction:'tail',
        limit:this.isRemoteHost?REMOTE_HISTORY_TAIL:100,
      });
      this.identity();
      if(page?.error)throw Error(page.error);
      rows=normalizeProviderSubagentRows(page?.rows);
    }else{
      unsupportedNotice='Update the Paseo host to view subagent conversations.';
    }
    const effectiveDescriptor=page?.descriptor??descriptor;
    this.providerSubagents.set(syntheticId,{
      descriptor:effectiveDescriptor,
      parentAgentId:parsed.parentAgentId,
      subagentId:parsed.subagentId,
      fetchedAt:Date.now(),
    });
    const s=buildProviderSubagentSummary({
      parentEntry,
      descriptor:effectiveDescriptor,
      serverId:this.serverId,
      projectId:parentEntry.projectId,
      harnessName:harness,
    });
    const epoch=page?.epoch||'subagent';
    const pseudoAgent={
      status:effectiveDescriptor.status==='running'?'running':effectiveDescriptor.status==='failed'?'error':'idle',
      activeTurn:effectiveDescriptor.status==='running'?{turnId:'subagent'}:null,
      pendingPermissions:[],
    };
    const blocks=projectBlocks({epoch,agent:pseudoAgent},rows,()=>null,()=>null);
    if(unsupportedNotice){
      blocks.push({id:`provider-subagent-unsupported:${syntheticId}`,role:'error',text:unsupportedNotice});
    }
    const session={
      id:syntheticId,
      harness:s.harness,
      providerSessionId:null,
      model:s.model,
      modelSettings:{},
      runtimeMode:s.runtimeMode,
      title:s.title,
      cwd:s.cwd,
      busy:s.status==='running',
      readOnly:true,
      paseoProviderSubagent:true,
      paseoProviderSubagentId:parsed.subagentId,
      paseoParentAgentId:parsed.parentAgentId,
      blocks,
      historyWindow:{epoch,before:page?.hasOlder&&rows.length?rows[0].seqStart:null},
    };
    let h=this.histories.get(syntheticId);
    if(!h){
      while(this.histories.size>=16){const [key,old]=this.histories.entries().next().value;old.subscription?.();old.subscription=null;this.histories.delete(key);}
      h={dirty:true,entries:[],generation:0};this.histories.set(syntheticId,h);
    }
    this.histories.delete(syntheticId);this.histories.set(syntheticId,h);
    const content={...s,session,runId:effectiveDescriptor.status==='running'?'subagent':undefined};
    const signature=JSON.stringify(content);
    if(signature!==h.signature){
      if(h.snapshot)h.previous=h.snapshot;
      h.snapshot={...content,revision:++this.revision};h.signature=signature;
    }
    h.entries=rows;h.page=page;h.dirty=false;
    return h;
  }
  async history(id){
    if(parseProviderSubagentId(id))return this.loadProviderSubagentHistory(id);
    const minSeq=this.agentMutationSeq(id);
    while(true){
      const inflight=this.historyWork.get(id);
      if(!inflight)break;
      if(inflight.mutationSeq>=minSeq)return inflight;
      await inflight.catch(()=>{});
    }
    const work=this.loadHistory(id);
    work.mutationSeq=this.agentMutationSeq(id);
    this.historyWork.set(id,work);
    try{return await work;}finally{if(this.historyWork.get(id)===work)this.historyWork.delete(id);}
  }
  buildHistorySnapshot(id,entry,h,tripped=null){
    const s=summary(entry,entry.projectId);
    const page=tripped?{...(h.page??{epoch:'tripped'}),agent:entry.agent}:{...h.page,agent:entry.agent};
    const projected=h.entries.length?this.projectTimeline(h.entries):[];
    const blocks=projectBlocks(page,projected,request=>this.number(id,request),messageId=>this.attachments.forMessage(id,messageId));
    if(tripped)blocks.push({id:`timeline-breaker:${id}:${tripped.trippedAt}`,role:'error',text:this.timelineBreaker.noticeText(tripped)});
    const session={id,harness:s.harness,providerSessionId:s.providerSessionId,model:s.model,modelSettings:nativeSettings(entry.agent),runtimeMode:s.runtimeMode,title:s.title,cwd:s.cwd,
      busy:s.status==='running',blocks,paseoModeId:entry.agent.currentModeId,
      paseoSideQuestions:sideQuestionsOffered(entry.agent),
      paseoRewindModes:supportedRewindModes(entry.agent,this.client.getLastServerInfoMessage()),
      historyWindow:{epoch:page.epoch,before:!tripped&&h.page?.hasOlder&&h.entries.length?h.entries[0].seqStart:null}};
    const backgroundWork=this.backgroundWork.items(id);
    if(backgroundWork!==undefined)session.paseoBackgroundWork=backgroundWork;
    if(this.backgroundWork.features()?.agentBackgroundWork===true)
      session.paseoBackgroundWorkCount=Number(entry.agent.backgroundWork?.count??0);
    if(entry.agent.sessionMetrics?.length)session.paseoSessionMetrics=projectMetrics(entry.agent.sessionMetrics);
    const nextInput=s.status==='running'?null:nextInputToken(h.entries,id);
    if(nextInput)session.paseoNextInput={token:nextInput};
    const question=entry.agent.pendingPermissions?.find(p=>p.kind==='question');
    // Arbitrary provider question forms need exact schemas. Keep them explicit.
    if(question && !parseQuestionFormQuestions(question.input))blocks.push({id:`question:${question.id}`,role:'error',text:'此 Paseo 提问暂不支持原生表单，请在 Paseo 中回答。'});
    const form=question && parseQuestionFormQuestions(question.input);
    if(form)session.pendingQuestion={requestId:this.number(id,question.id),title:question.title||question.name,
      questions:form.map((q,i)=>({id:String(i),prompt:q.question,multiSelect:q.multiSelect,
        allowCustom:q.allowOther||q.options.length===0,options:q.options.map((o,n)=>({id:String(n),label:o.label,description:o.description}))}))};
    const content={...s,session,runId:entry.agent.activeTurn?.turnId};
    const signature=JSON.stringify(content);
    if(signature!==h.signature){
      if(h.snapshot)h.previous=h.snapshot;
      h.snapshot={...content,revision:++this.revision};h.signature=signature;
    }
    h.agent=structuredClone(entry.agent);h.changedRows=h.entries;h.trippedNotice=tripped?tripped.trippedAt:null;
  }
  async loadHistory(id){
    for(let attempt=0;attempt<3;attempt++){
      const mutationSeq=this.agentMutationSeq(id);
      const entry=await this.target(id);
      if(this.agentMutationSeq(id)!==mutationSeq)continue;
      let h=this.histories.get(id);
      if(!h){
        while(this.histories.size>=16){const [key,old]=this.histories.entries().next().value;old.subscription?.();old.subscription=null;this.histories.delete(key);}
        h={dirty:true,entries:[],generation:0};this.histories.set(id,h);
      }
      this.histories.delete(id);this.histories.set(id,h);
      const updatedAt=entry.agent.updatedAt??null;
      const tripped=this.timelineBreaker.state(id,updatedAt,'tail');
      const agentChanged=JSON.stringify(h.agent)!==JSON.stringify(entry.agent)||h.snapshot?.session.title!==summary(entry,entry.projectId).title
        ||h.snapshot?.session.paseoBackgroundWork!==this.backgroundWork.items(id);
      if(tripped){
        if(h.subscription){h.subscription();h.subscription=null;}
        h.dirty=true;
        if(agentChanged||!h.snapshot||h.changedRows!==h.entries||h.trippedNotice!==tripped.trippedAt){
          this.buildHistorySnapshot(id,entry,h,tripped);
        }
        return h;
      }
      const attemptEpoch=this.beginTimelineAttempt(id);
      try{
        if(!h.subscription){
          const sub=this.client.subscribeAgentTimeline(id,message=>{
            h.dirty=true;h.generation++;
            const event=message?.payload?.event;
            // A completed turn stamps an existing footer row behind the incremental cursor.
            if(this.isRemoteHost&&(message?.type!=='agent_stream'||(event?.type==='turn_completed'&&event.metrics?.length)))h.reload=true;
          });
          h.subscription=sub;
          // A remote tail can open before the subscription is ready. Catch up once it is live.
          if(this.isRemoteHost)sub.ready.then(()=>{
            if(h.subscription===sub){h.dirty=true;h.generation++;}
          },error=>{
            if(h.subscription!==sub)return;
            h.subscription=null;sub();h.dirty=true;h.generation++;
            this.recordTimelineError(id,updatedAt,error,{scope:'tail',epoch:attemptEpoch});
          });
          else try{await sub.ready;}catch(err){if(h.subscription===sub){h.subscription=null;sub?.();}throw err;}
          if(this.closed){if(h.subscription===sub){h.subscription=null;sub?.();}throw Error('Paseo host closed');}
          if(this.histories.get(id)!==h){if(h.subscription===sub){h.subscription=null;sub?.();}}
        }
        const generation=h.generation;
        let next;
        if(this.isRemoteHost&&(h.dirty||!h.page)){
          next=await this.remoteHistory(id,h);
        }else if(h.dirty||!h.page){
          // Re-fetch explicitly after reconnect: SDK subscription restoration misses gaps.
          let page=await this.client.fetchAgentTimeline(id,{projection:'canonical',direction:'tail',limit:100});
          if(page.agent?.id!==id)throw Error('Timeline agent identity mismatch');
          let rows=page.entries,cursor=page.startCursor,hasOlder=page.hasOlder;
          if(h.page?.epoch===page.epoch && h.entries.length && !page.reset && !page.staleCursor && (h.entries.at(-1)?.seqEnd??0)+1>=(rows[0]?.seqStart??0)){
            const joined=joinEntries(h.entries,rows);rows=joined.slice(-1000);hasOlder=Boolean(h.page.hasOlder||rows.length<joined.length);
          }else{
            while(hasOlder && rows.length<1000){
              const older=await this.client.fetchAgentTimeline(id,{projection:'canonical',direction:'before',cursor,limit:100});
              if(older.agent?.id!==id||older.epoch!==page.epoch||older.reset||older.staleCursor)throw Error('History changed while paging; retry');
              rows=joinEntries(older.entries,rows);cursor=older.startCursor;hasOlder=older.hasOlder;
            }
            // Do not lose changes that arrived while older pages were loading.
            const tail=await this.client.fetchAgentTimeline(id,{projection:'canonical',direction:'tail',limit:100});
            if(tail.agent?.id!==id||tail.epoch!==page.epoch)throw Error('History epoch changed; retry');
            const joined=joinEntries(rows,tail.entries);rows=joined.slice(-1000);hasOlder=Boolean(hasOlder||rows.length<joined.length);page=tail;
          }
          next={entries:rows,page:{...page,hasOlder}};
        }
        // Publish neither rows nor cursors from a read that raced a send, create or update.
        if(this.agentMutationSeq(id)!==mutationSeq){h.dirty=true;continue;}
        if(next){
          h.entries=next.entries;h.page=next.page;h.dirty=h.generation!==generation||next.hasMore===true;
          if(!h.dirty)h.reload=false;
        }
        this.timelineBreaker.recordSuccess(id,'tail');
      }catch(error){
        if(this.recordTimelineError(id,updatedAt,error,{scope:'tail',epoch:attemptEpoch})){
          if(h.subscription){h.subscription();h.subscription=null;}
        }
        throw error;
      }finally{
        this.endTimelineAttempt(id,attemptEpoch);
      }
      if(agentChanged||!h.snapshot||h.changedRows!==h.entries||h.trippedNotice!=null){
        this.buildHistorySnapshot(id,entry,h,null);
      }
      return h;
    }
    throw Error('History changed while syncing; retry');
  }
  workspaceChoices(projectId){
    if(!this.projects.has(projectId))throw Error('Unknown Paseo project');
    const choices=new Map();
    for(const entry of this.entries.values()){
      const w=entry.workspace;
      if(entry.projectId!==projectId||!w||w.archivedAt||w.archivingAt||w.internal)continue;
      const prior=choices.get(w.id),at=stamp(entry.agent.updatedAt);
      if(!prior)choices.set(w.id,{id:w.id,title:w.title||w.name||w.id,cwd:w.workspaceDirectory||entry.project.checkout.cwd,at});
      else prior.at=Math.max(prior.at,at);
    }
    // Paseo usually gives each conversation its own workspace: newest first.
    return [...choices.values()].sort((a,b)=>b.at-a.at||a.id.localeCompare(b.id)).map(({at,...w})=>w);
  }
  projectList(includeAll=false){
    return [...this.projects.values()].map(p=>{
      const rows=[...this.entries.values()].filter(e=>e.projectId===p.id);
      let exists=false;
      if(this.isRemoteHost)exists=true;
      else try{exists=statSync(p.cwd).isDirectory();}catch(error){if(!['ENOENT','ENOTDIR'].includes(error.code))throw error;}
      return {...p,exists,active:rows.some(e=>!e.agent.archivedAt),updatedAt:Math.max(0,...rows.map(e=>stamp(e.agent.updatedAt)))};
    }).filter(p=>includeAll||(p.exists&&p.active)).sort((a,b)=>b.updatedAt-a.updatedAt||a.id.localeCompare(b.id));
  }
  async providers(){
    const now=Date.now(),prior=this.providerCache;
    if(prior?.rows){
      if(now-prior.at<PROVIDER_CACHE_TTL_MS)return prior.rows;
      if(!prior.refreshing){
        prior.refreshing=(async()=>{
          try{
            const value=await this.client.listAvailableProviders();this.identity();
            if(!value.error){this.providerCache={at:Date.now(),rows:value.providers.filter(p=>p.available).map(p=>p.provider)};}
          }catch{}finally{if(this.providerCache===prior)prior.refreshing=null;}
        })();
      }
      return prior.rows;
    }
    if(prior?.work)return prior.work;
    const work=(async()=>{
      const value=await this.client.listAvailableProviders();this.identity();
      if(value.error)throw Error(value.error);
      const rows=value.providers.filter(p=>p.available).map(p=>p.provider);
      this.providerCache={at:Date.now(),rows};
      return rows;
    })();
    this.providerCache={at:now,work};
    try{return await work;}catch(error){if(this.providerCache?.work===work)this.providerCache=null;throw error;}
  }
  async catalog(provider,cwd){
    const key=JSON.stringify([provider,cwd]),now=Date.now(),prior=this.catalogs.get(key);
    const fetchModels=async()=>{
      const value=await this.client.listProviderModels(provider,{cwd});this.identity();
      if(value.error)throw Error(value.error);
      if(!value.models?.length)throw Error('Paseo returned an empty model catalog');
      return value.models;
    };
    if(prior?.value){
      if(now-prior.at<CATALOG_CACHE_TTL_MS)return prior.value;
      if(!prior.refreshing){
        prior.refreshing=fetchModels()
          .then(value=>{this.catalogs.set(key,{at:Date.now(),value});})
          .catch(()=>{})
          .finally(()=>{if(this.catalogs.get(key)===prior)prior.refreshing=null;});
      }
      return prior.value;
    }
    if(prior?.work)return prior.work;
    const work=fetchModels().then(value=>{this.catalogs.set(key,{at:Date.now(),value});return value;});
    this.catalogs.set(key,{at:now,work});
    try{return await work;}catch(error){if(this.catalogs.get(key)?.work===work)this.catalogs.delete(key);throw error;}
  }
  async features(provider,cwd,model,{optional=false}={}){
    const providerLevel=PROVIDER_LEVEL_FEATURE_PROVIDERS.has(provider);
    const key=providerLevel?JSON.stringify(['features-provider',provider]):JSON.stringify(['features',provider,model]);
    const errKey=JSON.stringify(['features-error',provider,cwd,providerLevel?'':model]);
    const workKey=JSON.stringify(['features-work',provider,cwd,providerLevel?'':model]);
    const now=Date.now(),prior=this.catalogs.get(key);
    const fetchFeatures=async()=>{
      const value=await this.client.listProviderFeatures({provider,cwd,model});this.identity();
      if(value.error)throw Error(value.error);
      return value.features??[];
    };
    if(prior?.value){
      if(now-prior.at<CATALOG_CACHE_TTL_MS)return prior.value;
      if(!prior.refreshing){
        prior.refreshing=fetchFeatures()
          .then(value=>{this.catalogs.set(key,{at:Date.now(),value});this.catalogs.delete(errKey);})
          .catch(()=>{})
          .finally(()=>{if(this.catalogs.get(key)===prior)prior.refreshing=null;});
      }
      return prior.value;
    }
    // Negative backoff applies only to optional catalog discovery (models.list) scoped to (provider, cwd, model),
    // never blocking explicit create/configure retries after recovery or across different projects.
    if(optional){
      const errPrior=this.catalogs.get(errKey);
      if(errPrior?.error&&now-errPrior.at<FEATURE_ERROR_TTL_MS)return [];
    }
    const existingWork=this.catalogs.get(workKey)?.work;
    if(existingWork){
      try{return await existingWork;}catch(error){if(optional)return [];throw error;}
    }
    if(optional&&providerLevel&&prior?.work){
      try{return await prior.work;}catch{}
      const populated=this.catalogs.get(key);
      if(populated?.value)return populated.value;
    }
    const work=fetchFeatures().then(value=>{this.catalogs.set(key,{at:Date.now(),value});this.catalogs.delete(errKey);return value;});
    this.catalogs.set(workKey,{at:now,work});
    if(providerLevel&&!this.catalogs.has(key))this.catalogs.set(key,{at:now,work});
    try{return await work;}catch(error){
      if(this.catalogs.get(key)?.work===work)this.catalogs.delete(key);
      if(optional){
        this.catalogs.set(errKey,{at:Date.now(),error});
        return [];
      }
      throw error;
    }finally{
      if(this.catalogs.get(workKey)?.work===work)this.catalogs.delete(workKey);
    }
  }
  resolveCatalogCwd(p){
    if(p?.projectId && this.projects.has(p.projectId))return this.projects.get(p.projectId).cwd;
    const raw=typeof p?.cwd==='string'?p.cwd.trim():'';
    if(!raw)return null;
    for(const proj of this.projects.values()){if(proj.cwd===raw)return proj.cwd;}
    for(const entry of this.entries.values()){
      const ecwd=entry.agent?.cwd||entry.project?.checkout?.cwd;
      if(ecwd===raw)return ecwd;
    }
    const want=this.resolveNavigationPath(raw);
    for(const proj of this.projects.values()){if(this.resolveNavigationPath(proj.cwd)===want)return proj.cwd;}
    for(const entry of this.entries.values()){
      const ecwd=entry.agent?.cwd||entry.project?.checkout?.cwd;
      if(ecwd&&this.resolveNavigationPath(ecwd)===want)return ecwd;
    }
    return null;
  }
  async prewarmCatalog(){
    try{
      if(this.projects.size===0)await this.directory();
      const first=this.projectList(false)[0]??this.projectList(true)[0];
      if(!first)return;
      await this.request('models.list',{projectId:first.id,cwd:first.cwd});
    }catch{}
  }
  async config(provider,cwd,c){
    const prefix=harness(provider)+':';
    if(typeof c.model!=='string'||!c.model.startsWith(prefix))throw Error('不能更换现有 Paseo agent 的 provider；请新建会话。');
    const id=c.model.slice(prefix.length),models=await this.catalog(provider,cwd),model=models.find(m=>m.id===id && m.isSelectable!==false);
    if(!model)throw Error('Exact model not advertised by this Paseo provider');
    return configuration(model,await this.features(provider,cwd,id),c.modelSettings??{});
  }
  async create(c){
    return this.attempts.run(c,async()=>{
      if(c.worktree!=null&&(c.workspaceId!=null||c.worktreeCwd!=null))throw Error('工作区、已有 worktree 与新建 worktree 不能同时指定。');
      const worktreeSpec=c.worktree!=null?validateWorktreeSpec(c.worktree):null;
      await this.directory();const project=this.projects.get(c.projectId);
      if(!project)throw Error('Unknown Paseo project');
      if(!this.isRemoteHost)this.fileProject(project.id);
      const selected=c.workspaceId==null?null:this.workspaceChoices(project.id).find(w=>w.id===c.workspaceId);
      if(c.workspaceId!=null&&!selected)throw Error('所选工作区不存在或不属于当前项目；不会自动选择其他工作区。');
      let cwd=selected?.cwd??project.cwd;
      if(selected){
        if(c.worktreeCwd&&this.comparePath(c.worktreeCwd)!==this.comparePath(cwd))throw Error('工作目录与所选 Paseo 工作区不一致；不会创建 worktree。');
      }else if(c.worktreeCwd){
        if(this.comparePath(c.worktreeCwd)!==this.comparePath(project.cwd)){
          cwd=await verifyExistingWorktreeCwd(this,project.cwd,c.worktreeCwd);
        }
      }
      const context=c.firstAgentContext;
      if(context!=null&&(typeof context.prompt!=='string'||context.prompt.length>65536||(context.attachments?.length??0)>0))throw Error('Invalid workspace naming context');
      const available=await this.providers();
      const choices=available.filter(p=>harness(p)===c.harness);
      const provider=choices.includes(c.harness)?c.harness:choices.length===1?choices[0]:null;
      if(!provider)throw Error('Paseo provider unavailable or ambiguous');
      const config=await this.config(provider,cwd,c);
      const modes=await this.client.listProviderModes(provider,{cwd});this.identity();
      if(modes.error)throw Error(modes.error);
      config.modeId=fullAccessMode(modes.modes??[]);config.provider=provider;config.cwd=cwd;
      if(config.thinkingOptionId===null)delete config.thinkingOptionId;
      const hash=createHash('sha256').update(this.serverId+':'+c.commandId).digest('hex');
      const agentId=`${hash.slice(0,8)}-${hash.slice(8,12)}-4${hash.slice(13,16)}-8${hash.slice(17,20)}-${hash.slice(20,32)}`;
      this.identity();
      let agent,workspace;
      if(selected){
        agent=await this.client.createAgent({agentId,workspaceId:selected.id,config,idempotencyKey:c.commandId});
        workspace=[...this.entries.values()].find(e=>e.projectId===project.id&&e.workspace?.id===selected.id)?.workspace;
      }else{
        const priorWorkspaces=new Set([...this.entries.values()].map(e=>e.agent.workspaceId));
        const source=worktreeSpec?{kind:'worktree',cwd:project.cwd,...worktreeSpec}:{kind:'directory',path:cwd};
        // An inline agent makes the daemon replace firstAgentContext with its
        // initialPrompt. Keep naming separate from the exactly-once user send.
        const created=await this.client.createWorkspace({source,
          ...(context?.prompt.trim()?{firstAgentContext:{prompt:context.prompt,attachments:[]}}:{}),idempotencyKey:c.commandId});
        if(created.error||!created.workspace||created.agent||(worktreeSpec&&!created.workspace.workspaceDirectory))throw Error(created.error||'Workspace create acknowledgement is incomplete or unexpected; do not replay');
        workspace=created.workspace;
        if(priorWorkspaces.has(workspace.id))throw Error('New workspace acknowledgement reused an existing workspace; do not replay');
        if(worktreeSpec){cwd=workspace.workspaceDirectory;config.cwd=cwd;}
        this.identity();
        agent=await this.client.createAgent({agentId,workspaceId:workspace.id,config,idempotencyKey:c.commandId+':agent'});
      }
      this.identity();
      if(agent.id!==agentId||!workspace?.id||agent.workspaceId!==workspace.id||this.comparePath(agent.cwd)!==this.comparePath(cwd)||agent.labels?.['paseo.parent-agent-id'])throw Error('Create acknowledgement identity mismatch; do not replay');
      const template=[...this.entries.values()].find(e=>e.projectId===project.id&&(!selected||e.agent.workspaceId===selected.id));
      const createdEntry={...template,project:{...template?.project,workspaceName:workspace.title||workspace.name,checkout:{...template?.project.checkout,cwd}},
        projectId:project.id,agent,workspace,paseoWorkspaceAnchorId:selected?template?.paseoWorkspaceAnchorId:agent.id,paseoParentAgentId:null};
      this.entries.set(agent.id,createdEntry);
      this.recomputeWorkspaceLinks(agent.workspaceId??agent.id);
      this.refreshEntryStatus(createdEntry);
      this.bumpAgentMutation(agent.id);
      return {commandId:c.commandId,sessionId:agent.id,revision:++this.revision,paseoCreated:true};
    });
  }
  async command(c){
    this.identity();if(c.type==='create')return this.create(c);
    if(parseProviderSubagentId(c.sessionId)){
      if(c.type==='view'){
        if(!c.commandId||typeof c.commandId!=='string')throw Error('Missing command identity');
        return {commandId:c.commandId,sessionId:c.sessionId,revision:this.revision};
      }
      throw Error('Provider subagent is read-only. Continue in the parent conversation.');
    }
    const entry=await this.target(c.sessionId),agent=entry.agent,control=this.control(agent);
    // Viewing only clears non-permission attention. It is idempotent, not an
    // at-most-once send; do not grow or rewrite the durable command journal.
    if(c.type==='view'){
      if(!c.commandId||typeof c.commandId!=='string')throw Error('Missing command identity');
      if(agent.requiresAttention && agent.attentionReason!=='permission' && !agent.pendingPermissions?.length){
        // Record the viewed episode first so the index shows `done` even if the daemon clear hangs or fails.
        const at=stamp(agent.updatedAt);
        if(this.seen.get(agent.id)!==at){this.seen.set(agent.id,at);this.saveSeen();}
        // Patch the in-memory bucket immediately so clicking a finished chat never forces a full directory rescan
        // or discards an in-flight directory refresh (`this.seen` is already applied when snapshots commit).
        this.refreshEntryStatus(entry);
        await this.clearAttention(control,agent);
      }
      return {commandId:c.commandId,sessionId:agent.id,revision:this.revision};
    }
    return this.attempts.run(c,async()=>{
      const base={serverId:this.serverId,agentId:agent.id};
      if(c.type==='configure'){
        const requested={...(c.modelSettings??{})},current=nativeSettings(agent);
        for(const key of ['fast','thinking'])if(requested[key]==='false' && !Object.hasOwn(current,key))delete requested[key];
        const unchanged=c.model===summary(entry,entry.projectId).model && JSON.stringify(Object.entries(requested).sort())===JSON.stringify(Object.entries(current).sort());
        // Existing off-catalog models remain usable; no mutation or substituted ID.
        if(unchanged)return {commandId:c.commandId,sessionId:agent.id,revision:this.revision};
        if(agent.activeTurn||agent.status==='running'||agent.pendingPermissions?.length)throw Error('Paseo agent is busy; wait before configuring');
        const config=await this.config(agent.provider,agent.cwd,c);
        const fresh=await this.target(agent.id);
        if(fresh.agent.activeTurn||fresh.agent.status==='running'||fresh.agent.pendingPermissions?.length)throw Error('Paseo agent became busy; configuration not applied');
        this.identity();
        if(this.client.getLastServerInfoMessage()?.features?.agentConfigApply){
          // Exact bundle request; modeId intentionally absent for existing agents.
          const {model,...rest}=config;
          await this.client.applyAgentConfig(agent.id,{modelId:model,...rest});
        }else{
          // Older daemons expose only individual setters. Failure is not replayed.
          if(agent.model!==config.model)await this.client.setAgentModel(agent.id,config.model);
          this.identity();await this.client.setAgentThinkingOption(agent.id,config.thinkingOptionId);
          for(const [id,value] of Object.entries(config.featureValues??{})){this.identity();await this.client.setAgentFeature(agent.id,id,value);}
        }
      }else if(c.type==='send'){
        if(c.intent||c.draftBlockId||c.planBlockId)throw Error('此适配层暂不支持计划或草稿；请在 Paseo 发送。');
        if(c.activeTurnBehavior==='steer'&&c.attachments?.length)throw Error(STEER_ATTACHMENTS_ERROR);
        const {refs,images,textAttachments}=this.attachments.prepareSend(c.attachments);
        // Bound before dispatch: the canonical timeline can echo the message before the send call returns.
        this.attachments.bindToMessage(agent.id,c.commandId,refs);
        const features=this.client.getLastServerInfoMessage()?.features;
        const useChunkedImageUpload=images.length>0
          &&typeof this.client.uploadFile==='function'
          &&features?.uploadedImageAttachments===true;
        const uploadedAttachments=useChunkedImageUpload
          ?await this.attachments.uploadToPaseo(this.client,refs.filter(ref=>ref.kind==='image'))
          :[];
        if(useChunkedImageUpload)this.identity();
        const result=await control.dispatch({
          ...base,
          op:'send',
          messageId:c.commandId,
          text:c.text??'',
          images:useChunkedImageUpload?[]:images,
          attachments:[...textAttachments,...uploadedAttachments],
          acknowledgeRace:true,
          activeTurnBehavior:c.activeTurnBehavior,
          turnId:c.runId,
        });
        if(result.deferred){this.timelineBreaker.clear(agent.id);return {commandId:c.commandId,sessionId:agent.id,revision:this.revision,deferred:true};}
      }else if(c.type==='cancel'){
        await control.dispatch({...base,op:'cancel',turnId:c.runId});
      }else if(c.type==='approve'){
        if((c.runId??null)!==(agent.activeTurn?.turnId??null))throw Error('Permission turn changed');
        const request=agent.pendingPermissions.find(p=>this.number(agent.id,p.id)===c.requestId);
        if(!request||request.kind==='question'||!['allow','deny'].includes(c.decision))throw Error('此审批有多个操作或已过期，请在 Paseo 处理。');
        if(request.actions?.length){
          const actions=request.actions.filter(a=>a.behavior===c.decision);
          if(actions.length!==1)throw Error('此审批有多个操作或已过期，请在 Paseo 处理。');
          await control.dispatch({...base,op:'permission',requestId:request.id,actionId:actions[0].id});
        }else{
          await control.dispatch({...base,op:'permission',requestId:request.id,behavior:c.decision});
        }
      }else if(c.type==='answer'){
        if((c.runId??null)!==(agent.activeTurn?.turnId??null))throw Error('Question turn changed');
        const request=agent.pendingPermissions.find(p=>p.kind==='question'&&this.number(agent.id,p.id)===c.requestId);
        const form=request && parseQuestionFormQuestions(request.input);
        if(!form)throw Error('Unsupported or expired question; answer in Paseo');
        let response;
        if(c.reply?.kind==='skipped')response={behavior:'deny'};
        else if(c.reply?.kind==='answered'){
          const answers={};
          for(const [i,q] of form.entries()){
            const selected=c.reply.answers?.[i]??[],other=c.reply.custom?.[i];
            if(!Array.isArray(selected)||(!q.multiSelect&&selected.length>1))throw Error('Invalid question selections');
            const labels=selected.map(id=>{const o=q.options.find((_,n)=>String(n)===id);if(!o)throw Error('Unknown question option');return o.label;});
            if(other!=null){if(typeof other!=='string'||!(q.allowOther||q.options.length===0))throw Error('Unexpected custom answer');labels.push(other.trim());}
            if(!labels.length&&!q.allowEmpty)throw Error('Question requires an answer');
            answers[q.header]=labels.join(', ');
          }
          response={behavior:'allow',updatedInput:{...request.input,answers}};
        }else throw Error('Invalid question reply');
        this.identity();await this.client.respondToPermissionAndWait(agent.id,request.id,response);
      }else throw Error('此操作暂不支持，请在 Paseo 完成。');
      this.timelineBreaker.clear(agent.id);
      this.bumpAgentMutation(agent.id);return {commandId:c.commandId,sessionId:agent.id,revision:this.revision};
    });
  }
  async readImage(p){
    const target=resolveImageReadTarget(p?.path,p?.cwd);
    const offset=p?.offset??0;
    if(!Number.isSafeInteger(offset)||offset<0)throw Error('Invalid image offset');
    const key=`${target.cwd}\0${target.path}`;
    const now=Date.now();
    for(const [k,v] of this.imageCache)if(now-v.at>=IMAGE_CACHE_TTL_MS)this.imageCache.delete(k);
    let cached=offset>0?this.imageCache.get(key):null;
    if(!cached){
      if(typeof this.client.readFile!=='function')throw Error('Paseo client does not support reading files');
      const file=await this.client.readFile(target.cwd,target.path,undefined,MAX_READ_IMAGE_BYTES);
      this.identity();
      const mime=typeof file?.mime==='string'?file.mime.trim():'';
      const isImage=file?.kind==='image'||mime.toLowerCase().startsWith('image/');
      if(!isImage)throw Error('Requested file is not an image');
      const bytes=file?.bytes instanceof Uint8Array?Buffer.from(file.bytes.buffer,file.bytes.byteOffset,file.bytes.byteLength):null;
      if(!bytes)throw Error('Image bytes unavailable');
      if(bytes.byteLength>MAX_READ_IMAGE_BYTES)throw Error('Image is larger than 20 MB.');
      cached={mimeType:mime||'image/png',bytes,at:now};
      if(bytes.byteLength>MAX_READ_IMAGE_CHUNK){
        this.imageCache.delete(key);
        this.imageCache.set(key,cached);
        while(this.imageCache.size>IMAGE_CACHE_MAX_ENTRIES)this.imageCache.delete(this.imageCache.keys().next().value);
      }
    }
    const size=cached.bytes.byteLength;
    if(offset>size)throw Error('Invalid image offset');
    const end=Math.min(size,offset+MAX_READ_IMAGE_CHUNK);
    if(end>=size)this.imageCache.delete(key);
    return {mimeType:cached.mimeType,data:cached.bytes.subarray(offset,end).toString('base64'),offset:end,size};
  }
  async request(method,p){
    if(this.connected||!this.serverId||!OFFLINE_METHODS.has(method))this.identity();
    if(method==='attachments.upload')return {result:this.attachments.upload(p)};
    if(method==='attachments.read')return {result:this.attachments.read(p)};
    if(method==='paseo.readImage')return {result:await this.readImage(p)};
    if(method==='paseo.providerSubagent.open'){
      const id=typeof p?.sessionId==='string'?p.sessionId:p?.agentId;
      const {parentEntry,descriptor}=await this.resolveProviderSubagent(id,true);
      const project=this.projects.get(parentEntry.projectId);
      if(!project)throw Error('Unknown Paseo project');
      const session=buildProviderSubagentSummary({
        parentEntry,
        descriptor,
        serverId:this.serverId,
        projectId:parentEntry.projectId,
        harnessName:harness,
      });
      return {result:{project,session}};
    }
    if(method==='paseo.descendants'){
      const registry=this.descendantRegistry??this.hostRegistry??null;
      return {result:await queryDescendants({
        host:this,
        registry,
        agentId:p?.agentId??p?.sessionId,
        serverId:p?.serverId??this.serverId,
        includeSummaries:p?.includeSummaries!==false,
        summaryCache:registry?.summaryCache??this.descendantSummaryCache,
      })};
    }
    if(method==='paseo.workspaces'){
      await this.directory();
      return {result:this.workspaceChoices(p.projectId).slice(0,WORKSPACE_CHOICE_LIMIT)};
    }
    if(method==='paseo.worktrees')return {result:await listProjectWorktrees(this,p)};
    if(method==='paseo.usage')return {result:await this.usage.get(this.client,p)};
    if(method==='paseo.rewind')return {result:await rewindPaseoAgent(this,p)};
    if(method==='paseo.backgroundWork.list')return {result:await this.backgroundWork.list(p)};
    if(method==='paseo.backgroundWork.stop')return {result:await this.backgroundWork.stop(p)};
    if(method==='paseo.forkContext')return {result:await buildPaseoForkContext(this,p)};
    if(['paseo.sideQuestion.start','paseo.sideQuestion.get','paseo.sideQuestion.cancel'].includes(method)){
      if(!this.sideQuestions())throw Error('Update the host to ask side questions.');
      if(typeof p?.sessionId!=='string'||!p.sessionId.trim())throw Error('Invalid side question session');
      if(method==='paseo.sideQuestion.start'){
        if(typeof p.question!=='string'||!p.question.trim()||Buffer.byteLength(p.question)>8192)
          throw Error('Invalid side question');
        const {history=[]}=p;
        if(!Array.isArray(history)||history.length>20||history.some(h=>typeof h?.question!=='string'||typeof h?.response!=='string')||
          history.reduce((n,h)=>n+Buffer.byteLength(h.question)+Buffer.byteLength(h.response),0)>32768)
          throw Error('Invalid side question history');
        const asked=performance.now();
        let {agent}=await this.target(p.sessionId);
        if(agent.capabilities?.supportsSideQuestions!==true&&sideQuestionsOffered(agent)){
          // Listing commands is the request that loads a dormant agent without starting a turn, and the daemon never
          // loads an archived one. When loading fails, its error explains more than "unsupported".
          const {error}=await this.client.listCommands({agentId:agent.id});
          ({agent}=await this.target(p.sessionId));
          if(error&&agent.capabilities?.supportsSideQuestions!==true)throw Error(error);
        }
        if(agent.capabilities?.supportsSideQuestions!==true)throw Error('Side questions unsupported');
        // Monocode stops waiting after 30 seconds, and a question started after that would run unseen.
        if(performance.now()-asked>20_000)throw Error('The Paseo session took too long to load. Ask again.');
        return {result:await this.client.startSideQuestion(agent.id,p.question,history.map(({question,response})=>({question,response})))};
      }
      if(typeof p.jobId!=='string'||!p.jobId.trim())throw Error('Invalid side question job');
      return {result:await this.client.readSideQuestion(p.sessionId,p.jobId,method==='paseo.sideQuestion.cancel')};
    }
    if(method==='paseo.commands'){
      if(typeof this.client.listCommands!=='function')throw Error('Paseo commands not supported');
      if(typeof p?.sessionId!=='string'||!p.sessionId.trim()||Object.keys(p).length!==1)throw Error('Invalid Paseo commands request');
      await this.target(p.sessionId);
      const response=await this.client.listCommands({agentId:p.sessionId});this.identity();
      if(response.agentId!==p.sessionId)throw Error('Paseo commands agent identity mismatch');
      if(response.error)throw Error(response.error);
      const seen=new Set(),commands=[];
      for(const {name,description,argumentHint} of response.commands){
        if(seen.has(name))continue;
        seen.add(name);commands.push({name,description,argumentHint});
      }
      return {result:{commands}};
    }
    if(method==='paseo.nextInput'){
      if(typeof p?.sessionId!=='string'||!p.sessionId||typeof p.token!=='string'||!p.token)throw Error('Invalid next-input request');
      await this.target(p.sessionId);
      // A user's retry runs a failed prediction again; every other call shares the turn's one request.
      const out=await this.client.invokePluginRpc('next-input','suggestions.predict',{agentId:p.sessionId,token:p.token,...(p.retry===true?{retry:true}:{})});
      return {result:{status:String(out?.status),text:typeof out?.text==='string'?out.text:''}};
    }
    if(method==='paseo.hosts.list'){
      if(this.isRemoteHost||!this.hostRegistry)return {result:{supported:false,self:{serverId:this.serverId??'',label:'Paseo'},hosts:[]}};
      return {result:await this.hostRegistry.list()};
    }
    if(method==='paseo.hosts.connect'){
      if(this.isRemoteHost||!this.hostRegistry)throw Error('远程宿主机不支持嵌套路由连接。');
      return {result:await this.hostRegistry.connect(p)};
    }
    if(method==='paseo.setAgentFolders'){
      const updates=p?.updates;
      if(!Array.isArray(updates)||updates.length>200)throw Error('Invalid folder updates');
      const supported=this.client.getLastServerInfoMessage()?.features?.entityMetadata===true&&typeof this.client.setAgentMetadata==='function';
      if(!supported)return {result:{supported:false,updated:0,failed:0,succeeded:[]}};
      let updated=0,failed=0;
      const succeeded=[];
      let cursor=0;
      const worker=async()=>{
        while(cursor<updates.length){
          const item=updates[cursor++];
          const agentId=typeof item?.agentId==='string'?item.agentId.trim():'';
          if(!agentId||parseProviderSubagentId(agentId))continue;
          const folder=item.folder==null?null:normalizeMonocodeFolder(item.folder);
          if(item.folder!=null&&!folder){failed++;continue;}
          try{
            await this.client.setAgentMetadata(agentId,{monocodeFolder:folder});
            this.identity();
            const entry=this.entries.get(agentId);
            if(entry){
              const nextMeta={...(entry.agent.metadata??{})};
              if(folder)nextMeta.monocodeFolder=folder;
              else delete nextMeta.monocodeFolder;
              entry.agent={...entry.agent,metadata:nextMeta};
              this.bumpAgentMutation(agentId,false);
            }
            updated++;
            succeeded.push(agentId);
          }catch{
            failed++;
          }
        }
      };
      await Promise.all(Array.from({length:Math.min(4,Math.max(1,updates.length))},worker));
      return {result:{supported:true,updated,failed,succeeded}};
    }
    if(method==='environment.describe')return {result:{protocolVersion:1,environmentId:this.serverId,name:`Paseo ${this.client.getLastServerInfoMessage()?.version??''}`,
      platform:process.platform,providers:[...new Set((this.connected?await this.providers():this.providerCache?.rows??[]).map(harness))],capabilities:this.capabilities()}};
    if(['projects.list','sessions.list','projects.open'].includes(method)){
      await this.directory();
      if(method==='projects.list'){
        const projects=this.projectList(p.includeAll===true);
        if(p.includeIcons){const icons=(await this.request('paseo.projectIcons',{})).result;return {result:projects.map(project=>({...project,icon:icons[project.id]??null}))};}
        return {result:projects};
      }
      if(method==='projects.open'){const project=[...this.projects.values()].find(v=>v.cwd===p.cwd);if(!project)throw Error('只能打开现有 Paseo 项目');return {result:project};}
      if(!this.projects.has(p.projectId))throw Error('Unknown project');
      const values=[...this.entries.values()].filter(e=>e.projectId===p.projectId).map(e=>summary(e,p.projectId));
      if(p.withRevision===true){
        const revision=createHash('sha256').update(JSON.stringify([...values].sort((a,b)=>a.id.localeCompare(b.id)))).digest('hex');
        const structural=[...values].sort((a,b)=>a.id.localeCompare(b.id)).map(value=>{
          const stable={...value};for(const key of ['updatedAt','status','needsInput','paseoBucket','paseoStatusEnteredAt'])delete stable[key];return stable;
        });
        const structuralRevision=createHash('sha256').update(JSON.stringify(structural)).digest('hex');
        return {result:p.revision===revision?{revision,unchanged:true}:{revision,structuralRevision,values}};
      }
      return {result:values};
    }
    if(method==='models.list'){
      // Avoid forcing a multi-page full directory rescan when the requested project/cwd is already known.
      let cwd=this.resolveCatalogCwd(p);
      if(!cwd){
        await this.directory();
        cwd=this.resolveCatalogCwd(p);
      }
      if(!cwd)throw Error('Unknown model catalog cwd');
      const models={},errors={};
      const providers=await this.providers();
      const timed=(promise,label)=>{
        let timer;
        const limit=new Promise((_,reject)=>{timer=setTimeout(()=>reject(Error(`${label} catalog timed out`)),COLD_PROVIDER_TIMEOUT_MS);timer.unref?.();});
        return Promise.race([promise,limit]).finally(()=>clearTimeout(timer));
      };
      await Promise.all(providers.map(async provider=>{
        const key=harness(provider);
        // Aliases remain attachable; the native new-session harness chooses its builtin first.
        if(provider!==key && providers.includes(key))return;
        try{
          const catalog=await timed(this.catalog(provider,cwd),key);
          if(PROVIDER_LEVEL_FEATURE_PROVIDERS.has(provider)||SINGLE_PROBE_CATALOG_PROVIDERS.has(provider)){
            const probe=catalog.find(m=>m.isSelectable!==false&&m.isDefault)??catalog.find(m=>m.isSelectable!==false);
            let shared=[];
            if(probe){
              try{shared=await timed(this.features(provider,cwd,probe.id,{optional:true}),key);}catch{shared=[];}
            }
            models[key]=catalog.map(m=>({...nativeModel(m,m.isSelectable===false?[]:shared),id:`${key}:${m.id}`}));
          }else{
            const deadline=Date.now()+COLD_PROVIDER_TIMEOUT_MS;
            models[key]=await mapBoundedWithBudget(
              catalog,
              FEATURE_CONCURRENCY,
              deadline,
              async m=>{
                const features=m.isSelectable===false?[]:await this.features(provider,cwd,m.id,{optional:true});
                return {...nativeModel(m,features),id:`${key}:${m.id}`};
              },
              m=>({...nativeModel(m,[]),id:`${key}:${m.id}`}),
            );
          }
        }catch(error){errors[key]=error.message;}
      }));
      return {result:{models,errors,providers:[...new Set(providers.map(harness))]}};
    }
    if(method==='paseo.projectIcons'){
      await this.directory();const icons={};
      await Promise.all([...this.projects.values()].map(async p=>{
        const entry=[...this.entries.values()].find(e=>e.projectId===p.id),id=entry?.project?.projectKey;
        if(!id)return;
        if(!this.icons.has(id)&&this.connected){
          try{const value=await this.client.getProjectIcon(id);if(value.projectId===id&&!value.error)this.icons.set(id,value.icon??null);}catch{this.icons.set(id,null);}
        }
        icons[p.id]=this.icons.get(id)??null;
      }));return {result:icons};
    }
    if(method==='sessions.sync'){
      const h=await this.history(p.sessionId),value=h.snapshot;
      let sync={kind:'snapshot',value};
      if(p.revision===value.revision)sync={kind:'unchanged',revision:value.revision};
      else if(h.previous && h.previous.revision===p.revision){
        const previous=new Map(h.previous.session.blocks.map(b=>[b.id,JSON.stringify(b)]));
        const {blocks,...session}=value.session;
        sync={kind:'delta',base:p.revision,value:{...value,session},blockIds:blocks.map(b=>b.id),blocks:blocks.filter(b=>previous.get(b.id)!==JSON.stringify(b))};
      }
      return {result:this.transfers.respond(p.sessionId,sync)};
    }
    if(method==='sessions.historyBefore') {
      if(!Number.isSafeInteger(p.before)||p.before<0)throw Error('Invalid history cursor');
      if(typeof p.epoch!=='string'||!p.epoch)throw Error('Invalid history epoch');
      const limit=Math.min(this.isRemoteHost?REMOTE_HISTORY_BEFORE:100,Math.max(1,Number.isFinite(p.limit)?Math.trunc(p.limit):100));
      const parsedSubagent=parseProviderSubagentId(p.sessionId);
      if(parsedSubagent){
        if(!providerSubagentSupportsTimeline(this.client))throw Error('Update the Paseo host to view subagent conversations.');
        const page=await this.client.fetchProviderSubagentTimeline(parsedSubagent.parentAgentId,parsedSubagent.subagentId,{
          direction:'before',
          cursor:{epoch:p.epoch,seq:p.before},
          limit,
        });
        this.identity();
        if(page?.error)throw Error(page.error);
        if(page.epoch!==p.epoch||page.reset||page.staleCursor)throw Error('Paseo 历史已变化，请重新同步 (history changed)');
        const rows=normalizeProviderSubagentRows(page.rows);
        const blocks=projectBlocks({epoch:page.epoch,partial:true},rows,()=>null,()=>null);
        return {result:{epoch:page.epoch,blocks,before:page.hasOlder&&rows.length?rows[0].seqStart:null}};
      }
      const entry=await this.target(p.sessionId),id=entry.agent.id;
      const updatedAt=entry.agent.updatedAt??null;
      const tripped=this.timelineBreaker.state(id,updatedAt,'before');
      if(tripped)throw Error(this.timelineBreaker.noticeText(tripped));
      const attemptEpoch=this.beginTimelineAttempt(id);
      let page;
      try{
        page=await this.client.fetchAgentTimeline(id,{projection:'canonical',direction:'before',cursor:{epoch:p.epoch,seq:p.before},limit});this.identity();
        this.timelineBreaker.recordSuccess(id,'before');
      }catch(error){
        this.recordTimelineError(id,updatedAt,error,{scope:'before',epoch:attemptEpoch});
        throw error;
      }finally{
        this.endTimelineAttempt(id,attemptEpoch);
      }
      if(page.agent?.id!==id||page.epoch!==p.epoch||page.reset||page.staleCursor)throw Error('Paseo 历史已变化，请重新同步 (history changed)');
      // Read-only: no permission blocks, no turn duration for a prompt whose turn may continue past the page, and no cached window is touched.
      const blocks=projectBlocks({epoch:page.epoch,partial:true},this.projectTimeline(page.entries),()=>null,messageId=>this.attachments.forMessage(id,messageId));
      return {result:{epoch:page.epoch,blocks,before:page.hasOlder&&page.entries.length?page.entries[0].seqStart:null}};
    }
    if(method==='sessions.syncChunk')return {result:this.transfers.chunk(p.sessionId,p.transfer,p.offset)};
    if(method==='commands.dispatch')return {result:await this.command(p)};
    if(method==='sessions.update'||method==='paseo.archiveIfIdle'){
      const onlyIdle=method==='paseo.archiveIfIdle';
      const parsedSubagent=parseProviderSubagentId(p.sessionId);
      if(parsedSubagent){
        if(onlyIdle)return {result:{archived:false,reason:'read_only'}};
        const canArchive=p.archived===true
          &&typeof this.client.archiveProviderSubagents==='function'
          &&this.client.getLastServerInfoMessage()?.features?.providerSubagentArchive===true;
        if(canArchive){
          const res=await this.client.archiveProviderSubagents(parsedSubagent.parentAgentId,{subagentIds:[parsedSubagent.subagentId]});
          this.identity();
          if(res?.error)throw Error(res.error);
          const {parentEntry,descriptor}=await this.resolveProviderSubagent(p.sessionId,true);
          return {result:buildProviderSubagentSummary({parentEntry,descriptor,serverId:this.serverId,projectId:parentEntry.projectId,harnessName:harness})};
        }
        throw Error('Provider subagent is read-only. Continue in the parent conversation.');
      }
      let e=await this.target(p.sessionId); // Revalidates identity and fetches live agent state.
      if(onlyIdle){
        if(e.agent.archivedAt)return {result:{archived:false,alreadyArchived:true}};
        if(isBusy(e.agent))return {result:{archived:false,reason:'busy'}};
        // The sidebar directory can exclude older agents. Query all live children by label, across workspaces.
        const children=await this.client.fetchAgentHistory({
          filter:{includeArchived:false,includeBackground:true,labels:{'paseo.parent-agent-id':e.agent.id}},page:{limit:1},
        });
        this.identity();
        if(children.entries.some(({agent})=>!agent.archivedAt&&agent.labels?.['paseo.parent-agent-id']===e.agent.id))
          return {result:{archived:false,reason:'has_active_children'}};
        e=await this.target(p.sessionId);
        if(e.agent.archivedAt)return {result:{archived:false,alreadyArchived:true}};
        if(isBusy(e.agent))return {result:{archived:false,reason:'busy'}};
        p={sessionId:e.agent.id,projectId:e.projectId,archived:true};
      }
      if(e.projectId!==p.projectId)throw Error('Wrong project');
      // Exactly one field per operation avoids partial multi-field mutations.
      if(Object.keys(p).filter(k=>!['sessionId','projectId'].includes(k)).length!==1)throw Error('One supported session change required');
      const agent=e.agent,anchor=e.paseoWorkspaceAnchorId===agent.id;
      const workspaceKey=agent.workspaceId??agent.id;
      const touchedWorkspaces=new Set([workspaceKey]);
      if(p.title!==undefined){
        const title=typeof p.title==='string'?p.title.trim():'';if(!title)throw Error('Empty rename cancelled');
        // Same condition summary() uses to show agent.title; the anchor shows (and renames) the workspace title.
        if(agent.labels?.['paseo.parent-agent-id']||!anchor){
          this.identity();await this.client.updateAgent(agent.id,{name:title});
          e.agent={...e.agent,title};
        }else{
          await this.control(agent).dispatch({serverId:this.serverId,agentId:agent.id,workspaceId:agent.workspaceId,op:'renameWorkspace',title});
          for(const row of this.entries.values()){
            if((row.agent.workspaceId??row.agent.id)===workspaceKey){
              row.workspace={...(row.workspace??{id:agent.workspaceId}),title};
            }
          }
        }
      }
      else if(p.pinned!==undefined){
        if(!anchor)throw Error('置顶只适用于工作区的主会话；子会话或同一工作区的其他会话不能单独置顶。');
        await this.control(agent).dispatch({serverId:this.serverId,agentId:agent.id,workspaceId:agent.workspaceId,op:'pinWorkspace',pinned:p.pinned});
        const pinnedAt=p.pinned?(e.workspace?.pinnedAt||new Date().toISOString()):null;
        for(const row of this.entries.values()){
          if((row.agent.workspaceId??row.agent.id)===workspaceKey){
            row.workspace={...(row.workspace??{id:agent.workspaceId}),pinnedAt};
          }
        }
      }
      else if(p.archived===true){
        let archivedAt=agent.archivedAt;
        if(!archivedAt){
          // Paseo closes the agent runtime (stopping a running turn) and cascades to paseo.parent-agent-id children.
          this.identity();const r=await this.client.archiveAgent(agent.id);if(!r?.archivedAt)throw Error('Archive not confirmed');
          archivedAt=r.archivedAt;
        }
        const archivedIds=new Set([agent.id]);
        e.agent={...e.agent,archivedAt,activeTurn:undefined,status:e.agent.status==='running'?'idle':e.agent.status};
        this.refreshEntryStatus(e);
        // Mirror Paseo's cascadeArchiveChildren (paseo.parent-agent-id chain only; detached siblings stay live).
        let changed=true;
        while(changed){
          changed=false;
          for(const row of this.entries.values()){
            const parentId=row.agent.labels?.['paseo.parent-agent-id'];
            if(parentId&&archivedIds.has(parentId)&&!archivedIds.has(row.agent.id)&&!row.agent.archivedAt){
              archivedIds.add(row.agent.id);
              row.agent={...row.agent,archivedAt,activeTurn:undefined,status:row.agent.status==='running'?'idle':row.agent.status};
              this.refreshEntryStatus(row);
              touchedWorkspaces.add(row.agent.workspaceId??row.agent.id);
              changed=true;
            }
          }
        }
        // Any non-child referencing an archived agent via parent_agent label needs its link refreshed.
        for(const row of this.entries.values()){
          if(archivedIds.has(row.agent.labels?.['parent_agent']))touchedWorkspaces.add(row.agent.workspaceId??row.agent.id);
        }
      }
      else if(p.archived===false){
        // refreshAgent interrupts a live turn, so it is only sent for an archived agent.
        if(agent.archivedAt){
          this.identity();await this.client.refreshAgent(agent.id);
          const refreshed=await this.client.fetchAgent(agent.id);this.identity();
          e.agent=refreshed?.agent??{...e.agent,archivedAt:null};
          this.refreshEntryStatus(e);
        }
        for(const row of this.entries.values()){
          if(row.agent.labels?.['parent_agent']===agent.id)touchedWorkspaces.add(row.agent.workspaceId??row.agent.id);
        }
      }
      else throw Error('请在 Paseo 中修改此设置');
      for(const key of touchedWorkspaces)this.recomputeWorkspaceLinks(key);
      for(const row of this.entries.values()){
        if(touchedWorkspaces.has(row.agent.workspaceId??row.agent.id))this.bumpAgentMutation(row.agent.id,false);
      }
      this.directoryAt=Date.now();
      return {result:onlyIdle?{archived:true,sessionId:agent.id}:summary(e,e.projectId)};
    }
    if(method==='paseo.checkCleanup'){
      const attempt=this.attempts.values[p.commandId];
      const receipt=attempt?.state==='accepted'?attempt.receipt:null;
      if(!this.allowLiveCheck || !receipt?.paseoCreated || receipt.sessionId!==p.sessionId)throw Error('Cleanup is restricted to this opt-in check create receipt');
      const entry=await this.target(p.sessionId);this.identity();
      if(entry.agent.activeTurn||entry.agent.status==='running'||entry.agent.pendingPermissions?.length)throw Error('Cleanup refuses busy agent');
      // Only this freshly-created agent, NEVER its reused workspace or siblings.
      const result=await this.client.archiveAgent(entry.agent.id);this.bumpAgentMutation(entry.agent.id);return {result};
    }
    if(method==='sessions.delete')throw Error('删除远程会话不受支持；请在 Paseo 处理。');
    if(this.isRemoteHost){
      if(method==='workspace.run')return {result:(await runRemoteWorkspaceCommand(this,p.command,p.args))??null};
      if(['files.read','files.list','files.index','git.diff','git.branches','git.worktrees','git.index','git.fileDiff'].includes(method))
        return await runRemoteHostMethod(this,method,p);
      if(['files.search','files.searchContent','projects.browse','git.switch','git.createBranch','git.worktreeCreate','files.create','files.write','git.action'].includes(method))
        throw Error('远程宿主机暂不支持该本地文件或 Git 操作，请在 Paseo 查看。');
    }
    if(method==='workspace.run'){
      const reads=['list_dir','list_project_files','read_text_file','read_binary_file','read_file_preview','stat_files','git_diff_index','git_diff_files','git_diff_stats','git_file_diff','git_locate_files','git_head_message','git_pr_status','git_history','git_commit_files','git_commit_file_diff','git_staged_context','git_range_context','git_branches','git_worktrees','search_project'];
      if(!reads.includes(p.command))throw Error('此版本的项目文件和 Git 操作为只读。');
      if(p.args && typeof p.args==='object'){this.prepareFiles(p.args);if(p.args.options && typeof p.args.options==='object')this.prepareFiles(p.args.options);}
      return null;
    }
    if(['files.read','files.list','files.index','files.search','files.searchContent','git.diff','git.branches','git.worktrees','git.index','git.fileDiff'].includes(method)){this.prepareFiles(p);return null;}
    throw Error('此操作暂不支持，请在 Paseo 完成。');
  }
  close(){this.closed=true;this.stopAgentUpdates();this.backgroundWork.close();this.usage.close();this.imageCache.clear();for(const h of this.histories.values()){h.subscription?.();h.subscription=null;}this.client.close();}
}
