import {test} from 'node:test';
import assert from 'node:assert/strict';
import {mkdtempSync,rmSync,readFileSync,readdirSync,writeFileSync,mkdirSync,symlinkSync,realpathSync,chmodSync} from 'node:fs';
import {tmpdir} from 'node:os';
import {join} from 'node:path';
import {execFileSync} from 'node:child_process';
import {projectTimelineRows} from 'paseo-source/packages/server/src/server/agent/timeline-projection.ts';
import {listHostFiles} from '../../../host/workspace.ts';
import {resolveHostWorktreeAsync} from '../../../host/git-worktrees.ts';
import {PaseoHost,Attempts,projectBlocks,nextInputToken,SERVER,harness,summary} from './host-adapter.mjs';
function fixture(){
  const directory=mkdtempSync(join(tmpdir(),'paseo-adapter-test-'));
  const a={id:'a',provider:'example-hermes-storage',cwd:'/fixture',workspaceId:'w',status:'idle',model:'opaque:exact-model',updatedAt:'2026-10-25T00:00:00Z',pendingPermissions:[],activeTurn:null};
  const e={agent:a,project:{projectKey:'p',projectName:'Synthetic',workspaceName:'Short',checkout:{cwd:'/fixture',currentBranch:'main'}}};
  const events={sends:0,cancels:0,writes:[]};let changed;
  const client={getLastServerInfoMessage:()=>({serverId:SERVER,version:'synthetic'}),
    fetchAgentHistory:async()=>({entries:[e],pageInfo:{nextCursor:null}}),
    fetchWorkspaces:async()=>({entries:[{id:'w',name:'Short',workspaceKind:'directory',pinnedAt:null}],pageInfo:{}}),
    fetchAgent:async id=>({agent:{...a,id}}),
    fetchAgentTimeline:async()=>({agent:a,epoch:'e',hasOlder:false,entries:[
      {seqStart:1,seqEnd:1,timestamp:'2026-10-25T00:00:00Z',item:{type:'user_message',text:'Synthetic question'}},
      {seqStart:2,seqEnd:2,timestamp:'2026-10-25T00:00:03Z',item:{type:'assistant_message',text:'Synthetic reply'}}]}),
    subscribeAgentTimeline:(_,callback)=>{changed=callback;return Object.assign(()=>{},{ready:Promise.resolve()});},
    sendAgentMessage:async()=>{events.sends++;},cancelAgent:async()=>{events.cancels++;},
    respondToPermissionAndWait:async(...args)=>{events.writes.push(args);},close(){}};
  const host=new PaseoHost(client,directory);host.connected=true;
  return {host,client,a,e,events,directory,changed:message=>changed?.(message),close(){host.close();rmSync(directory,{recursive:true,force:true});}};
}
test('all directory pages, cwd identities, aliases, pending-only input, pins and archive state',async()=>{
  const f=fixture();let pages=0;
  f.client.fetchAgentHistory=async()=>({entries:[{...f.e,agent:{...f.a,id:String(++pages),archivedAt:pages===2?'archived':null}}],pageInfo:{nextCursor:pages===1?'next':null}});
  await f.host.directory();assert.equal(f.host.entries.size,2);assert.equal(f.host.projects.size,1);
  const result=(await f.host.request('sessions.list',{projectId:'paseo:/fixture'})).result;
  assert.equal(result[0].harness,'hermes');assert.equal(result[0].model,'hermes:opaque:exact-model');
  assert.equal(result[0].needsInput,false);assert.equal(result[1].archived,true);assert.equal(harness('example-hermes-travel'),'hermes');f.close();
});
test('workspace root keeps its display title while child sessions retain their task titles',async()=>{
  const f=fixture();try{
    const agents=[
      {...f.a,id:'root',title:'Root prompt'},
      {...f.a,id:'research',title:'Research delivery flow',labels:{'paseo.parent-agent-id':'root'}},
      {...f.a,id:'implement',title:'Implement delivery flow',labels:{'paseo.parent-agent-id':'root'}},
    ];
    f.client.fetchAgentHistory=async()=>({entries:agents.map(agent=>({...f.e,agent})),pageInfo:{}});
    f.client.fetchWorkspaces=async()=>({entries:[{id:'w',name:'Short',title:'Plan delivery automation',workspaceKind:'directory'}],pageInfo:{}});
    f.client.fetchAgent=async id=>({agent:agents.find(a=>a.id===id)});
    f.client.fetchAgentTimeline=async id=>({agent:agents.find(a=>a.id===id),epoch:'e',hasOlder:false,entries:[]});
    const rows=(await f.host.request('sessions.list',{projectId:'paseo:/fixture'})).result;
    assert.deepEqual(rows.map(({id,title})=>({id,title})),[
      {id:'root',title:'Plan delivery automation'},
      {id:'research',title:'Research delivery flow'},
      {id:'implement',title:'Implement delivery flow'},
    ]);
    const snapshot=(await f.host.request('sessions.sync',{sessionId:'research'})).result;
    assert.equal(snapshot.value.session.title,'Research delivery flow');
    assert.equal(snapshot.value.session.id,'research');
    assert.equal(f.events.sends,0);assert.deepEqual(f.events.writes,[]);
  }finally{f.close();}
});
test('child titles fall back without dropping sessions that legitimately have equal titles',async()=>{
  const f=fixture();try{
    for(const [title,workspace,want] of [
      ['',{title:'Workspace label'},'Workspace label'],
      ['Task',undefined,'Task'],
      ['',undefined,'Short'],
    ]){
      const entry={...f.e,agent:{...f.a,title,labels:{'paseo.parent-agent-id':'root'}},workspace};
      assert.equal(summary(entry,'paseo:/fixture').title,want);
    }
    f.client.fetchAgentHistory=async()=>({entries:['one','two'].map(id=>({...f.e,agent:{...f.a,id,title:'Same task',labels:{'paseo.parent-agent-id':'root'}}})),pageInfo:{}});
    const rows=(await f.host.request('sessions.list',{projectId:'paseo:/fixture'})).result;
    assert.deepEqual(rows.map(({id,title})=>({id,title})),[{id:'one',title:'Same task'},{id:'two',title:'Same task'}]);
  }finally{f.close();}
});
test('workspace pin belongs to one root and parent identities survive without flattening children',async()=>{
  const f=fixture();try{
    const agents=[
      {...f.a,id:'child',title:'Research',createdAt:2000,labels:{'paseo.parent-agent-id':'a','paseo.parent-server-id':SERVER}},
      {...f.a,id:'peer',title:'Another conversation',createdAt:3000},
      {...f.a,id:'a',title:'Original prompt',createdAt:1000},
    ];
    f.client.fetchAgentHistory=async()=>({entries:agents.map(agent=>({...f.e,agent})),pageInfo:{}});
    f.client.fetchWorkspaces=async()=>({entries:[{id:'w',name:'Short',title:'Workspace',pinnedAt:'2026-10-26',workspaceKind:'directory'}],pageInfo:{}});
    f.client.fetchAgent=async id=>({agent:agents.find(a=>a.id===id)});
    f.client.setWorkspacePinned=async(...args)=>f.events.writes.push(args);
    const rows=(await f.host.request('sessions.list',{projectId:'paseo:/fixture'})).result;
    assert.deepEqual(rows.filter(r=>r.pinned).map(r=>r.id),['a']);
    assert.equal(rows.find(r=>r.id==='child').paseoParentAgentId,'a');
    assert.equal(rows.find(r=>r.id==='child').paseoWorkspaceId,'w');
    assert.equal(rows.find(r=>r.id==='a').paseoParentAgentId,null);
    assert.equal(rows.find(r=>r.id==='peer').title,'Another conversation');
    await assert.rejects(f.host.request('sessions.update',{projectId:'paseo:/fixture',sessionId:'child',pinned:true}),/置顶只适用于工作区的主会话/);
    await assert.rejects(f.host.request('sessions.update',{projectId:'paseo:/fixture',sessionId:'peer',pinned:true}),/置顶只适用于工作区的主会话/);
    assert.deepEqual(f.events.writes,[]);
    await f.host.request('sessions.update',{projectId:'paseo:/fixture',sessionId:'a',pinned:false});
    assert.deepEqual(f.events.writes,[['w',false]]);
    f.client.fetchAgentHistory=async()=>({entries:[...agents].reverse().map(agent=>({...f.e,agent})),pageInfo:{}});
    await f.host.directory(true);
    const reordered=(await f.host.request('sessions.list',{projectId:'paseo:/fixture'})).result;
    assert.deepEqual(reordered.filter(r=>r.pinned).map(r=>r.id),['a']);
    assert.equal(reordered.length,3);
  }finally{f.close();}
});
test('same-workspace siblings and detached subagents nest under workspace anchor while distinct workspaces and foreign parents stay top-level',async()=>{
  const f=fixture();
  try{
    const parentUuid='f63a33fc-958c-4433-a14a-0a79582c133a';
    f.client.fetchAgentHistory=async()=>({entries:[
      {...f.e,agent:{...f.a,id:'detached-ws',title:'Detached subagent',createdAt:1000,labels:{'paseo.parent-server-id':SERVER}}},
      {...f.e,agent:{...f.a,id:'root',title:'Root',createdAt:2000,labels:{}}},
      {...f.e,agent:{...f.a,id:'sibling',title:parentUuid,runtimeInfo:{extra:{title:'Optimize Conversation Document and Webpage'}},createdAt:3000,labels:{}}},
      {...f.e,agent:{...f.a,id:'detached-labeled',title:'Labeled subagent',createdAt:4000,labels:{'paseo.parent-server-id':SERVER,parent_agent:'sibling'}}},
      {...f.e,agent:{...f.a,id:'foreign',title:'Foreign subagent',createdAt:5000,labels:{'paseo.parent-server-id':'other-server',parent_agent:'sibling'}}},
      {...f.e,agent:{...f.a,id:'collab-ws',workspaceId:'w3',title:'Cross-host collab subagent',createdAt:5500,labels:{'collab.by':'mac-leader'}}},
      {...f.e,agent:{...f.a,id:'other-ws',workspaceId:'w2',title:'Independent workspace',createdAt:6000,labels:{}}},
    ],pageInfo:{}});
    await f.host.directory();
    const rows=(await f.host.request('sessions.list',{projectId:'paseo:/fixture'})).result;
    assert.equal(rows.find(r=>r.id==='root').paseoWorkspaceAnchor,true);
    assert.equal(rows.find(r=>r.id==='root').paseoParentAgentId,null);
    assert.equal(rows.find(r=>r.id==='sibling').paseoParentAgentId,'root');
    assert.equal(rows.find(r=>r.id==='sibling').title,'Optimize Conversation Document and Webpage');
    assert.equal(rows.find(r=>r.id==='detached-ws').paseoParentAgentId,'root');
    assert.equal(rows.find(r=>r.id==='detached-labeled').paseoParentAgentId,'sibling');
    assert.equal(rows.find(r=>r.id==='foreign').paseoParentAgentId,null);
    assert.equal(rows.find(r=>r.id==='foreign').paseoSubagentParentId,'sibling');
    assert.equal(rows.find(r=>r.id==='foreign').paseoSubagentParentServerId,'other-server');
    assert.equal(rows.find(r=>r.id==='collab-ws').paseoWorkspaceAnchor,true);
    assert.equal(rows.find(r=>r.id==='collab-ws').paseoParentAgentId,null);
    assert.equal(rows.find(r=>r.id==='collab-ws').paseoArchiveParentAgentId,null);
    assert.equal(rows.find(r=>r.id==='collab-ws').paseoSubagentParentId,'mac-leader');
    assert.equal(rows.find(r=>r.id==='collab-ws').paseoSubagentParentServerId,null);
    assert.equal(rows.find(r=>r.id==='other-ws').paseoParentAgentId,null);
    assert.equal(rows.find(r=>r.id==='other-ws').paseoSubagentParentId,null);
  }finally{f.close();}
});
test('actual native Blocks retain all prose, tool state, stable ids, user timestamps and completed duration',()=>{
  const page={epoch:'e',agent:{status:'idle'},entries:[
    {seqStart:1,timestamp:1000,item:{type:'user_message',text:'question'}},
    {seqStart:2,timestamp:2000,item:{type:'reasoning',text:'thinking'}},
    {seqStart:3,seqEnd:8,timestamp:3000,item:{type:'tool_call',callId:'c',name:'read',status:'failed',detail:{type:'read',filePath:'a.rs',content:'x'}}},
    {seqStart:4,seqEnd:4,timestamp:4000,item:{type:'assistant_message',text:'report',messageId:'assistant-id'}},
    {seqStart:5,timestamp:5000,item:{type:'assistant_message',text:'follow-up'}}]};
  const blocks=projectBlocks(page);assert.deepEqual(blocks.map(b=>b.role),['user','reasoning','tool','assistant','assistant']);
  assert.equal(blocks[0].startedAt,1000);assert.equal(blocks[0].durationMs,4000);assert.equal(blocks[2].tool.status,'failed');
  assert.equal(blocks[2].tool.nativeName,'read');assert.deepEqual(JSON.parse(blocks[2].tool.nativeInput),{filePath:'a.rs'});
  assert.equal(blocks[0].paseoCursor,undefined);
  assert.deepEqual(blocks[2].paseoCursor,{epoch:'e',seq:8});
  assert.equal(blocks[3].paseoMessageId,'assistant-id');
  assert.deepEqual(blocks.map(b=>b.id),projectBlocks(page).map(b=>b.id));
});
test('snapshot, unchanged and delta all traverse production adapter; identity mismatch refuses',async()=>{
  const f=fixture();await f.host.directory();const first=(await f.host.request('sessions.sync',{sessionId:'a'})).result;
  assert.equal(first.kind,'snapshot');const revision=first.value.revision;
  const repeated=(await f.host.request('sessions.sync',{sessionId:'a',revision})).result;assert.equal(repeated.kind,'unchanged');
  f.a.updatedAt='2026-10-25T00:00:04Z';f.changed();
  const next=(await f.host.request('sessions.sync',{sessionId:'a',revision})).result;assert.equal(next.kind,'delta');assert.equal(next.base,revision);
  f.client.fetchAgent=async()=>({agent:{...f.a,id:'wrong'}});
  await assert.rejects(f.host.history('a'),/identity/);f.close();
});
test('send busy/identity, exact cancel and permission mapping; unknown sends never replay across restart',async()=>{
  const f=fixture();await f.host.directory();
  await assert.rejects(f.host.command({type:'send',sessionId:'wrong',commandId:'wrong',text:'x'}));
  f.a.activeTurn={turnId:'t'};
  await assert.rejects(f.host.command({type:'send',sessionId:'a',commandId:'busy',text:'x'}),/busy/);
  await assert.rejects(f.host.command({type:'cancel',sessionId:'a',commandId:'bad-cancel',runId:'wrong'}),/Turn/);
  assert.equal(f.events.cancels,0);
  await f.host.command({type:'cancel',sessionId:'a',commandId:'cancel',runId:'t'});assert.equal(f.events.cancels,1);
  f.a.pendingPermissions=[{id:'opaque-request',kind:'tool',name:'read',actions:[{id:'only-deny',behavior:'deny'}]}];
  await f.host.history('a');const number=f.host.number('a','opaque-request');
  await f.host.command({type:'approve',sessionId:'a',commandId:'approve',runId:'t',requestId:number,decision:'deny'});
  assert.deepEqual(f.events.writes,[['a','opaque-request',{behavior:'deny',selectedActionId:'only-deny'}]]);
  // Standard actionless tool permissions (e.g. CodexBash) approve directly with binary behavior
  // and move multiline command titles into scrollable detail while keeping a single-line header.
  const longCmd='Run command: /bin/bash -c "python3 <<\'PY\'\n'+'print(1)\n'.repeat(120)+'PY"';
  f.a.pendingPermissions=[{id:'bash-req',kind:'tool',name:'CodexBash',title:longCmd,description:'是否允许执行备份脚本？'}];
  const shaped=await f.host.history('a');
  const permBlock=shaped.snapshot.session.blocks.find(b=>b.id==='permission:bash-req');
  assert.equal(permBlock.tool.title,'是否允许执行备份脚本？');
  assert.equal(permBlock.text,'是否允许执行备份脚本？');
  assert.equal(permBlock.tool.detail,longCmd);
  const bashNum=f.host.number('a','bash-req');
  await f.host.command({type:'approve',sessionId:'a',commandId:'approve-bash',runId:'t',requestId:bashNum,decision:'allow'});
  assert.deepEqual(f.events.writes.at(-1),['a','bash-req',{behavior:'allow'}]);
  // Multiple actions with the same behavior remain rejected rather than guessing.
  f.a.pendingPermissions=[{id:'multi-req',kind:'plan',name:'Plan',actions:[{id:'a1',behavior:'allow'},{id:'a2',behavior:'allow'}]}];
  await f.host.history('a');const multiNum=f.host.number('a','multi-req');
  await assert.rejects(f.host.command({type:'approve',sessionId:'a',commandId:'approve-multi',runId:'t',requestId:multiNum,decision:'allow'}),/多个操作/);
  f.a.activeTurn=null;f.a.pendingPermissions=[];f.client.sendAgentMessage=async()=>{f.events.sends++;throw Error('lost ack');};
  const command={type:'send',sessionId:'a',commandId:'lost',text:'synthetic'};
  await assert.rejects(f.host.command(command),/unknown/);
  const restored=new Attempts(f.directory);await assert.rejects(restored.run(command,()=>{f.events.sends++;}),/No replay/);
  assert.equal(f.events.sends,1);f.close();
});
test('journal returns accepted receipt once, refuses changed payload, persists pending before side effect',async()=>{
  const f=fixture();const command={commandId:'once',type:'synthetic'};let calls=0;
  const action=()=>{calls++;assert.equal(JSON.parse(readFileSync(join(f.directory,'paseo-command-attempts.json'))).once.state,'pending');return {commandId:'once',sessionId:'a'};};
  const receipt=await f.host.attempts.run(command,action);
  assert.deepEqual(await new Attempts(f.directory).run(command,action),receipt);assert.equal(calls,1);
  await assert.rejects(f.host.attempts.run({...command,type:'other'},action),/different content/);f.close();
});
test('native questions round-trip exact requests; permission number mapping survives host restart',async()=>{
  const f=fixture();await f.host.directory();
  f.a.activeTurn={turnId:'t'};
  f.a.pendingPermissions=[{id:'q-opaque',kind:'question',name:'Question',input:{questions:[
    {question:'Synthetic question',header:'Choice',options:[{label:'One'},{label:'Two'}],multiSelect:false}]}}];
  const h=await f.host.history('a');const requestId=h.snapshot.session.pendingQuestion.requestId;
  const restored=new PaseoHost(f.client,f.directory);restored.connected=true;
  assert.equal(restored.number('a','q-opaque'),requestId);assert.notEqual(restored.number('b','q-opaque'),requestId);
  await f.host.command({type:'answer',commandId:'answer',sessionId:'a',runId:'t',requestId,reply:{kind:'answered',answers:{0:['1']}}});
  assert.deepEqual(f.events.writes,[['a','q-opaque',{behavior:'allow',updatedInput:{...f.a.pendingPermissions[0].input,answers:{Choice:'Two'}}}]]);
  await assert.rejects(f.host.command({type:'answer',commandId:'bad-answer',sessionId:'a',runId:'t',requestId,reply:{kind:'answered',answers:{0:['unknown']}}}),/Unknown question/);f.close();
});
test('rename/pin use exact workspace guards; archive never reaches the workspace; delete refuses',async()=>{
  const f=fixture();await f.host.directory();
  f.client.setWorkspaceTitle=async(...a)=>f.events.writes.push(['title',...a]);
  f.client.setWorkspacePinned=async(...a)=>f.events.writes.push(['pin',...a]);
  f.client.updateAgent=async(...a)=>f.events.writes.push(['agent',...a]);
  await f.host.request('sessions.update',{projectId:'paseo:/fixture',sessionId:'a',title:'new'});
  await f.host.request('sessions.update',{projectId:'paseo:/fixture',sessionId:'a',pinned:true});
  assert.deepEqual(f.events.writes,[['title','w','new'],['pin','w',true]]);
  await assert.rejects(f.host.request('sessions.update',{projectId:'wrong',sessionId:'a',pinned:true}),/Wrong project/);
  await assert.rejects(f.host.request('sessions.update',{projectId:'paseo:/fixture',sessionId:'a',title:'x',pinned:true}),/One supported/);
  f.client.fetchWorkspaces=async()=>({entries:[{id:'w',workspaceKind:'worktree',worktreeSlug:'owned'}],pageInfo:{}});
  f.client.archiveWorkspace=async()=>{throw Error('workspace archive must not be used');};
  f.client.archiveAgent=async id=>{f.events.writes.push(['archive',id]);return {archivedAt:'synthetic'};};
  await f.host.request('sessions.update',{projectId:'paseo:/fixture',sessionId:'a',archived:true});
  assert.deepEqual(f.events.writes.slice(2),[['archive','a']]);
  await assert.rejects(f.host.request('sessions.delete',{sessionId:'a'}),/删除/);f.close();
});
// Mutable Paseo world: root anchor 'a', its child, and a non-anchor sibling 'peer' in one dirty worktree workspace.
function world(){
  const f=fixture(),calls=[];
  const agents=new Map([
    ['a',{...f.a,id:'a',title:'Original prompt',createdAt:1000}],
    ['child',{...f.a,id:'child',title:'Research',createdAt:2000,labels:{'paseo.parent-agent-id':'a'}}],
    ['peer',{...f.a,id:'peer',title:'Another conversation',createdAt:3000}]]);
  const workspace={id:'w',name:'Short',title:'Workspace',workspaceKind:'worktree',worktreeSlug:'owned',gitRuntime:{isDirty:true,isPaseoOwnedWorktree:true},pinnedAt:'2026-10-26'};
  f.client.fetchAgentHistory=async()=>({entries:[...agents.values()].map(agent=>({...f.e,agent:{...agent}})),pageInfo:{}});
  f.client.fetchWorkspaces=async()=>({entries:[{...workspace}],pageInfo:{}});
  f.client.fetchAgent=async id=>({agent:{...agents.get(id)}});
  f.client.fetchAgentTimeline=async id=>({agent:{...agents.get(id)},epoch:'e',hasOlder:false,entries:[]});
  f.client.archiveWorkspace=async()=>{throw Error('workspace archive must not be used');};
  f.client.setWorkspaceTitle=async(...a)=>{calls.push(['setWorkspaceTitle',...a]);workspace.title=a[1];};
  f.client.setWorkspacePinned=async(...a)=>calls.push(['setWorkspacePinned',...a]);
  f.client.updateAgent=async(id,patch)=>{calls.push(['updateAgent',id,patch]);agents.get(id).title=patch.name;};
  f.client.archiveAgent=async id=>{calls.push(['archiveAgent',id]);agents.get(id).archivedAt='2026-10-29T00:00:00Z';return {archivedAt:agents.get(id).archivedAt};};
  f.client.refreshAgent=async id=>{calls.push(['refreshAgent',id]);agents.get(id).archivedAt=null;return {};};
  const update=patch=>f.host.request('sessions.update',{projectId:'paseo:/fixture',...patch});
  const list=async()=>(await f.host.request('sessions.list',{projectId:'paseo:/fixture'})).result;
  return {...f,agents,calls,workspace,update,list};
}
test('sub-conversation and sibling rename write the agent title; the anchor renames only the workspace',async()=>{
  const w=world();try{
    await w.host.directory();await w.host.request('sessions.sync',{sessionId:'child'});
    const before=(await w.host.request('sessions.sync',{sessionId:'child'})).result;
    const result=(await w.update({sessionId:'child',title:'  Renamed child  '})).result;
    assert.equal(result.title,'Renamed child');
    await w.update({sessionId:'peer',title:'Renamed peer'});
    await w.update({sessionId:'a',title:'Renamed root'});
    assert.deepEqual(w.calls,[['updateAgent','child',{name:'Renamed child'}],['updateAgent','peer',{name:'Renamed peer'}],['setWorkspaceTitle','w','Renamed root']]);
    await w.host.directory(true);
    const rows=await w.list();
    assert.deepEqual(rows.map(({id,title})=>({id,title})).sort((x,y)=>x.id.localeCompare(y.id)),[{id:'a',title:'Renamed root'},{id:'child',title:'Renamed child'},{id:'peer',title:'Renamed peer'}]);
    const after=(await w.host.request('sessions.sync',{sessionId:'child',revision:before.value.revision})).result;
    assert.notEqual(after.kind,'unchanged');
    assert.equal((after.kind==='snapshot'?after.value:after.value).session.title,'Renamed child');
  }finally{w.close();}
});
test('a child with a null title is renamed through the agent so its title becomes visible',async()=>{
  const w=world();try{
    w.agents.get('child').title=null;await w.host.directory();
    await w.update({sessionId:'child',title:'Now visible'});
    assert.deepEqual(w.calls,[['updateAgent','child',{name:'Now visible'}]]);
    assert.equal((await w.list()).find(r=>r.id==='child').title,'Now visible');
  }finally{w.close();}
});
test('empty or whitespace rename is rejected before any write',async()=>{
  const w=world();try{
    await w.host.directory();
    for(const id of ['a','child','peer'])for(const title of ['','   ','\n\t'])await assert.rejects(w.update({sessionId:id,title}),/Empty rename/);
    assert.deepEqual(w.calls,[]);
  }finally{w.close();}
});
test('only the anchor can pin and only the anchor reports paseoWorkspaceAnchor',async()=>{
  const w=world();try{
    await w.host.directory();
    for(const id of ['child','peer'])await assert.rejects(w.update({sessionId:id,pinned:true}),/置顶只适用于工作区的主会话；子会话或同一工作区的其他会话不能单独置顶。/);
    assert.deepEqual(w.calls,[]);
    await w.update({sessionId:'a',pinned:false});
    assert.deepEqual(w.calls,[['setWorkspacePinned','w',false]]);
    assert.deepEqual((await w.list()).filter(r=>r.paseoWorkspaceAnchor).map(r=>r.id),['a']);
  }finally{w.close();}
});
test('archive closes exactly one agent, never the workspace, even for a dirty worktree or a running agent',async()=>{
  for(const id of ['a','child','peer']){
    const w=world();try{
      await w.host.directory();
      if(id==='peer')w.agents.get(id).activeTurn={turnId:'t'};
      const result=(await w.update({sessionId:id,archived:true})).result;
      assert.deepEqual(w.calls,[['archiveAgent',id]]);
      assert.equal(result.archived,true);assert.equal(result.pinned,false);
      const row=(await w.list()).find(r=>r.id===id);
      assert.equal(row.archived,true);assert.equal(row.pinned,false);
      assert.equal(w.events.cancels,0);
    }finally{w.close();}
  }
});
test('archive of an archived agent and unarchive of a live agent make no client mutation',async()=>{
  const w=world();try{
    w.agents.get('child').archivedAt='2026-10-28T00:00:00Z';w.agents.get('peer').activeTurn={turnId:'t'};
    await w.host.directory();
    assert.equal((await w.update({sessionId:'child',archived:true})).result.archived,true);
    assert.equal((await w.update({sessionId:'a',archived:false})).result.archived,false);
    const running=(await w.update({sessionId:'peer',archived:false})).result;
    assert.equal(running.archived,false);assert.equal(running.status,'running');
    assert.deepEqual(w.calls,[]);
  }finally{w.close();}
});
test('unarchive of an archived agent refreshes exactly that agent',async()=>{
  const w=world();try{
    w.agents.get('peer').archivedAt='2026-10-28T00:00:00Z';await w.host.directory();
    assert.equal((await w.list()).find(r=>r.id==='peer').archived,true);
    const result=(await w.update({sessionId:'peer',archived:false})).result;
    assert.deepEqual(w.calls,[['refreshAgent','peer']]);
    assert.equal(result.archived,false);
    assert.equal((await w.list()).find(r=>r.id==='peer').archived,false);
  }finally{w.close();}
});
test('archive without a confirmed archivedAt rejects',async()=>{
  const w=world();try{
    await w.host.directory();w.client.archiveAgent=async()=>({});
    await assert.rejects(w.update({sessionId:'child',archived:true}),/Archive not confirmed/);
  }finally{w.close();}
});
test('a mutation never answers from a directory fetch that started before it',async()=>{
  const w=world();try{
    await w.host.directory();
    const history=w.client.fetchAgentHistory;let release;
    // The in-flight fetch reads pre-archive rows, then waits.
    w.client.fetchAgentHistory=async(...a)=>{const page=await history(...a);w.client.fetchAgentHistory=history;await new Promise(r=>{release=r;});return page;};
    const stale=w.host.directory(true);
    await new Promise(r=>setImmediate(r));
    const archived=w.update({sessionId:'child',archived:true});
    await new Promise(r=>setImmediate(r));release();await stale;
    assert.equal((await archived).result.archived,true);
    assert.equal((await w.list()).find(r=>r.id==='child').archived,true);
    assert.deepEqual(w.calls,[['archiveAgent','child']]);
  }finally{w.close();}
});
test('archive updates in-memory directory without triggering a full paginated history rescan',async()=>{
  const w=world();try{
    await w.host.directory();
    let historyCalls=0;
    const history=w.client.fetchAgentHistory;
    w.client.fetchAgentHistory=async(...a)=>{historyCalls++;return history(...a);};
    const result=(await w.update({sessionId:'a',archived:true})).result;
    assert.equal(result.archived,true);
    assert.equal(result.pinned,false);
    assert.equal(historyCalls,0,'archive must not rescan full directory');
    const rows=await w.list();
    assert.equal(historyCalls,0,'subsequent list uses patched directory without rescanning');
    assert.equal(rows.find(r=>r.id==='a').archived,true);
    assert.equal(rows.find(r=>r.id==='child').archived,true,'paseo.parent-agent-id child cascades');
    assert.equal(rows.find(r=>r.id==='peer').archived,false,'detached sibling stays live');
  }finally{w.close();}
});
test('applyAgentStatus patches known agent in place without wiping directory cache and invalidates unknown agent',async()=>{
  const w=world();try{
    await w.host.directory();
    let historyCalls=0;
    const history=w.client.fetchAgentHistory;
    w.client.fetchAgentHistory=async(...a)=>{historyCalls++;return history(...a);};
    const updated={...w.agents.get('peer'),status:'running',activeTurn:{turnId:'t1'}};
    w.host.applyAgentStatus({type:'agent_status',payload:{agentId:'peer',status:'running',info:updated}});
    const rows=await w.list();
    assert.equal(historyCalls,0,'known agent_status must not force a full directory rescan');
    assert.equal(rows.find(r=>r.id==='peer').status,'running');
    w.host.applyAgentStatus({type:'agent_status',payload:{agentId:'brand-new',status:'idle',info:{id:'brand-new',workspaceId:'w-new'}}});
    assert.equal(w.host.directoryAt,0,'unknown agent_status invalidates directory for discovery');
  }finally{w.close();}
});
test('16 parent-redacted snapshot sequences project without lost prose or duplicate block IDs',t=>{
  const directory=process.env.PASEO_R8_SHAPES;
  if(!directory){t.skip('Set PASEO_R8_SHAPES to the parent-redacted corpus');return;}
  const files=readdirSync(directory).filter(p=>p.endsWith('.json'));assert.equal(files.length,16);let count=0;
  const output=process.env.PASEO_R8_BLOCKS;
  if(output)mkdirSync(output,{recursive:true});
  for(const file of files){
    const projected=[];
    for(const page of JSON.parse(readFileSync(join(directory,file),'utf8'))){
      const blocks=projectBlocks(page);count++;
      assert.equal(new Set(blocks.map(b=>b.id)).size,blocks.length);
      const prose=(page.displayEntries??page.entries).filter(e=>['user_message','assistant_message'].includes(e.item.type));
      assert.deepEqual(blocks.filter(b=>['user','assistant'].includes(b.role)).map(b=>b.text),prose.map(e=>e.item.text));
      projected.push({session:{blocks},status:page.agent.status});
    }
    if(output)writeFileSync(join(output,file),JSON.stringify(projected));
  }
  assert.equal(count,37);
});

test('filesystem handlers canonicalize the recorded root alias without changing project identity',async()=>{
  const f=fixture();
  try {
    const actual=join(f.directory,'actual'),recorded=join(f.directory,'RecordedCase');
    mkdirSync(actual);writeFileSync(join(actual,'fixture.txt'),'synthetic');symlinkSync(actual,recorded,'dir');
    f.a.cwd=recorded;f.e.project.checkout.cwd=recorded;await f.host.directory();
    const project=(await f.host.request('projects.list',{})).result[0];
    assert.equal(project.cwd,recorded);
    for(const path of [recorded,'.']) {
      const params={projectId:project.id,path,cwd:recorded};
      assert.equal(await f.host.request('files.list',params),null);
      const root=f.host.fileProject(project.id).cwd;
      const files=await listHostFiles(root,params.path);
      assert.equal(files.some(file=>file.name==='fixture.txt'),true);
      assert.equal(root,realpathSync.native(actual));
      assert.equal(await resolveHostWorktreeAsync(root,params.cwd),root);
    }
    const outside=join(f.directory,'outside');mkdirSync(outside);
    const escape={projectId:project.id,path:outside};await f.host.request('files.list',escape);
    await assert.rejects(listHostFiles(f.host.fileProject(project.id).cwd,escape.path),/outside the workspace/);
    const missing={id:'missing',cwd:join(f.directory,'deleted'),name:'Deleted synthetic checkout'};
    f.host.projects.set(missing.id,missing);
    await assert.rejects(f.host.request('files.list',{projectId:missing.id,path:missing.cwd}),/已不存在/);
    assert.equal(f.host.fileProjects().length,1);
    assert.equal(f.host.projects.get(project.id).cwd,recorded);
    assert.equal(f.host.entries.get('a').agent.cwd,recorded);
  } finally { f.close(); }
});

test('new chat creates an independent directory workspace with official naming context and never replays an ambiguous create',async()=>{
  const f=fixture();try{
    f.a.cwd=f.directory;f.e.project.checkout.cwd=f.directory;
    f.client.listAvailableProviders=async()=>({providers:[{provider:'hermes',available:true}]});
    f.client.listProviderModels=async()=>({models:[{provider:'hermes',id:'m',label:'M'}]});
    f.client.listProviderModes=async()=>({modes:[{id:'dont_ask'}]});f.client.listProviderFeatures=async()=>({features:[]});
    let workspaceCalls=0,agentCalls=0,options,agentOptions,effectiveNamingContext;
    f.client.createAgent=async o=>{agentCalls++;agentOptions=o;return {...f.a,id:o.agentId,workspaceId:o.workspaceId,cwd:o.config.cwd};};
    f.client.createWorkspace=async o=>{
      workspaceCalls++;options=o;
      // session.ts replaces firstAgentContext whenever an initial agent is supplied.
      effectiveNamingContext=o.agent?{prompt:o.agent.initialPrompt,attachments:o.agent.attachments}:o.firstAgentContext;
      return {workspace:{id:'new-workspace',name:'New workspace',workspaceKind:'directory'},
        ...(o.agent?{agent:{...f.a,id:o.agent.agentId,workspaceId:'new-workspace'}}:{}),error:null};
    };
    const create={type:'create',commandId:'independent-once',projectId:'paseo:'+f.directory,harness:'hermes',model:'hermes:m',firstAgentContext:{prompt:'Review the project tasks',attachments:[]}};
    const receipt=await f.host.command(create);
    assert.equal(workspaceCalls,1);assert.equal(agentCalls,1);
    assert.deepEqual(options.source,{kind:'directory',path:f.directory});
    assert.deepEqual(effectiveNamingContext,{prompt:'Review the project tasks',attachments:[]});
    assert.equal(options.agent,undefined,'the daemon must not overwrite the naming context with an empty initialPrompt');
    assert.equal(options.callerAgentId,undefined);assert.equal(agentOptions.callerAgentId,undefined);
    assert.equal(agentOptions.initialPrompt,undefined,'the separately journaled send owns the only prompt delivery');
    assert.equal(agentOptions.config.modeId,'dont_ask');assert.equal(agentOptions.config.cwd,f.directory);
    assert.equal(agentOptions.workspaceId,'new-workspace');
    assert.equal(options.idempotencyKey,create.commandId);assert.equal(agentOptions.idempotencyKey,create.commandId+':agent');
    assert.equal(receipt.sessionId,agentOptions.agentId);
    assert.equal(f.host.entries.get(receipt.sessionId).agent.workspaceId,'new-workspace');
    assert.deepEqual(await f.host.command(create),receipt);assert.equal(workspaceCalls,1);assert.equal(agentCalls,1);
    f.client.createWorkspace=async()=>{workspaceCalls++;throw Error('unknown workspace create ack');};
    const lost={...create,commandId:'independent-lost'};
    await assert.rejects(f.host.command(lost),/unknown workspace create ack/);
    const restored=new PaseoHost(f.client,f.directory);restored.connected=true;
    await assert.rejects(restored.command(lost),/No replay/);assert.equal(workspaceCalls,2);
    f.client.createWorkspace=async()=>{workspaceCalls++;return {workspace:{id:'workspace-before-agent-ack',name:'New workspace'},error:null};};
    f.client.createAgent=async()=>{agentCalls++;throw Error('unknown agent create ack');};
    const lostAgent={...create,commandId:'independent-agent-lost'};
    await assert.rejects(f.host.command(lostAgent),/unknown agent create ack/);
    const restoredAgent=new PaseoHost(f.client,f.directory);restoredAgent.connected=true;
    await assert.rejects(restoredAgent.command(lostAgent),/No replay/);
    assert.equal(workspaceCalls,3);assert.equal(agentCalls,2);
    assert.equal(f.events.sends,0);
  }finally{f.close();}
});

test('workspace choices are explicit project-scoped identities and invalid selections never fall back to the latest workspace',async()=>{
  const f=fixture();try{
    f.a.cwd=f.directory;f.e.project.checkout.cwd=f.directory;
    const other=join(f.directory,'other');mkdirSync(other);
    f.client.fetchAgentHistory=async()=>({entries:[f.e,{...f.e,agent:{...f.a,id:'foreign',workspaceId:'foreign-w',cwd:other},project:{...f.e.project,projectKey:'foreign',checkout:{cwd:other}}}],pageInfo:{}});
    f.client.fetchWorkspaces=async()=>({entries:[{id:'w',title:'Existing workspace',name:'Existing workspace',workspaceKind:'directory'},{id:'foreign-w',title:'Other workspace',workspaceKind:'directory'}],pageInfo:{}});
    f.client.listAvailableProviders=async()=>({providers:[{provider:'hermes',available:true}]});
    f.client.listProviderModels=async()=>({models:[{provider:'hermes',id:'m',label:'M'}]});
    f.client.listProviderModes=async()=>({modes:[{id:'dont_ask'}]});f.client.listProviderFeatures=async()=>({features:[]});
    let creates=0;
    f.client.createAgent=async o=>{creates++;assert.equal(o.workspaceId,'w');assert.equal(o.callerAgentId,undefined);return {...f.a,id:o.agentId};};
    const choices=(await f.host.request('paseo.workspaces',{projectId:'paseo:'+f.directory})).result;
    assert.deepEqual(choices,[{id:'w',title:'Existing workspace',cwd:f.directory}]);
    const c={type:'create',commandId:'explicit-existing',projectId:'paseo:'+f.directory,workspaceId:'w',harness:'hermes',model:'hermes:m'};
    await f.host.command(c);assert.equal(creates,1);
    for(const workspaceId of ['foreign-w','missing','']){
      await assert.rejects(f.host.command({...c,workspaceId,commandId:'refuse-'+workspaceId}),/workspace|工作区/);
    }
    assert.equal(creates,1);
  }finally{f.close();}
});

test('workspace menu lists only the most recent workspaces, newest first',async()=>{
  const f=fixture();try{
    f.a.cwd=f.directory;f.e.project.checkout.cwd=f.directory;
    const entries=Array.from({length:25},(_,i)=>({...f.e,agent:{...f.a,id:'a'+i,workspaceId:'w'+i,updatedAt:new Date(1000+i*1000).toISOString()}}));
    f.client.fetchAgentHistory=async()=>({entries,pageInfo:{}});
    f.client.fetchWorkspaces=async()=>({entries:entries.map((_,i)=>({id:'w'+i,title:'W'+i,workspaceKind:'directory'})),pageInfo:{}});
    const choices=(await f.host.request('paseo.workspaces',{projectId:'paseo:'+f.directory})).result;
    assert.equal(choices.length,20);
    assert.deepEqual(choices.slice(0,2).map(w=>w.id),['w24','w23']);
    assert.equal(choices.at(-1).id,'w5');
  }finally{f.close();}
});

test('generated workspace title refreshes an already opened conversation without new agent messages',async()=>{
  const f=fixture();try{
    let title='Provisional prompt title';
    f.client.fetchWorkspaces=async()=>({entries:[{id:'w',title,name:title,workspaceKind:'directory'}],pageInfo:{}});
    assert.equal((await f.host.request('sessions.sync',{sessionId:'a'})).result.value.session.title,title);
    title='Generated concise workspace title';
    await f.host.directory(true);
    assert.equal((await f.host.request('sessions.sync',{sessionId:'a'})).result.value.session.title,title);
    assert.equal(f.events.sends,0);
  }finally{f.close();}
});

test('asynchronous free-text questions answer the exact request without ordinary send or dismissal',async()=>{
  const f=fixture();try{
    f.a.status='running';f.a.activeTurn={turnId:'async-turn'};
    f.a.pendingPermissions=[{id:'permission-async',kind:'question',name:'request_user_input_async',input:{questions:[{id:'0',header:'Question 1',question:'Which document should be used?',options:[],isOther:true}]}}];
    let answer;
    f.client.respondToPermissionAndWait=async(...args)=>{answer=args;f.a.pendingPermissions=[];};
    const first=(await f.host.request('sessions.sync',{sessionId:'a'})).result.value;
    assert.equal(first.session.pendingQuestion.questions[0].allowCustom,true);
    await f.host.command({type:'answer',commandId:'async-answer',sessionId:'a',runId:'async-turn',requestId:first.session.pendingQuestion.requestId,reply:{kind:'answered',answers:[[]],custom:['Use the linked task document']}});
    assert.equal(answer[0],'a');assert.equal(answer[1],'permission-async');
    assert.equal(answer[2].behavior,'allow');
    assert.deepEqual(answer[2].updatedInput.answers,{'Question 1':'Use the linked task document'});
    assert.equal((await f.host.request('sessions.sync',{sessionId:'a'})).result.value.session.pendingQuestion,undefined);
    assert.equal(f.events.sends,0);assert.equal(f.events.cancels,0);
  }finally{f.close();}
});

 test('native create uses exact workspace/full mode and durable idempotent receipt, unknown ack never creates twice',async()=>{
  const f=fixture();
  try {
    f.a.cwd=f.directory;f.e.project.checkout.cwd=f.directory;
    f.client.listAvailableProviders=async()=>({providers:[{provider:'hermes',available:true}]});
    f.client.listProviderModels=async()=>({models:[{provider:'hermes',id:'model',label:'Model',thinkingOptions:[{id:'high',label:'High'}]}]});
    f.client.listProviderModes=async()=>({modes:[{id:'confirm'},{id:'dont_ask'}]});
    f.client.listProviderFeatures=async()=>({features:[]});
    let creates=0,options;
    f.client.createAgent=async o=>{creates++;options=o;return {...f.a,id:o.agentId,provider:'hermes'};};
    await f.host.directory();
    const c={type:'create',commandId:'create-once',projectId:'paseo:'+f.directory,workspaceId:'w',harness:'hermes',model:'hermes:model',runtimeMode:'supervised',modelSettings:{effort:'high',fast:'false'}};
    const first=await f.host.command(c);
    assert.equal(options.workspaceId,'w');assert.equal(options.config.modeId,'dont_ask');assert.equal(options.config.cwd,f.directory);
    assert.equal(options.config.thinkingOptionId,'high');assert.equal(options.initialPrompt,undefined);
    assert.equal(options.idempotencyKey,c.commandId);assert.equal(first.sessionId,options.agentId);
    assert.deepEqual(await f.host.command(c),first);assert.equal(creates,1);
    f.client.createAgent=async()=>{creates++;throw Error('unknown create ack');};
    const lost={...c,commandId:'create-lost'};await assert.rejects(f.host.command(lost),/unknown create ack/);
    const restored=new PaseoHost(f.client,f.directory);restored.connected=true;
    await assert.rejects(restored.command(lost),/No replay/);assert.equal(creates,2);
  }finally{f.close();}
 });

test('configure maps exact model/thinking/features for exact alias, keeps mode, rejects busy/unknown values before writes',async()=>{
  const f=fixture();
  try {
    await f.host.directory();
    f.client.listProviderModels=async provider=>({models:[{provider,id:'new:exact',label:'Exact',thinkingOptions:[{id:'high',label:'High'}]}]});
    f.client.listProviderFeatures=async()=>({features:[{type:'toggle',id:'fast',label:'Fast',value:false},{type:'select',id:'service_tier',label:'Tier',options:[{id:'default',label:'Normal'}]}]});
    f.client.setAgentModel=async(...a)=>f.events.writes.push(['model',...a]);
    f.client.setAgentThinkingOption=async(...a)=>f.events.writes.push(['thinking',...a]);
    f.client.setAgentFeature=async(...a)=>f.events.writes.push(['feature',...a]);
    const c={type:'configure',sessionId:'a',commandId:'cfg',model:'hermes:new:exact',runtimeMode:'full-access',modelSettings:{effort:'high','paseo.fast':'true','paseo.service_tier':'default',fast:'false'}};
    await f.host.command(c);
    assert.deepEqual(f.events.writes,[['model','a','new:exact'],['thinking','a','high'],['feature','a','fast',true],['feature','a','service_tier','default']]);
    assert.equal(f.a.currentModeId,undefined); // Never calls setAgentMode on existing agents.
    f.events.writes=[];f.a.status='running';await assert.rejects(f.host.command({...c,commandId:'busy-config'}),/busy/);assert.equal(f.events.writes.length,0);
    f.a.status='idle';await assert.rejects(f.host.command({...c,commandId:'unknown-model',model:'hermes:unknown'}),/Exact model/);
    await assert.rejects(f.host.command({...c,commandId:'unknown-effort',modelSettings:{effort:'invented'}}),/思考选项/);
    assert.equal(f.events.writes.length,0);
    f.client.getLastServerInfoMessage=()=>({serverId:SERVER,features:{agentConfigApply:true}});
    f.client.applyAgentConfig=async(...a)=>f.events.writes.push(['bundle',...a]);
    await f.host.command({...c,commandId:'atomic-bundle'});
    assert.deepEqual(f.events.writes,[['bundle','a',{modelId:'new:exact',thinkingOptionId:'high',featureValues:{fast:true,service_tier:'default'}}]]);
  }finally{f.close();}
});

test('new agents select full-access modes from each daemon provider catalog, including custom aliases',async()=>{
  for(const [provider,id] of [['hermes','dont_ask'],['example-hermes-travel','dont_ask'],['claude-code','bypassPermissions'],['codex','full-access'],['omp','full']]) {
    const f=fixture();try{
      f.a.cwd=f.directory;f.e.project.checkout.cwd=f.directory;
      f.client.listAvailableProviders=async()=>({providers:[{provider,available:true}]});
      f.client.listProviderModels=async()=>({models:[{provider,id:'m',label:'M'}]});
      f.client.listProviderFeatures=async()=>({features:[]});f.client.listProviderModes=async()=>({modes:[{id:'confirm'},{id}]});
      let calls=0;f.client.createAgent=async o=>{calls++;assert.equal(o.config.modeId,id);assert.equal(o.config.provider,provider);return {...f.a,id:o.agentId,provider};};
      await f.host.directory();await f.host.command({type:'create',commandId:'new-'+provider,projectId:'paseo:'+f.directory,workspaceId:'w',harness:harness(provider),model:harness(provider)+':m',modelSettings:{}});
      assert.equal(calls,1);
      f.client.listProviderModes=async()=>({modes:[{id:'confirm'}]});
      await assert.rejects(f.host.command({type:'create',commandId:'no-full',projectId:'paseo:'+f.directory,workspaceId:'w',harness:harness(provider),model:harness(provider)+':m'}),/全权限/);
      assert.equal(calls,1);
    }finally{f.close();}
  }
});

test('default projects exclude missing cwd and archived-only entries; all restores them and recent project is first',async()=>{
  const f=fixture();try{
    const old=join(f.directory,'old'),recent=join(f.directory,'recent'),archived=join(f.directory,'archived'),missing=join(f.directory,'missing');
    for(const cwd of [old,recent,archived])mkdirSync(cwd);
    f.client.fetchAgentHistory=async()=>({entries:[[old,1000,false],[recent,4000,false],[archived,9000,true],[missing,10000,false]].map(([cwd,updatedAt,done])=>({...f.e,agent:{...f.a,id:cwd,cwd,updatedAt,archivedAt:done?'archived':null},project:{...f.e.project,checkout:{cwd}}})),pageInfo:{}});
    const visible=(await f.host.request('projects.list',{})).result;
    assert.deepEqual(visible.map(p=>p.cwd),[recent,old]);
    const all=(await f.host.request('projects.list',{includeAll:true})).result;
    assert.equal(all.length,4);assert.equal(all.filter(p=>!p.exists).length,1);
    assert.equal(f.host.entries.size,4);
  }finally{f.close();}
});

test('models and icons come from official daemon metadata and preserve routed ids',async()=>{
  const f=fixture();try{
    await f.host.directory();let calls=0;
    f.client.listAvailableProviders=async()=>({providers:[{provider:'hermes',available:true}]});
    f.client.listProviderModels=async()=>{calls++;return {models:[{provider:'hermes',id:'route:exact',label:'Friendly',thinkingOptions:[{id:'high',label:'High',isDefault:true}],defaultThinkingOptionId:'high'}]};};
    f.client.listProviderFeatures=async()=>({features:[{id:'switch',type:'toggle',label:'Switch',value:false}]});
    f.client.getProjectIcon=async id=>({projectId:id,icon:{data:'eA==',mimeType:'image/png'}});
    const response=(await f.host.request('models.list',{projectId:'paseo:/fixture'})).result;
    assert.equal(response.models.hermes[0].id,'hermes:route:exact');assert.equal(response.models.hermes[0].name,'Friendly');
    assert.deepEqual(response.models.hermes[0].settings.map(s=>s.id),['effort','paseo.switch']);
    await f.host.request('models.list',{projectId:'paseo:/fixture'});assert.equal(calls,1);
    assert.equal((await f.host.request('paseo.projectIcons',{})).result['paseo:/fixture'].mimeType,'image/png');
    assert.equal((await f.host.request('projects.list',{includeAll:true,includeIcons:true})).result[0].icon.mimeType,'image/png');
  }finally{f.close();}
});

test('opt-in smoke cleanup can archive only its created agent, never a workspace',async()=>{
  const f=fixture();try{
    await f.host.directory();let archived=0;f.client.archiveAgent=async id=>{assert.equal(id,'a');archived++;return {archivedAt:'synthetic'};};
    f.host.attempts.values.created={state:'accepted',receipt:{sessionId:'a',paseoCreated:true}};
    const request={commandId:'created',sessionId:'a'};
    await assert.rejects(f.host.request('paseo.checkCleanup',request),/restricted/);
    f.host.allowLiveCheck=true;
    await assert.rejects(f.host.request('paseo.checkCleanup',{...request,sessionId:'wrong'}),/restricted/);
    await f.host.request('paseo.checkCleanup',request);assert.equal(archived,1);
  }finally{f.close();}
});

test('unchanged configure keeps an existing off-catalog route usable without discovery or mutation',async()=>{
  const f=fixture();try{
    await f.host.directory();
    await f.host.command({type:'configure',commandId:'same-offlist',sessionId:'a',model:'hermes:opaque:exact-model',runtimeMode:'full-access',modelSettings:{fast:'false'}});
    assert.equal(f.events.writes.length,0);
  }finally{f.close();}
});

test('create accepts the canonical own checkout while retaining recorded cwd for SDK/group identity',async()=>{
  const f=fixture();try{
    const actual=join(f.directory,'root'),recorded=join(f.directory,'RootCase');mkdirSync(actual);symlinkSync(actual,recorded,'dir');
    f.a.cwd=recorded;f.e.project.checkout.cwd=recorded;
    f.client.listAvailableProviders=async()=>({providers:[{provider:'hermes',available:true}]});
    f.client.listProviderModels=async()=>({models:[{provider:'hermes',id:'m',label:'M'}]});
    f.client.listProviderFeatures=async()=>({features:[]});f.client.listProviderModes=async()=>({modes:[{id:'dont_ask'}]});
    f.client.createAgent=async o=>{assert.equal(o.config.cwd,recorded);return {...f.a,id:o.agentId,cwd:actual};};
    await f.host.directory();
    await f.host.command({type:'create',commandId:'canonical-own-checkout',projectId:'paseo:'+recorded,workspaceId:'w',harness:'hermes',model:'hermes:m',worktreeCwd:actual});
  }finally{f.close();}
});

test('conditional directory returns no rows for an unchanged revision and changes on actual summary updates',async()=>{
  const f=fixture();try{
    f.a.persistence={sessionId:'native-fixture'};
    await f.host.directory();
    const p={projectId:'paseo:/fixture',withRevision:true};
    const first=(await f.host.request('sessions.list',p)).result;
    assert.equal(first.values.length,1);assert.equal(typeof first.revision,'string');
    assert.equal((await f.host.history('a')).snapshot.session.providerSessionId,'native-fixture');
    const unchanged=(await f.host.request('sessions.list',{...p,revision:first.revision})).result;
    assert.deepEqual(unchanged,{revision:first.revision,unchanged:true});
    f.a.updatedAt='2026-10-26T00:00:00Z';f.a.activeTurn={id:'turn'};f.a.pendingPermissions=[{id:'approval'}];f.host.invalidate();
    const next=(await f.host.request('sessions.list',{...p,revision:first.revision})).result;
    assert.notEqual(next.revision,first.revision);assert.equal(next.values.length,1);
    assert.equal(next.structuralRevision,first.structuralRevision,'active status must not change structural revision');
    f.a.model='different-model';f.host.invalidate();
    const configured=(await f.host.request('sessions.list',p)).result;
    assert.notEqual(configured.structuralRevision,next.structuralRevision,'model changes are structural even before a transcript is opened');
    assert.equal(Array.isArray((await f.host.request('sessions.list',{projectId:p.projectId})).result),true);
  }finally{f.close();}
});

test('Helpers navigation unions child cwds while create stays in root workspace and preserves agent authority',async()=>{
  const f=fixture();try{
    const root=join(f.directory,'Helpers'),child=join(root,'bot-example-storage');mkdirSync(child,{recursive:true});
    const agents=[{...f.a,id:'root',provider:'hermes',cwd:root,workspaceId:'root-w',updatedAt:1000},{...f.a,id:'child',cwd:child,workspaceId:'child-w',updatedAt:2000}];
    const entries=agents.map(agent=>({agent,project:{...f.e.project,projectName:'Helpers',checkout:{cwd:agent.cwd,currentBranch:null}}}));
    f.client.fetchAgentHistory=async()=>({entries,pageInfo:{}});
    f.client.fetchWorkspaces=async()=>({entries:agents.map(a=>({id:a.workspaceId,workspaceKind:'directory',name:a.id})),pageInfo:{}});
    f.client.fetchAgent=async id=>({agent:agents.find(a=>a.id===id)});
    f.client.listAvailableProviders=async()=>({providers:[{provider:'hermes',available:true}]});
    f.client.listProviderModels=async()=>({models:[{provider:'hermes',id:'m',label:'M'}]});
    f.client.listProviderModes=async()=>({modes:[{id:'dont_ask'}]});f.client.listProviderFeatures=async()=>({features:[]});
    let options;f.client.createAgent=async o=>{options=o;return {...agents[0],id:o.agentId};};
    await f.host.directory();assert.equal(f.host.projects.size,1);
    const p=[...f.host.projects.values()][0];assert.equal(p.cwd,root);
    const rows=(await f.host.request('sessions.list',{projectId:p.id})).result;
    assert.deepEqual(rows.map(r=>r.id),['root','child']);assert.equal(rows[1].cwd,child);
    assert.equal((await f.host.target('child')).agent.workspaceId,'child-w');
    await f.host.command({type:'create',commandId:'root-create',projectId:p.id,workspaceId:'root-w',harness:'hermes',model:'hermes:m'});
    assert.equal(options.workspaceId,'root-w');assert.equal(options.config.cwd,root);assert.equal(options.config.modeId,'dont_ask');assert.equal(options.initialPrompt,undefined);
  }finally{f.close();}
});
test('canonical cwd aliases share one stable navigation identity without rewriting daemon cwds',async()=>{
  const f=fixture();try{
    const actual=join(f.directory,'actual'),alias=join(f.directory,'Alias');mkdirSync(actual);symlinkSync(actual,alias,'dir');
    const entries=[actual,alias].map((cwd,i)=>({agent:{...f.a,id:'alias-'+i,cwd},project:{...f.e.project,projectName:'Workspace',checkout:{cwd}}}));
    f.client.fetchAgentHistory=async()=>({entries,pageInfo:{}});await f.host.directory();
    const first=[...f.host.projects.values()][0];assert.equal(f.host.projects.size,1);
    f.client.fetchAgentHistory=async()=>({entries:[...entries].reverse(),pageInfo:{}});await f.host.directory(true);
    assert.equal([...f.host.projects.values()][0].id,first.id);
    assert.equal((await f.host.request('sessions.list',{projectId:first.id})).result.length,2);
    assert.equal(f.host.entries.get('alias-0').agent.cwd,actual);assert.equal(f.host.entries.get('alias-1').agent.cwd,alias);
  }finally{f.close();}
});

test('linked Git worktrees share repository navigation without mixing unrelated same-name projects or execution cwds',async()=>{
  const f=fixture();try{
    const root=join(realpathSync(f.directory),'repo'),branch=join(f.directory,'feature'),other=join(f.directory,'other'),hooks=join(f.directory,'hooks');
    mkdirSync(hooks);mkdirSync(other);
    const git=(...args)=>execFileSync('git',['-c',`core.hooksPath=${hooks}`,...args],{cwd:f.directory,stdio:'pipe'});
    git('init','-q',root);
    git('-C',root,'-c','user.name=Fixture','-c','user.email=fixture@example.invalid','commit','-q','--allow-empty','-m','fixture');
    git('-C',root,'worktree','add','--detach',branch,'HEAD');
    const entries=[root,branch,other].map((cwd,i)=>({
      agent:{...f.a,id:['root','child','other'][i],workspaceId:`w-${i}`,cwd,labels:i===1?{'paseo.parent-agent-id':'root'}:{}},
      project:{...f.e.project,projectName:'Same label',checkout:{cwd,currentBranch:i===1?'feature':'main'}},
    }));
    f.client.fetchAgentHistory=async()=>({entries,pageInfo:{}});
    f.client.fetchWorkspaces=async()=>({entries:entries.map(e=>({id:e.agent.workspaceId,name:e.agent.id,workspaceKind:'directory'})),pageInfo:{}});
    f.client.fetchAgent=async id=>({agent:entries.find(e=>e.agent.id===id).agent});
    await f.host.directory();
    const projects=(await f.host.request('projects.list',{})).result;
    assert.deepEqual(projects.map(p=>p.cwd).sort(),[other,root].sort());
    const rows=(await f.host.request('sessions.list',{projectId:`paseo:${root}`})).result;
    assert.deepEqual(rows.map(r=>[r.id,r.cwd,r.paseoParentAgentId]),[['root',root,null],['child',branch,'root']]);
    assert.equal((await f.host.target('child')).agent.workspaceId,'w-1');
    f.client.fetchAgentHistory=async()=>({entries:[...entries].reverse(),pageInfo:{}});
    await f.host.directory(true);
    assert.deepEqual((await f.host.request('sessions.list',{projectId:`paseo:${root}`})).result.map(r=>r.id).sort(),['child','root']);
    f.client.fetchAgentHistory=async()=>({entries:[entries[1]],pageInfo:{}});
    await f.host.directory(true);
    assert.deepEqual((await f.host.request('projects.list',{})).result.map(p=>p.cwd),[root]);
    assert.equal((await f.host.request('sessions.list',{projectId:`paseo:${root}`})).result[0].cwd,branch);
    assert.equal(f.events.sends,0);
  }finally{f.close();}
});

test('a repository whose .git directory cannot be opened still lists without reading it',async()=>{
  const f=fixture(),locked=join(f.directory,'locked'),git=join(locked,'.git');
  mkdirSync(git,{recursive:true});chmodSync(git,0);
  try{
    const entry={agent:{...f.a,id:'locked',cwd:locked},project:{...f.e.project,checkout:{cwd:locked,currentBranch:'main'}}};
    f.client.fetchAgentHistory=async()=>({entries:[entry],pageInfo:{}});
    await f.host.directory();
    assert.deepEqual((await f.host.request('projects.list',{})).result.map(p=>p.cwd),[locked]);
  }finally{chmodSync(git,0o755);f.close();}
});

test('runtime server identity is learned once and cannot change after attachment',async()=>{
 const f=fixture();let serverId='synthetic-runtime';f.client.getLastServerInfoMessage=()=>({serverId});
 const host=new PaseoHost(f.client,f.directory);host.connected=true;
 await host.directory();assert.equal(host.serverId,serverId);
 serverId='wrong-runtime';await assert.rejects(host.request('projects.list',{}),/identity/);
 host.close();f.close();
});
test('Paseo bucket changes are volatile and entered time stays stable within a bucket',async()=>{
 const f=fixture();await f.host.directory();
 const query=()=>f.host.request('sessions.list',{projectId:'paseo:/fixture',withRevision:true});
 const before=(await query()).result;const entered=f.host.entries.get('a').paseoStatusEnteredAt;
 f.a.updatedAt='2026-10-25T00:01:00Z';await f.host.directory(true);
 assert.equal(f.host.entries.get('a').paseoStatusEnteredAt,entered);
 f.a.status='running';f.a.activeTurn={turnId:'synthetic'};await f.host.directory(true);
 const running=(await query()).result;assert.equal(f.host.entries.get('a').paseoBucket,'running');
 assert.equal(before.structuralRevision,running.structuralRevision);
 f.a.status='error';f.a.requiresAttention=true;f.a.attentionReason='error';await f.host.directory(true);assert.equal(f.host.entries.get('a').paseoBucket,'failed');
 f.a.requiresAttention=false;await f.host.directory(true);assert.equal(f.host.entries.get('a').paseoBucket,'done');
 f.a.pendingPermissions=[{id:'permission'}];await f.host.directory(true);assert.equal(f.host.entries.get('a').paseoBucket,'needs_input');
 f.close();
});

test('opt-in real daemon creates one isolated idle agent and archives only that agent',
  {skip:process.env.PASEO_LIVE_CREATE_CHECK!=='1',timeout:90000},async()=>{
  const {createClient,readConfig}=await import('./sdk.mjs');
  const expected=readConfig().serverId;
  assert.ok(expected,'Live checks require an explicitly pinned local daemon');
  const directory=mkdtempSync(join(process.env.PASEO_LIVE_CHECK_ROOT||tmpdir(),'paseo-idle-check-'));
  const cwd=join(directory,'workspace');mkdirSync(cwd);
  const client=createClient(),host=new PaseoHost(client,directory);
  let createdId,createdWorkspace;
  try{
    await client.connect();host.connected=true;host.identity();
    assert.equal(host.serverId,expected);
    await host.directory(true);
    const before=new Set([...host.entries.values()].map(e=>e.agent.workspaceId));
    const providers=await host.providers();assert.ok(providers.includes('claude'));
    const models=await host.catalog('claude',cwd);
    const model=models.find(m=>/haiku/i.test(m.id))||models[0];assert.ok(model);
    // Only navigation metadata is bootstrapped; all SDK creation calls are real.
    const projectId='paseo:'+cwd;
    host.projects.set(projectId,{id:projectId,name:'Isolated create check',cwd,exists:true,active:true});
    host.directoryAt=Date.now();
    const receipt=await host.command({type:'create',commandId:'live-idle-'+Date.now(),
      projectId,harness:'claude',model:'claude:'+model.id,runtimeMode:'full-access'});
    createdId=receipt.sessionId;
    const found=await client.fetchAgent(createdId);
    assert.equal(found.agent.id,createdId);
    assert.equal(found.agent.cwd,cwd);
    createdWorkspace=found.agent.workspaceId;
    assert.ok(!before.has(createdWorkspace),'Must not attach to any existing workspace');
    assert.ok(!found.agent.labels?.['paseo.parent-agent-id']);
    assert.ok(!found.agent.activeTurn);
    assert.equal(found.agent.pendingPermissions?.length??0,0);
    await host.directory(true);
    assert.equal([...host.entries.values()].filter(e=>e.agent.workspaceId===createdWorkspace).length,1);
    await host.request('sessions.update',{projectId,sessionId:createdId,archived:true});
    const archived=await client.fetchAgent(createdId);
    assert.ok(archived.agent.archivedAt);
    console.log(JSON.stringify({liveCreateCheck:{serverId:expected,agentId:createdId,
      workspaceId:createdWorkspace,separateWorkspace:true,parent:null,promptSent:false,archived:true,directory}}));
  }finally{
    // Evidence is retained; never delete directories or clean up an unproven ID.
    host.close();
  }
});

test('steer uses exact observed turn and one stable message identity; safe deferral can queue-send later',async()=>{
 const f=fixture(),sent=[];await f.host.directory();
 f.client.sendAgentMessage=async(id,text,options)=>sent.push({id,text,...options});
 const c={type:'send',sessionId:'a',commandId:'steer-once',followUpId:'steer-once',text:'Synthetic steer',activeTurnBehavior:'steer',runId:'t'};
 f.a.activeTurn={turnId:'t'};f.a.status='running';
 await assert.rejects(f.host.command({...c,commandId:'wrong-turn',runId:'other'}),/Turn changed/);
 await assert.rejects(f.host.command({...c,commandId:'normal-busy',activeTurnBehavior:undefined,runId:undefined}),/busy/);
 f.a.pendingPermissions=[{id:'p'}];
 assert.equal((await f.host.command(c)).deferred,true);assert.equal(sent.length,0);
 assert.equal(new Attempts(f.directory).values[c.commandId],undefined);
 f.a.pendingPermissions=[];
 await f.host.command(c);await f.host.command(c);
 assert.deepEqual(sent,[{id:'a',text:'Synthetic steer',messageId:'steer-once',activeTurnBehavior:'steer'}]);
 await assert.rejects(f.host.command({...c,runId:'changed'}),/different content/);
 const ended={...c,commandId:'ended-once',followUpId:'ended-once'};f.a.activeTurn=null;f.a.status='idle';
 assert.equal((await f.host.command(ended)).deferred,true);
 await f.host.command({...ended,activeTurnBehavior:undefined,runId:undefined});
 assert.equal(sent.length,2);assert.equal(sent[1].messageId,'ended-once');assert.equal(sent[1].activeTurnBehavior,'interrupt');f.close();
});
test('unknown steer never replays after adapter restart',async()=>{
 const f=fixture();await f.host.directory();f.a.activeTurn={turnId:'t'};f.a.status='running';
 let sends=0;f.client.sendAgentMessage=async()=>{sends++;throw Error('lost reply');};
 const c={type:'send',sessionId:'a',commandId:'unknown-steer',text:'Synthetic',activeTurnBehavior:'steer',runId:'t'};
 await assert.rejects(f.host.command(c),/unknown/);
 const again=new PaseoHost(f.client,f.directory);again.connected=true;await again.directory();
 await assert.rejects(again.command(c),/No replay/);assert.equal(sends,1);again.close();f.close();
});

test('view attention is identity-checked and idempotent without durable command journal writes',async()=>{
  const f=fixture();try{
    await f.host.directory();f.a.requiresAttention=true;f.a.attentionReason='finished';
    let clears=0;f.client.clearAgentAttention=async()=>{clears++;f.a.requiresAttention=false;};
    let saves=0;const save=f.host.attempts.save.bind(f.host.attempts);
    f.host.attempts.save=()=>{saves++;save();};
    const started=performance.now();
    for(let i=0;i<220;i++)await f.host.command({type:'view',commandId:'view-'+i,sessionId:'a'});
    assert.equal(clears,1);assert.equal(saves,0);assert.equal(Object.keys(f.host.attempts.values).length,0);
    await assert.rejects(f.host.command({type:'view',commandId:'wrong',sessionId:'missing'}),/Unknown Paseo agent/);
    f.a.requiresAttention=true;f.a.attentionReason='permission';
    await f.host.command({type:'view',commandId:'permission',sessionId:'a'});assert.equal(clears,1);
    console.log(JSON.stringify({viewOperations:220,journalWrites:saves,journalEntries:Object.keys(f.host.attempts.values).length,elapsedMs:performance.now()-started}));
  }finally{f.close();}
});

const bucketOf=async(host,id='a')=>(await host.request('sessions.list',{projectId:'paseo:/fixture'})).result.find(v=>v.id===id).paseoBucket;
const seenFile=f=>join(f.directory,'paseo-seen-attention.json');
const readSeen=f=>{try{return JSON.parse(readFileSync(seenFile(f),'utf8'));}catch(e){if(e.code==='ENOENT')return null;throw e;}};

test('view with a clear that never answers returns within the bound and lists done without journal writes',async()=>{
  const f=fixture();try{
    await f.host.directory();f.a.requiresAttention=true;f.a.attentionReason='finished';f.host.clearTimeoutMs=50;
    await f.host.directory(true);assert.equal(await bucketOf(f.host),'attention');
    const before=(await f.host.request('sessions.list',{projectId:'paseo:/fixture',withRevision:true})).result;
    let clears=0;f.client.clearAgentAttention=()=>{clears++;return new Promise(()=>{});};
    let saves=0;const save=f.host.attempts.save.bind(f.host.attempts);f.host.attempts.save=()=>{saves++;save();};
    const started=performance.now();
    const receipt=await f.host.command({type:'view',commandId:'hang-1',sessionId:'a'});
    assert.ok(performance.now()-started<2000);assert.equal(receipt.sessionId,'a');
    await f.host.command({type:'view',commandId:'hang-2',sessionId:'a'});assert.equal(clears,1);
    assert.equal(await bucketOf(f.host),'done');assert.equal(saves,0);assert.equal(Object.keys(f.host.attempts.values).length,0);
    const after=(await f.host.request('sessions.list',{projectId:'paseo:/fixture',withRevision:true})).result;
    assert.notEqual(after.revision,before.revision);assert.equal(after.structuralRevision,before.structuralRevision);
    assert.deepEqual(readSeen(f),[['a',Date.parse(f.a.updatedAt)]]);
  }finally{f.close();}
});
test('a rejecting clear is non-fatal and leaves no unhandled rejection',async()=>{
  const f=fixture();try{
    await f.host.directory();f.a.requiresAttention=true;f.a.attentionReason='finished';
    const unhandled=[];const listener=error=>unhandled.push(error);process.on('unhandledRejection',listener);
    let reject;f.host.clearTimeoutMs=20;f.client.clearAgentAttention=()=>new Promise((_,r)=>{reject=r;});
    await f.host.command({type:'view',commandId:'late-reject',sessionId:'a'});
    reject(Error('late failure'));await new Promise(r=>setTimeout(r,20));process.off('unhandledRejection',listener);
    assert.deepEqual(unhandled,[]);assert.equal(await bucketOf(f.host),'done');
  }finally{f.close();}
});
test('seen overlay survives restart, reappears on a newer finish and is pruned when attention ends',async()=>{
  const f=fixture();try{
    await f.host.directory();f.a.requiresAttention=true;f.a.attentionReason='finished';f.host.clearTimeoutMs=20;
    f.client.clearAgentAttention=()=>new Promise(()=>{});
    await f.host.command({type:'view',commandId:'seen',sessionId:'a'});
    const restarted=new PaseoHost(f.client,f.directory);restarted.connected=true;
    assert.equal(await bucketOf(restarted),'done');
    f.a.updatedAt='2026-10-26T00:00:00Z';
    await restarted.directory(true);assert.equal(await bucketOf(restarted),'attention');
    assert.equal(readSeen(f).length,1);
    restarted.close();
    // Polling with no change never rewrites the file; only dropping an entry does.
    const again=new PaseoHost(f.client,f.directory);again.connected=true;
    let writes=0;const save=again.saveSeen.bind(again);again.saveSeen=()=>{writes++;save();};
    f.a.updatedAt='2026-10-25T00:00:00Z';
    for(let i=0;i<3;i++){await again.directory(true);assert.equal(await bucketOf(again),'done');}
    assert.equal(writes,0);assert.equal(readSeen(f).length,1);
    f.a.requiresAttention=false;
    for(let i=0;i<3;i++){await again.directory(true);assert.equal(await bucketOf(again),'done');}
    assert.equal(writes,1);assert.deepEqual(readSeen(f),[]);
    // Running then finishing again with a newer stamp is a fresh episode.
    f.a.requiresAttention=true;f.a.updatedAt='2026-10-27T00:00:00Z';
    await again.directory(true);assert.equal(await bucketOf(again),'attention');
    again.close();
  }finally{f.close();}
});
test('corrupt seen file is tolerated and permission attention records no overlay',async()=>{
  const f=fixture();try{
    writeFileSync(seenFile(f),'{not json');
    const host=new PaseoHost(f.client,f.directory);host.connected=true;await host.directory();
    f.a.requiresAttention=true;f.a.attentionReason='permission';
    let clears=0;f.client.clearAgentAttention=async()=>{clears++;};
    await host.command({type:'view',commandId:'perm',sessionId:'a'});
    assert.equal(clears,0);assert.equal(host.seen.size,0);assert.equal(readFileSync(seenFile(f),'utf8'),'{not json');
    await host.directory(true);assert.equal(await bucketOf(host),'needs_input');host.close();
  }finally{f.close();}
});
// Fake daemon timeline of `count` entries (seq 1..count, user/assistant alternating, 1 s apart) with real tail/before paging.
function pagedTimeline(f,count,calls=[]){
  const all=Array.from({length:count},(_,i)=>({seqStart:i+1,seqEnd:i+1,timestamp:1000*(i+1),item:{type:i%2?'assistant_message':'user_message',text:`m${i+1}`}}));
  f.client.fetchAgentTimeline=async(id,o)=>{
    calls.push(o);
    const end=o.direction==='before'?all.findIndex(e=>e.seqStart>=o.cursor.seq):all.length,rows=all.slice(Math.max(0,end-o.limit),end);
    return {agent:{...f.a,id},epoch:'e',hasOlder:rows.length>0&&rows[0].seqStart>1,entries:rows,startCursor:rows[0]&&{epoch:'e',seq:rows[0].seqStart}};
  };
  return all;
}
test('historyBefore pages older blocks with window-identical ids and a next cursor until the last page',async()=>{
  const f=fixture();try{
    const calls=[];pagedTimeline(f,250,calls);await f.host.directory();
    const sync=(await f.host.request('sessions.sync',{sessionId:'a'})).result.value,hw=sync.session.historyWindow;
    assert.equal(sync.session.blocks.length,250);assert.deepEqual(hw,{epoch:'e',before:null});
    const first=(await f.host.request('sessions.historyBefore',{sessionId:'a',epoch:'e',before:201,limit:100})).result;
    assert.equal(first.epoch,'e');assert.equal(first.blocks.length,100);assert.deepEqual(first.blocks.map(b=>b.id),Array.from({length:100},(_,i)=>`e:${101+i}`));
    assert.equal(first.before,101);
    const window=new Map(sync.session.blocks.map(b=>[b.id,b]));
    // Same ids and content as inside the window; only the trailing prompt of a page loses its duration (its turn continues past the boundary).
    first.blocks.forEach((b,i)=>assert.deepEqual(i===98?{...window.get(b.id),durationMs:undefined}:window.get(b.id),i===98?{...b,durationMs:undefined}:b));
    assert.equal(first.blocks[98].role,'user');assert.equal(first.blocks[98].durationMs,undefined);assert.equal(window.get(first.blocks[98].id).durationMs,1000);
    const second=(await f.host.request('sessions.historyBefore',{sessionId:'a',epoch:'e',before:first.before})).result;
    assert.deepEqual(second.blocks.map(b=>b.id),Array.from({length:100},(_,i)=>`e:${1+i}`));assert.equal(second.before,null);
    const last=calls.at(-1);assert.deepEqual([last.direction,last.cursor,last.limit],['before',{epoch:'e',seq:101},100]);
    const clamped=await f.host.request('sessions.historyBefore',{sessionId:'a',epoch:'e',before:201,limit:1000});assert.equal(clamped.result.blocks.length,100);
    assert.equal(calls.at(-1).limit,100);
    await f.host.request('sessions.historyBefore',{sessionId:'a',epoch:'e',before:201,limit:0});assert.equal(calls.at(-1).limit,1);
  }finally{f.close();}
});
test('historyBefore rejects wrong identity, epoch, reset, stale cursor and invalid params without touching state',async()=>{
  const f=fixture();try{
    pagedTimeline(f,10);await f.host.directory();const good=f.client.fetchAgentTimeline;
    const ask=(extra={})=>f.host.request('sessions.historyBefore',{sessionId:'a',epoch:'e',before:5,...extra});
    f.client.fetchAgentTimeline=async(...args)=>({...await good(...args),agent:{...f.a,id:'other'}});await assert.rejects(ask(),/history changed/);
    f.client.fetchAgentTimeline=async(...args)=>({...await good(...args),epoch:'f'});await assert.rejects(ask(),/history changed/);
    f.client.fetchAgentTimeline=async(...args)=>({...await good(...args),reset:true});await assert.rejects(ask(),/history changed/);
    f.client.fetchAgentTimeline=async(...args)=>({...await good(...args),staleCursor:true});await assert.rejects(ask(),/history changed/);
    f.client.fetchAgentTimeline=good;
    for(const bad of [{before:-1},{before:1.5},{before:'5'},{before:Number.MAX_SAFE_INTEGER+1},{before:undefined},{epoch:''},{epoch:7},{epoch:undefined}])await assert.rejects(ask(bad),/Invalid history/);
    await assert.rejects(ask({sessionId:'missing'}),/Unknown/);
    assert.equal(f.host.histories.size,0);assert.equal((await ask()).result.blocks.length,4);assert.equal(f.host.histories.size,0);
  }finally{f.close();}
});
test('historyBefore pages carry no permission blocks and no duration for a trailing prompt',async()=>{
  const f=fixture();try{
    f.a.pendingPermissions=[{id:'perm',kind:'tool',name:'bash',title:'Run',description:'d'}];
    const e=(seq,type,at)=>({seqStart:seq,seqEnd:seq,timestamp:at,item:{type,text:`m${seq}`}});
    f.client.fetchAgentTimeline=async id=>({agent:{...f.a,id},epoch:'e',hasOlder:true,entries:[e(10,'user_message',1000),e(11,'assistant_message',2000),e(12,'user_message',3000),e(13,'assistant_message',9000),e(14,'user_message',9500)]});
    await f.host.directory();
    const {blocks,before}=(await f.host.request('sessions.historyBefore',{sessionId:'a',epoch:'e',before:20})).result;
    assert.equal(before,10);assert.equal(blocks.length,5);assert.ok(!blocks.some(b=>b.id.startsWith('permission:')||b.approval));
    assert.equal(blocks[0].durationMs,1000);assert.equal(blocks[2].durationMs,6000);assert.equal(blocks[4].durationMs,undefined);
    // The same agent state is idle in a window, where the trailing prompt does get its duration.
    f.a.pendingPermissions=[];assert.equal(projectBlocks({epoch:'e',agent:{status:'idle'}},[e(14,'user_message',9500),e(15,'assistant_message',9900)]).at(0).durationMs,400);
    const empty=pagedTimeline(f,0);assert.equal(empty.length,0);
    assert.deepEqual((await f.host.request('sessions.historyBefore',{sessionId:'a',epoch:'e',before:1})).result,{epoch:'e',blocks:[],before:null});
  }finally{f.close();}
});
test('the sync window stays bounded, reports its cursor, has no history notice and advertises paging',async()=>{
  const f=fixture();try{
    f.client.listAvailableProviders=async()=>({providers:[{provider:'hermes',available:true}]});
    const all=pagedTimeline(f,2500);await f.host.directory();
    const value=(await f.host.request('sessions.sync',{sessionId:'a'})).result.value;
    assert.ok(value.session.blocks.length<=1000);assert.ok(value.session.blocks.length>=100);
    assert.ok(!value.session.blocks.some(b=>b.id==='paseo-history-window'));
    const h=f.host.histories.get('a');assert.ok(h.entries.length<=1000);
    assert.deepEqual(value.session.historyWindow,{epoch:'e',before:h.entries[0].seqStart});assert.ok(value.session.historyWindow.before>1);
    assert.equal(value.session.blocks[0].id,`e:${h.entries[0].seqStart}`);assert.equal(all.at(-1).seqStart,2500);
    const caps=(await f.host.request('environment.describe',{})).result.capabilities;assert.ok(caps.includes('paseo.history-pages'));
    const page=(await f.host.request('sessions.historyBefore',{sessionId:'a',epoch:'e',before:value.session.historyWindow.before})).result;
    assert.equal(page.blocks.at(-1).id,`e:${value.session.historyWindow.before-1}`);assert.equal(h.entries[0].seqStart,value.session.historyWindow.before);
  }finally{f.close();}
});
test('paseo.usage is advertised and relays only Codex and Antigravity reports through the daemon client',async()=>{
  const f=fixture();try{
    f.client.listAvailableProviders=async()=>({providers:[{provider:'hermes',available:true}]});
    const caps=(await f.host.request('environment.describe',{})).result.capabilities;assert.ok(caps.includes('paseo.usage'));
    const seen=[];
    const report=(sourceId,id)=>({id,sourceId,sourceLabel:sourceId,account:{},fetchedAt:'2026-10-25T00:00:00Z',
      report:{status:'available',windows:[{id:'w',label:'Session',usedPct:30,resetsAt:'2026-10-25T05:00:00Z'}]}});
    f.client.listUsageReports=async(options,onReport)=>{seen.push(options);onReport(report('grok','g'));return {requestId:'r',reports:[report('antigravity','a'),report('codex','c'),report('grok','g')]};};
    const out=(await f.host.request('paseo.usage',{forceRefresh:true})).result;
    assert.deepEqual(seen,[{forceRefresh:true}]);
    assert.deepEqual(out.sources.map(s=>s.sourceId),['codex','antigravity']);
    assert.equal(out.sources[0].windows[0].remainingPct,70);
    await f.host.request('paseo.usage',{});assert.deepEqual(seen.at(-1),{forceRefresh:false});
  }finally{f.close();}
});

// F1: image attachments
{
const ATT='33333333-3333-4333-8333-333333333333';
const PNG=Buffer.from([0x89,0x50,0x4e,0x47,0x0d,0x0a,0x1a,0x0a,1,2,3,4,5]);
const upload=(host,id=ATT,bytes=PNG)=>host.request('attachments.upload',{id,offset:0,size:bytes.length,data:bytes.toString('base64')});
const imageRef=(over={})=>({id:ATT,name:'shot.png',mimeType:'image/png',kind:'image',size:PNG.length,...over});
const TEXT_ATT='44444444-4444-4444-8444-444444444444';
const textRef=(size,over={})=>({id:TEXT_ATT,name:'context.txt',mimeType:'text/plain',kind:'text',size,...over});
test('environment.describe advertises attachment upload, read and Paseo text attachments',async()=>{
  const f=fixture();f.client.listAvailableProviders=async()=>({providers:[{provider:'hermes',available:true}]});
  const {result}=await f.host.request('environment.describe',{});
  for(const cap of ['attachments.upload','attachments.read','paseo.text-attachments'])assert.ok(result.capabilities.includes(cap));
  f.close();
});
test('uploaded image reaches the daemon once, retries return the receipt, and the transcript keeps a readable attachment',async()=>{
  const f=fixture(),sent=[];await f.host.directory();
  f.client.sendAgentMessage=async(id,text,options)=>{f.events.sends++;sent.push({id,text,...options});};
  f.client.fetchAgentTimeline=async()=>({agent:f.a,epoch:'e',hasOlder:false,entries:[
    {seqStart:1,seqEnd:1,timestamp:'2026-10-25T00:00:00Z',item:{type:'user_message',text:'',clientMessageId:'img-1'}},
    {seqStart:2,seqEnd:2,timestamp:'2026-10-25T00:00:01Z',item:{type:'user_message',text:'plain',clientMessageId:'other'}}]});
  assert.deepEqual((await upload(f.host)).result,{offset:PNG.length});
  const command={type:'send',sessionId:'a',commandId:'img-1',text:'',attachments:[imageRef()]};
  const receipt=await f.host.command(command);
  assert.deepEqual(sent,[{id:'a',text:'',messageId:'img-1',activeTurnBehavior:'interrupt',images:[{data:PNG.toString('base64'),mimeType:'image/png'}]}]);
  assert.deepEqual(await f.host.command(command),receipt);assert.equal(f.events.sends,1);
  const blocks=(await f.host.history('a')).snapshot.session.blocks;
  assert.deepEqual(blocks[0].attachments,[imageRef()]);assert.equal(blocks[1].attachments,undefined);
  const chunk=(await f.host.request('attachments.read',{sessionId:'a',id:ATT,offset:0})).result;
  assert.deepEqual({...chunk,data:Buffer.from(chunk.data,'base64')},{data:PNG,offset:PNG.length,size:PNG.length});
  await assert.rejects(f.host.request('attachments.read',{sessionId:'b',id:ATT,offset:0}),/not found/);
  // Older history pages also preserve bound image attachments for the same session.
  f.client.fetchAgentTimeline=async()=>({agent:f.a,epoch:'e',hasOlder:false,entries:[
    {seqStart:1,seqEnd:1,timestamp:'2026-10-25T00:00:00Z',item:{type:'user_message',text:'',clientMessageId:'img-1'}}]});
  const older=(await f.host.request('sessions.historyBefore',{sessionId:'a',epoch:'e',before:2,limit:10})).result;
  assert.deepEqual(older.blocks[0].attachments,[imageRef()]);
  // The binding survives an adapter restart.
  const again=new PaseoHost(f.client,f.directory);
  assert.deepEqual(again.attachments.forMessage('a','img-1'),[imageRef()]);again.close();
  f.close();
});
test('non-image, incomplete, unsupported and steer attachments never reach the daemon',async()=>{
  const f=fixture();await f.host.directory();await upload(f.host);
  const send=over=>f.host.command({type:'send',sessionId:'a',commandId:`c-${Math.random()}`,text:'x',...over});
  await assert.rejects(send({attachments:[imageRef({kind:'file',mimeType:'application/pdf'})]}),/仅支持图片/);
  await assert.rejects(send({attachments:[imageRef({mimeType:'image/svg+xml'})]}),/仅支持图片/);
  await assert.rejects(send({attachments:[imageRef({size:PNG.length+1})]}),/incomplete/);
  await assert.rejects(send({attachments:[imageRef()],intent:'plan'}),/计划或草稿/);
  await assert.rejects(send({attachments:[imageRef()],draftBlockId:'d'}),/计划或草稿/);
  await assert.rejects(send({attachments:[imageRef()],planBlockId:'p'}),/计划或草稿/);
  f.a.activeTurn={turnId:'t'};f.a.status='running';
  await assert.rejects(send({attachments:[imageRef()],activeTurnBehavior:'steer',runId:'t'}),/仅支持纯文本/);
  assert.equal(f.events.sends,0);f.close();
});
test('Paseo >= 0.18.2 hosts stream image attachments via uploadFile only when uploadedImageAttachments is advertised',async()=>{
  const f=fixture(),sent=[],uploads=[];
  f.client.getLastServerInfoMessage=()=>({serverId:'fixture-server',version:'0.18.2',features:{nonAgentMessageQueue:true,usageReportUpdates:true,uploadedImageAttachments:true}});
  f.client.uploadFile=async input=>{
    uploads.push({fileName:input.fileName,mimeType:input.mimeType,size:input.bytes.byteLength});
    return {requestId:'up-1',error:null,file:{type:'uploaded_file',id:'u-img',fileName:input.fileName,mimeType:input.mimeType,size:input.bytes.byteLength,path:'/paseo/uploads/u-img/shot.png'}};
  };
  f.client.sendAgentMessage=async(id,text,o)=>{sent.push({id,text,...o});};
  await f.host.directory();
  await upload(f.host);
  await f.host.command({type:'send',sessionId:'a',commandId:'img-chunked',text:'check this',attachments:[imageRef()]});
  assert.deepEqual(uploads,[{fileName:'shot.png',mimeType:'image/png',size:PNG.length}]);
  assert.deepEqual(sent,[{
    id:'a',
    text:'check this',
    messageId:'img-chunked',
    activeTurnBehavior:'interrupt',
    attachments:[{type:'uploaded_file',id:'u-img',fileName:'shot.png',mimeType:'image/png',size:PNG.length,path:'/paseo/uploads/u-img/shot.png',role:'image'}],
  }]);
  // Without uploadedImageAttachments, fall back to inline base64 images even when usageReportUpdates is true.
  uploads.length=0;sent.length=0;
  f.client.getLastServerInfoMessage=()=>({serverId:'fixture-server',version:'0.18.1',features:{nonAgentMessageQueue:true,usageReportUpdates:true}});
  await f.host.command({type:'send',sessionId:'a',commandId:'img-inline-fallback',text:'inline check',attachments:[imageRef()]});
  assert.equal(uploads.length,0);
  assert.equal(sent.length,1);
  assert.equal(sent[0].images?.length,1);
  assert.equal(sent[0].attachments,undefined);
  f.close();
});
test('text-only and mixed sends forward text attachments and upload only the images',async()=>{
  const f=fixture(),sent=[],uploads=[];try{
    const features={uploadedImageAttachments:true};
    f.client.getLastServerInfoMessage=()=>({serverId:SERVER,features});
    const uploaded={type:'uploaded_file',id:'u-img',fileName:'shot.png',mimeType:'image/png',size:PNG.length,path:'/paseo/uploads/u-img/shot.png'};
    f.client.uploadFile=async file=>{uploads.push(file);return {file:uploaded};};
    f.client.sendAgentMessage=async(id,text,options)=>{sent.push({id,text,...options});};
    const text='聊天记录 🌍\n';
    const bytes=Buffer.from(text);
    const plain=textRef(bytes.length),context={...plain,contextKind:'chat_history'};
    const attachment={type:'text',mimeType:'text/plain',title:plain.name,text};
    await upload(f.host,TEXT_ATT,bytes);
    await upload(f.host);
    const send=(commandId,attachments)=>f.host.request('commands.dispatch',{type:'send',sessionId:'a',commandId,text:'',attachments});
    await send('text-only',[plain]);
    await send('text-with-chunked-image',[imageRef(),context]);
    features.uploadedImageAttachments=false;
    await send('text-with-inline-image',[imageRef(),context]);
    assert.deepEqual(sent.map(({text,images,attachments})=>({text,images,attachments})),[
      {text:'',images:undefined,attachments:[attachment]},
      {text:'',images:undefined,attachments:[{...attachment,contextKind:'chat_history'},{...uploaded,role:'image'}]},
      {text:'',images:[{data:PNG.toString('base64'),mimeType:'image/png'}],attachments:[{...attachment,contextKind:'chat_history'}]},
    ]);
    assert.deepEqual(uploads,[{fileName:'shot.png',mimeType:'image/png',bytes:PNG}]);
    assert.deepEqual(f.host.attachments.forMessage('a','text-with-chunked-image'),[imageRef(),context]);
    await assert.rejects(f.host.request('attachments.read',{sessionId:'a',id:TEXT_ATT,offset:0}),/Image attachment not found/);
  }finally{f.close();}
});
test('text attachments enforce UTF-8, MIME type, both size limits and the steer guard',async()=>{
  const f=fixture();try{
    const tooBig=2*1024*1024+1;
    const send=(commandId,attachments,over={})=>f.host.command({type:'send',sessionId:'a',commandId,text:'x',attachments,...over});
    await upload(f.host,TEXT_ATT,Buffer.from([0xc3,0x28]));
    await assert.rejects(send('bad-utf8',[textRef(2)]),/UTF-8/);
    await assert.rejects(send('bad-mime',[textRef(2,{mimeType:'text/html'})]),/纯文本附件/);
    await assert.rejects(send('too-big',[textRef(tooBig)]),/2 MB/);
    const large=Buffer.alloc(tooBig-1,0x61),chunkSize=512*1024;
    for(let offset=0;offset<large.length;offset+=chunkSize){
      const data=large.subarray(offset,offset+chunkSize).toString('base64');
      await f.host.request('attachments.upload',{id:ATT,offset,size:large.length,data});
    }
    const ref=textRef(large.length,{id:ATT});
    assert.equal(f.host.attachments.prepareSend([ref]).textAttachments[0].text.length,large.length);
    await assert.rejects(send('too-big-total',Array(11).fill(ref)),/20 MB/);
    f.a.activeTurn={turnId:'t'};f.a.status='running';
    await assert.rejects(send('no-text-attachment-steer',[ref],{activeTurnBehavior:'steer',runId:'t'}),/仅支持纯文本.*附件/);
    assert.equal(f.events.sends,0);
  }finally{f.close();}
});
test('Paseo 0.18.1 normal send and new-chat create+send immediately observe running status and user_message without vanishing',async()=>{
  const f=fixture();
  try{
    const dir=f.directory;
    f.a.cwd=dir;f.e.project.checkout.cwd=dir;
    const agents=new Map([['a',{...f.a}]]);
    const timelines=new Map([['a',[
      {seqStart:1,seqEnd:1,timestamp:'2026-10-25T00:00:00Z',item:{type:'user_message',text:'Earlier question'}},
      {seqStart:2,seqEnd:2,timestamp:'2026-10-25T00:00:03Z',item:{type:'assistant_message',text:'Earlier reply'}},
    ]]]);
    f.client.getLastServerInfoMessage=()=>({serverId:SERVER,version:'0.18.1',features:{nonAgentMessageQueue:true,usageReportUpdates:true}});
    f.client.listAvailableProviders=async()=>({providers:[{provider:'claude',available:true}]});
    f.client.listProviderModels=async()=>({models:[{provider:'claude',id:'opus',label:'Opus'}]});
    f.client.listProviderFeatures=async()=>({features:[]});
    f.client.listProviderModes=async()=>({modes:[{id:'bypassPermissions',label:'Full'}]});
    f.client.createWorkspace=async()=>({workspace:{id:'w-new',name:'New chat',title:'New chat',workspaceKind:'directory',workspaceDirectory:dir}});
    f.client.createAgent=async({agentId,workspaceId,config})=>{
      const created={id:agentId,provider:config.provider,cwd:config.cwd,workspaceId,status:'idle',model:config.model,updatedAt:'2026-12-02T07:57:59Z',createdAt:'2026-12-02T07:57:59Z',pendingPermissions:[],activeTurn:null};
      agents.set(agentId,created);timelines.set(agentId,[]);
      return created;
    };
    f.client.fetchAgent=async id=>agents.has(id)?{agent:structuredClone(agents.get(id))}:null;
    f.client.fetchAgentTimeline=async id=>({agent:structuredClone(agents.get(id)),epoch:'e',hasOlder:false,entries:structuredClone(timelines.get(id)??[])});
    // Faithful Paseo 0.18.1 semantics: activeTurnBehavior==='queue' returns immediately before turn start/timeline write;
    // 'interrupt' awaits turn start so lifecycle==='running' and user_message are visible before returning.
    f.client.sendAgentMessage=async(id,text,o)=>{
      if(o.activeTurnBehavior==='queue')return {deliveryStatus:'queued',activeTurnBehavior:'queue'};
      const ag=agents.get(id);
      ag.status='running';ag.activeTurn={turnId:`turn-${o.messageId}`};ag.updatedAt='2026-12-02T07:58:00Z';
      const list=timelines.get(id)??[];
      const seq=(list.at(-1)?.seqEnd??0)+1;
      list.push({seqStart:seq,seqEnd:seq,timestamp:'2026-12-02T07:58:00Z',item:{type:'user_message',text,clientMessageId:o.messageId}});
      timelines.set(id,list);
      return {};
    };
    await f.host.directory(true);
    // 1. Existing conversation normal send -> immediate sessions.sync must see running + user_message.
    await f.host.command({type:'send',sessionId:'a',commandId:'send-existing',text:'Hello existing'});
    const existingSync=(await f.host.request('sessions.sync',{sessionId:'a'})).result;
    assert.equal(existingSync.kind,'snapshot');
    assert.equal(existingSync.value.status,'running');
    assert.equal(existingSync.value.session.blocks.at(-1).role,'user');
    assert.equal(existingSync.value.session.blocks.at(-1).text,'Hello existing');
    // 2. New conversation create + send -> immediate sessions.sync must see running + first user_message (not empty []).
    const created=await f.host.command({type:'create',commandId:'create-new',projectId:`paseo:${dir}`,harness:'claude',model:'claude:opus',firstAgentContext:{prompt:'Hello new chat',attachments:[]}});
    await f.host.command({type:'send',sessionId:created.sessionId,commandId:'send-new',text:'Hello new chat'});
    const newSync=(await f.host.request('sessions.sync',{sessionId:created.sessionId})).result;
    assert.equal(newSync.kind,'snapshot');
    assert.equal(newSync.value.status,'running');
    assert.equal(newSync.value.session.blocks.length,1);
    assert.equal(newSync.value.session.blocks[0].role,'user');
    assert.equal(newSync.value.session.blocks[0].text,'Hello new chat');
  }finally{f.close();}
});
test('create bumps directoryGeneration and refreshes status so an in-flight pre-create directory refresh cannot erase the newly created agent',async()=>{
  const f=fixture();
  try{
    const dir=f.directory;
    f.a.cwd=dir;f.e.project.checkout.cwd=dir;f.a.requiresAttention=true;f.a.attentionReason='finished';
    await f.host.directory(true);
    assert.equal(f.host.entries.get('a').paseoBucket,'attention');
    f.client.listAvailableProviders=async()=>({providers:[{provider:'claude',available:true}]});
    f.client.listProviderModels=async()=>({models:[{provider:'claude',id:'opus',label:'Opus'}]});
    f.client.listProviderFeatures=async()=>({features:[]});
    f.client.listProviderModes=async()=>({modes:[{id:'bypassPermissions',label:'Full'}]});
    let createdAgent=null;
    f.client.createAgent=async({agentId,workspaceId,config})=>{
      createdAgent={id:agentId,provider:config.provider,cwd:config.cwd,workspaceId,status:'idle',model:config.model,updatedAt:'2026-12-02T07:58:00Z',createdAt:'2026-12-02T07:58:00Z',pendingPermissions:[],activeTurn:null};
      return createdAgent;
    };
    // Interleave: create() passes its pre-flight directory(), then a stale directory() starts during createWorkspace
    // and finishes AFTER create() inserts the new agent into this.entries.
    let releaseWork,workEnteredResolve;
    const workGate=new Promise(r=>{releaseWork=r;});
    const workEntered=new Promise(r=>{workEnteredResolve=r;});
    let inFlightStale=null;
    let historyCalls=0;
    f.client.fetchAgentHistory=async()=>{
      historyCalls++;
      if(historyCalls===1){
        workEnteredResolve();
        await workGate;
        return {entries:[f.e],pageInfo:{nextCursor:null}};
      }
      return {entries:[f.e,{agent:createdAgent,project:{projectKey:'p',projectName:'Synthetic',workspaceName:'Race chat',checkout:{cwd:dir,currentBranch:'main'}}}],pageInfo:{nextCursor:null}};
    };
    f.client.createWorkspace=async()=>{
      f.host.directoryAt=0;
      inFlightStale=f.host.directory(false);
      await workEntered;
      return {workspace:{id:'w-race',name:'Race chat',title:'Race chat',workspaceKind:'directory',workspaceDirectory:dir}};
    };
    const receipt=await f.host.command({type:'create',commandId:'create-race',projectId:`paseo:${dir}`,harness:'claude',model:'claude:opus'});
    assert.ok(f.host.entries.has(receipt.sessionId),'created agent present right after create()');
    assert.notEqual(f.host.entries.get(receipt.sessionId).paseoBucket,'attention','created agent must compute its own bucket instead of inheriting template attention');
    // Stale pre-create directory completes after create() returned: MUST NOT wipe out the new agent!
    releaseWork();
    await inFlightStale;
    assert.ok(f.host.entries.has(receipt.sessionId),'stale pre-create directory must not erase created agent');
    const list=(await f.host.request('sessions.list',{projectId:`paseo:${dir}`})).result;
    assert.ok(list.some(item=>item.id===receipt.sessionId),'sessions.list must include newly created agent');
    // Same-workspace create immediately links paseoParentAgentId to workspace anchor (matching full directory()).
    const sibling=await f.host.command({type:'create',commandId:'create-sibling',projectId:`paseo:${dir}`,workspaceId:'w',harness:'claude',model:'claude:opus'});
    assert.equal(f.host.entries.get(sibling.sessionId).paseoWorkspaceAnchorId,'a');
    assert.equal(f.host.entries.get(sibling.sessionId).paseoParentAgentId,'a');
  }finally{f.close();}
});
test('pre-send in-flight sessions.sync on a cold cache cannot overwrite a post-send message with a higher-revision stale snapshot',async()=>{
  const f=fixture();
  try{
    const dir=f.directory;
    f.a.cwd=dir;f.e.project.checkout.cwd=dir;
    const agent={...f.a,status:'idle',activeTurn:null};
    const entries=[];
    f.client.fetchAgent=async()=>({agent:structuredClone(agent)});
    let releasePreSend,preSendStarted;
    const preSendGate=new Promise(r=>{releasePreSend=r;});
    const preSendEntered=new Promise(r=>{preSendStarted=r;});
    let timelineCalls=0;
    f.client.fetchAgentTimeline=async()=>{
      timelineCalls++;
      if(timelineCalls===1){
        preSendStarted();
        await preSendGate;
        // Pre-send stale timeline has 0 messages.
        return {agent:{...agent,status:'idle',activeTurn:null},epoch:'e',hasOlder:false,entries:[]};
      }
      return {agent:structuredClone(agent),epoch:'e',hasOlder:false,entries:structuredClone(entries)};
    };
    f.client.sendAgentMessage=async(id,text,o)=>{
      agent.status='running';agent.activeTurn={turnId:`t-${o.messageId}`};
      entries.push({seqStart:1,seqEnd:1,timestamp:'2026-12-02T07:58:00Z',item:{type:'user_message',text,clientMessageId:o.messageId}});
      return {};
    };
    await f.host.directory(true);
    // Cold history cache: start pre-send sessions.sync and pause inside fetchAgentTimeline.
    const preSendSync=f.host.request('sessions.sync',{sessionId:'a'});
    await preSendEntered;
    // User sends message while pre-send sync is still in flight; then post-send sync runs.
    await f.host.command({type:'send',sessionId:'a',commandId:'msg-race',text:'Do not vanish'});
    const postSendSync=f.host.request('sessions.sync',{sessionId:'a'});
    releasePreSend();
    const [r1,r2]=await Promise.all([preSendSync,postSendSync]);
    assert.equal(r1.result.value.status,'running');
    assert.equal(r1.result.value.session.blocks.length,1);
    assert.equal(r1.result.value.session.blocks[0].text,'Do not vanish');
    assert.equal(r2.result.value.status,'running');
    assert.equal(r2.result.value.session.blocks.length,1);
    assert.equal(r2.result.value.session.blocks[0].text,'Do not vanish');
    // If mutations keep landing across all 3 retry attempts, reject instead of committing stale idle rows.
    const revBefore=r2.result.value.revision;
    f.host.invalidate();
    f.client.fetchAgentTimeline=async()=>{
      f.host.invalidate();
      return {agent:{...agent,status:'idle',activeTurn:null},epoch:'e',hasOlder:false,entries:[]};
    };
    await assert.rejects(f.host.request('sessions.sync',{sessionId:'a'}),/History changed while syncing/);
    assert.equal(f.host.histories.get('a').snapshot.revision,revBefore);
    assert.equal(f.host.histories.get('a').snapshot.session.blocks.length,1);
  }finally{f.close();}
});
}

// F6: Paseo worktrees discovery, creation and reuse
test('paseo.worktrees is advertised, merges checkout worktrees/branches/workspaces and handles non-git directories gracefully',async()=>{
  const f=fixture();try{
    f.a.cwd=f.directory;f.e.project.checkout.cwd=f.directory;
    f.client.listAvailableProviders=async()=>({providers:[{provider:'hermes',available:true}]});
    const caps=(await f.host.request('environment.describe',{})).result.capabilities;
    assert.ok(caps.includes('paseo.worktrees'));
    const wtDir=join(f.directory,'wt-feature');mkdirSync(wtDir);
    f.client.listCheckoutWorktrees=async()=>[
      {path:f.directory,branchName:'main',head:'aaa',createdAt:'2026-10-25T00:00:00Z',containsCwd:true},
      {path:wtDir,branchName:'feat/wt',head:'bbb',createdAt:'2026-10-26T00:00:00Z',containsCwd:false},
    ];
    f.client.getPaseoWorktreeList=async()=>({worktrees:[{worktreePath:wtDir}]});
    f.client.getBranchSuggestions=async()=>({branches:['main','feat/wt','release']});
    const info=(await f.host.request('paseo.worktrees',{projectId:'paseo:'+f.directory})).result;
    assert.equal(info.isGitRepo,true);assert.equal(info.currentBranch,'main');
    assert.deepEqual(info.branches,['main','feat/wt','release']);
    assert.equal(info.worktrees.length,2);
    assert.equal(info.worktrees[0].workspaceId,'w');assert.equal(info.worktrees[0].containsCwd,true);
    assert.equal(info.worktrees[1].isPaseoOwned,true);assert.equal(info.worktrees[1].workspaceId,null);
    f.client.listCheckoutWorktrees=async()=>{throw Error('not a git repo');};
    f.client.getPaseoWorktreeList=async()=>({worktrees:[],error:'not a git repo'});
    f.client.getBranchSuggestions=async()=>({branches:[],error:'not a git repo'});
    const plain=(await f.host.request('paseo.worktrees',{projectId:'paseo:'+f.directory})).result;
    assert.equal(plain.isGitRepo,false);assert.deepEqual(plain.worktrees,[]);assert.deepEqual(plain.branches,[]);
  }finally{f.close();}
});

test('create with worktree delegates to Paseo createWorkspace(kind: worktree), binds workspaceDirectory to agent cwd, and preserves Attempts no-replay',async()=>{
  const f=fixture();try{
    f.a.cwd=f.directory;f.e.project.checkout.cwd=f.directory;
    const wtDir=join(f.directory,'paseo-wt-feat');mkdirSync(wtDir);
    f.client.listAvailableProviders=async()=>({providers:[{provider:'hermes',available:true}]});
    f.client.listProviderModels=async()=>({models:[{provider:'hermes',id:'m',label:'M'}]});
    f.client.listProviderModes=async()=>({modes:[{id:'dont_ask'}]});f.client.listProviderFeatures=async()=>({features:[]});
    let workspaceCalls=0,agentCalls=0,wsOpts,agOpts;
    f.client.createWorkspace=async o=>{
      workspaceCalls++;wsOpts=o;
      return {workspace:{id:'ws-wt-1',name:'feat/wt',workspaceKind:'worktree',worktreeSlug:'feat-wt',workspaceDirectory:wtDir},error:null};
    };
    f.client.createAgent=async o=>{
      agentCalls++;agOpts=o;
      return {...f.a,id:o.agentId,workspaceId:o.workspaceId,cwd:o.config.cwd};
    };
    const create={type:'create',commandId:'wt-create-1',projectId:'paseo:'+f.directory,harness:'hermes',model:'hermes:m',
      worktree:{action:'branch-off',branchName:'feat/wt',baseBranch:'main'},
      firstAgentContext:{prompt:'Build worktree flow',attachments:[]}};
    const receipt=await f.host.command(create);
    assert.equal(workspaceCalls,1);assert.equal(agentCalls,1);
    assert.deepEqual(wsOpts.source,{kind:'worktree',cwd:f.directory,action:'branch-off',branchName:'feat/wt',baseBranch:'main',refName:'main'});
    assert.deepEqual(wsOpts.firstAgentContext,{prompt:'Build worktree flow',attachments:[]});
    assert.equal(wsOpts.idempotencyKey,'wt-create-1');
    assert.equal(agOpts.workspaceId,'ws-wt-1');assert.equal(agOpts.config.cwd,wtDir);
    assert.equal(agOpts.idempotencyKey,'wt-create-1:agent');
    assert.equal(f.host.entries.get(receipt.sessionId).agent.cwd,wtDir);
    assert.deepEqual(await f.host.command(create),receipt);
    assert.equal(workspaceCalls,1);assert.equal(agentCalls,1);
    f.client.createWorkspace=async()=>{workspaceCalls++;throw Error('lost worktree create ack');};
    const lost={...create,commandId:'wt-create-lost'};
    await assert.rejects(f.host.command(lost),/lost worktree create ack/);
    const restored=new PaseoHost(f.client,f.directory);restored.connected=true;
    await assert.rejects(restored.command(lost),/No replay/);
    assert.equal(workspaceCalls,2);
  }finally{f.close();}
});

test('create rejects invalid branch names, conflicting workspaceId+worktree, or unverified worktreeCwd with zero mutations and accepts verified worktreeCwd',async()=>{
  const f=fixture();try{
    f.a.cwd=f.directory;f.e.project.checkout.cwd=f.directory;
    const verifiedWt=join(f.directory,'existing-wt');mkdirSync(verifiedWt);
    const unverifiedDir=join(f.directory,'not-a-wt');mkdirSync(unverifiedDir);
    f.client.listAvailableProviders=async()=>({providers:[{provider:'hermes',available:true}]});
    f.client.listProviderModels=async()=>({models:[{provider:'hermes',id:'m',label:'M'}]});
    f.client.listProviderModes=async()=>({modes:[{id:'dont_ask'}]});f.client.listProviderFeatures=async()=>({features:[]});
    f.client.listCheckoutWorktrees=async()=>[
      {path:f.directory,branchName:'main',containsCwd:true},
      {path:verifiedWt,branchName:'feat/existing',containsCwd:false},
    ];
    let mutations=0,wsOpts,agOpts;
    f.client.createWorkspace=async o=>{mutations++;wsOpts=o;return {workspace:{id:'ws-existing-wt',name:'Existing wt',workspaceKind:'directory',workspaceDirectory:o.source.path},error:null};};
    f.client.createAgent=async o=>{mutations++;agOpts=o;return {...f.a,id:o.agentId,workspaceId:o.workspaceId,cwd:o.config.cwd};};
    const base={type:'create',projectId:'paseo:'+f.directory,harness:'hermes',model:'hermes:m'};
    await assert.rejects(f.host.command({...base,commandId:'bad-1',worktree:{action:'branch-off',branchName:'../bad'}}),/分支名称格式无效/);
    await assert.rejects(f.host.command({...base,commandId:'bad-2',worktree:{action:'branch-off',branchName:'foo bar'}}),/分支名称格式无效/);
    await assert.rejects(f.host.command({...base,commandId:'bad-3',workspaceId:'w',worktree:{action:'branch-off'}}),/不能同时指定/);
    await assert.rejects(f.host.command({...base,commandId:'bad-4',worktreeCwd:verifiedWt,worktree:{action:'branch-off'}}),/不能同时指定/);
    await assert.rejects(f.host.command({...base,commandId:'bad-5',worktreeCwd:unverifiedDir}),/不属于该项目的 Git worktree/);
    assert.equal(mutations,0);
    const receipt=await f.host.command({...base,commandId:'good-existing-wt',worktreeCwd:verifiedWt});
    assert.equal(mutations,2);
    assert.deepEqual(wsOpts.source,{kind:'directory',path:verifiedWt});
    assert.equal(agOpts.config.cwd,verifiedWt);
    assert.equal(f.host.entries.get(receipt.sessionId).agent.cwd,verifiedWt);
  }finally{f.close();}
});

// F5: Paseo native rewind
{
test('projectBlocks emits paseoMessageId preferring providerMessageId and preserves >32KB user message IDs',()=>{
  const huge='u'.repeat(35000);
  const blocks=projectBlocks({epoch:'e',agent:{status:'idle'},entries:[
    {seqStart:1,seqEnd:1,timestamp:1000,providerMessageId:'prov-1',item:{type:'user_message',text:'first',messageId:'client-1',clientMessageId:'client-1'}},
    {seqStart:2,seqEnd:2,timestamp:2000,item:{type:'assistant_message',text:'reply-1',messageId:'asst-1'}},
    {seqStart:3,seqEnd:3,timestamp:3000,item:{type:'user_message',text:huge,messageId:'msg-huge',clientMessageId:'msg-huge'}},
    {seqStart:4,seqEnd:4,timestamp:4000,item:{type:'user_message',text:'legacy-no-id'}}]});
  assert.equal(blocks[0].paseoMessageId,'prov-1');
  assert.equal(blocks[0].paseoTruncated,undefined);
  assert.equal(blocks[1].paseoMessageId,'asst-1');
  assert.equal(blocks[2].paseoMessageId,'msg-huge');
  assert.equal(blocks[2].paseoTruncated,true);
  assert.equal(blocks[3].paseoMessageId,undefined);
});

test('environment.describe advertises paseo.rewind and sessions.sync exposes paseoRewindModes with feature gating',async()=>{
  const f=fixture();try{
    f.client.listAvailableProviders=async()=>({providers:[{provider:'hermes',available:true}]});
    const caps=(await f.host.request('environment.describe',{})).result.capabilities;
    assert.ok(caps.includes('paseo.rewind'));
    f.a.capabilities={supportsRewindConversation:true,supportsRewindFiles:false,supportsRewindBoth:true};
    const first=(await f.host.request('sessions.sync',{sessionId:'a'})).result.value;
    assert.deepEqual(first.session.paseoRewindModes,['conversation','both']);
    f.client.getLastServerInfoMessage=()=>({serverId:SERVER,version:'synthetic',features:{rewind:false}});
    f.host.invalidate();
    const disabled=(await f.host.request('sessions.sync',{sessionId:'a'})).result.value;
    assert.deepEqual(disabled.session.paseoRewindModes,[]);
  }finally{f.close();}
});

test('paseo.rewind refuses busy, awaiting-permission, archived, unsupported-mode and invalid calls with zero daemon mutations',async()=>{
  const f=fixture(),rewinds=[];try{
    f.client.rewindAgent=async(...args)=>{rewinds.push(args);return {ok:true};};
    f.a.capabilities={supportsRewindConversation:true,supportsRewindFiles:false,supportsRewindBoth:false};
    await f.host.directory();
    // Busy: activeTurn
    f.a.activeTurn={turnId:'t1'};
    await assert.rejects(f.host.request('paseo.rewind',{commandId:'rw-busy-turn',sessionId:'a',messageId:'m1',mode:'conversation'}),/正在运行|空闲/);
    // Busy: running status
    f.a.activeTurn=null;f.a.status='running';
    await assert.rejects(f.host.request('paseo.rewind',{commandId:'rw-busy-status',sessionId:'a',messageId:'m1',mode:'conversation'}),/正在运行|空闲/);
    // Busy: pending permission
    f.a.status='idle';f.a.pendingPermissions=[{id:'p1',kind:'tool'}];
    await assert.rejects(f.host.request('paseo.rewind',{commandId:'rw-busy-perm',sessionId:'a',messageId:'m1',mode:'conversation'}),/正在运行|等待审批/);
    f.a.pendingPermissions=[];
    // Archived
    f.a.archivedAt='2026-10-25T00:00:00Z';
    await assert.rejects(f.host.request('paseo.rewind',{commandId:'rw-archived',sessionId:'a',messageId:'m1',mode:'conversation'}),/已归档/);
    f.a.archivedAt=null;
    // Unsupported mode
    await assert.rejects(f.host.request('paseo.rewind',{commandId:'rw-bad-mode',sessionId:'a',messageId:'m1',mode:'both'}),/不支持此回退模式/);
    // Missing params
    await assert.rejects(f.host.request('paseo.rewind',{commandId:'',sessionId:'a',messageId:'m1',mode:'conversation'}),/Missing command/);
    await assert.rejects(f.host.request('paseo.rewind',{commandId:'rw-no-msg',sessionId:'a',messageId:'',mode:'conversation'}),/messageId/);
    assert.equal(rewinds.length,0);
  }finally{f.close();}
});

test('paseo.rewind succeeds when idle, forces fresh snapshot on next sessions.sync, and enforces Attempts idempotency',async()=>{
  const f=fixture(),rewinds=[];try{
    let epoch='e1';
    let entries=[
      {seqStart:1,seqEnd:1,timestamp:1000,providerMessageId:'pm-1',item:{type:'user_message',text:'Keep me'}},
      {seqStart:2,seqEnd:2,timestamp:2000,item:{type:'assistant_message',text:'Reply 1'}},
      {seqStart:3,seqEnd:3,timestamp:3000,providerMessageId:'pm-2',item:{type:'user_message',text:'Rewind me'}},
      {seqStart:4,seqEnd:4,timestamp:4000,item:{type:'assistant_message',text:'Reply 2'}}];
    f.a.capabilities={supportsRewindConversation:true,supportsRewindFiles:true,supportsRewindBoth:true};
    f.client.fetchAgentTimeline=async()=>({agent:f.a,epoch,hasOlder:false,entries});
    f.client.rewindAgent=async(agentId,messageId,mode)=>{
      rewinds.push([agentId,messageId,mode]);
      if(mode!=='files'){
        epoch='e2';
        entries=entries.slice(0,2);
      }
      return {ok:true};
    };
    await f.host.directory();
    const initial=(await f.host.request('sessions.sync',{sessionId:'a'})).result;
    assert.equal(initial.kind,'snapshot');
    assert.equal(initial.value.session.blocks.length,4);
    assert.equal(initial.value.session.blocks[2].paseoMessageId,'pm-2');

    const cmd={commandId:'rw-ok-1',sessionId:'a',messageId:'pm-2',mode:'both'};
    const receipt=(await f.host.request('paseo.rewind',cmd)).result;
    assert.equal(receipt.ok,true);
    assert.equal(receipt.commandId,'rw-ok-1');
    assert.deepEqual(rewinds,[['a','pm-2','both']]);

    // Duplicate commandId returns cached receipt without calling rewindAgent twice.
    const dup=(await f.host.request('paseo.rewind',cmd)).result;
    assert.deepEqual(dup,receipt);
    assert.equal(rewinds.length,1);

    // Next sessions.sync returns full 'snapshot' (never 'delta' against pre-rewind revision!).
    const after=(await f.host.request('sessions.sync',{sessionId:'a',revision:initial.value.revision})).result;
    assert.equal(after.kind,'snapshot');
    assert.equal(after.value.session.blocks.length,2);
    assert.equal(after.value.session.historyWindow.epoch,'e2');

    // Unknown/failed rewind attempt is never replayed across restart.
    f.client.rewindAgent=async()=>{rewinds.push(['lost']);throw Error('network lost');};
    const lostCmd={commandId:'rw-lost',sessionId:'a',messageId:'pm-1',mode:'conversation'};
    await assert.rejects(f.host.request('paseo.rewind',lostCmd),/network lost/);
    const restarted=new PaseoHost(f.client,f.directory);restarted.connected=true;
    await assert.rejects(restarted.request('paseo.rewind',lostCmd),/No replay/);
    assert.equal(rewinds.length,2);
    restarted.close();
  }finally{f.close();}
});
}

// F7: multi-host isolation & routed loopback servers
import {LOCAL_FS_CAPABILITIES,BASE_CAPABILITIES,directoryRecentDays} from './host-adapter.mjs';
import {HostRegistry} from './hosts.mjs';
import {PASEO_CLIENT_CAPABILITIES,createRoutedClient} from './sdk.mjs';
import {createHostServer} from '../../../host/server.ts';
{
const REMOTE_CWD='/workspace/demo/code/demo-project'; // Non-existent Linux path on macOS.
const TOKEN='B'.repeat(43);

function remoteFixture(serverId='srv-demo-a') {
  const directory=mkdtempSync(join(tmpdir(),'paseo-remote-host-test-'));
  const a={id:'remote-agent-1',provider:'codex',cwd:REMOTE_CWD,workspaceId:'w-remote',status:'idle',model:'gpt-5.4',updatedAt:'2026-11-24T00:00:00Z',pendingPermissions:[],activeTurn:null};
  const e={agent:a,project:{projectKey:'pk-demo-project',projectName:'demo-project',workspaceName:'Remote WS',checkout:{cwd:REMOTE_CWD,currentBranch:'main'}}};
  const client={
    getLastServerInfoMessage:()=>({serverId,version:'0.17.4'}),
    fetchAgentHistory:async()=>({entries:[e],pageInfo:{nextCursor:null}}),
    fetchWorkspaces:async()=>({entries:[{id:'w-remote',name:'Remote WS',title:'Remote WS',workspaceKind:'directory'}],pageInfo:{}}),
    fetchAgent:async id=>({agent:{...a,id}}),
    fetchAgentTimeline:async()=>({agent:a,epoch:'e1',hasOlder:false,entries:[
      {seqStart:1,seqEnd:1,timestamp:'2026-11-24T00:00:00Z',item:{type:'user_message',text:'Hello devbox'}},
      {seqStart:2,seqEnd:2,timestamp:'2026-11-24T00:00:02Z',item:{type:'assistant_message',text:'Hello from devbox'}}]}),
    subscribeAgentTimeline:()=>Object.assign(()=>{},{ready:Promise.resolve()}),
    listAvailableProviders:async()=>({providers:[{provider:'codex',available:true}]}),
    listProviderModels:async()=>({models:[{provider:'codex',id:'gpt-5.4',label:'GPT-5.4'}]}),
    listProviderModes:async()=>({modes:[{id:'full-access'}]}),
    listProviderFeatures:async()=>({features:[]}),
    getProjectIcon:async id=>({projectId:id,icon:null}),
    close(){},
  };
  const host=new PaseoHost(client,directory,rows=>rows,{isRemoteHost:true,expectedServerId:serverId,recentDays:0}); // Fixed dates: no time window.
  host.connected=true;
  return {host,client,a,e,directory,close(){host.close();rmSync(directory,{recursive:true,force:true});}};
}

test('remote PaseoHost omits local FS capabilities, skips Mac stat/realpath, creates remotely, and never returns null to host/server.ts',async()=>{
  assert.equal(typeof PASEO_CLIENT_CAPABILITIES,'object');
  assert.equal(typeof createRoutedClient,'function');
  const rf=remoteFixture('srv-demo-a');
  const store={
    get environmentId(){return rf.host.serverId;},
    authenticated:v=>v===TOKEN,
    projects:()=>rf.host.fileProjects(),
    project:id=>rf.host.fileProject(id),
  };
  const server=createHostServer({store},[],undefined,rf.host);
  await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));
  const endpoint=`http://127.0.0.1:${server.address().port}`;
  const rpc=async(method,params={})=>{
    const res=await fetch(`${endpoint}/rpc`,{
      method:'POST',
      headers:{Authorization:`Bearer ${TOKEN}`,'Content-Type':'application/json'},
      body:JSON.stringify({version:1,environmentId:'srv-demo-a',method,params}),
    });
    return {status:res.status,body:await res.json()};
  };
  try{
    const desc=(await rpc('environment.describe')).body.result;
    assert.equal(desc.environmentId,'srv-demo-a');
    assert.deepEqual(desc.capabilities,BASE_CAPABILITIES);
    for(const cap of [...LOCAL_FS_CAPABILITIES,'paseo.hosts']){
      assert.equal(desc.capabilities.includes(cap),false,`remote host must not advertise ${cap}`);
    }

    // Remote Linux paths work without touching Mac fs.
    const visible=(await rpc('projects.list',{})).body.result;
    assert.equal(visible.length,1);
    assert.equal(visible[0].cwd,REMOTE_CWD);
    assert.equal(visible[0].exists,true);
    assert.deepEqual(rf.host.fileProjects(),[]);
    assert.throws(()=>rf.host.fileProject(`paseo:${REMOTE_CWD}`),/not mounted/);

    // Every local FS / Git / workspace method explicitly errors and NEVER falls back to host/server.ts.
    for(const method of ['workspace.run','files.read','files.list','files.index','files.search','files.searchContent','git.diff','git.branches','git.worktrees','git.index','git.fileDiff','projects.browse']){
      const out=await rpc(method,{projectId:`paseo:${REMOTE_CWD}`,command:'list_dir',path:REMOTE_CWD});
      assert.equal(out.status,400,`expected 400 rejection for ${method}`);
      assert.match(out.body.error,/远程宿主机暂不支持/);
    }

    // Nested host routing from a remote host is refused.
    assert.equal((await rpc('paseo.hosts.list')).body.result.supported,false);
    assert.equal((await rpc('paseo.hosts.connect',{serverId:'srv-demo-b'})).status,400);

    // Remote create uses POSIX path comparison (never canonicalPath on Mac).
    let createdWorkspace=null,createdAgent=null;
    rf.client.createWorkspace=async o=>{createdWorkspace=o;return {workspace:{id:'w-new-remote',name:'New Remote',workspaceDirectory:REMOTE_CWD},error:null};};
    rf.client.createAgent=async o=>{createdAgent=o;return {...rf.a,id:o.agentId,workspaceId:'w-new-remote',cwd:`${REMOTE_CWD}/`};};
    const created=(await rpc('commands.dispatch',{
      type:'create',
      commandId:'remote-create-1',
      projectId:`paseo:${REMOTE_CWD}`,
      harness:'codex',
      model:'codex:gpt-5.4',
      worktreeCwd:`${REMOTE_CWD}/`,
    })).body.result;
    assert.equal(created.paseoCreated,true);
    assert.equal(createdWorkspace.source.path,REMOTE_CWD);
    assert.equal(createdAgent.config.cwd,REMOTE_CWD);
  }finally{
    server.close();
    server.closeAllConnections?.();
    rf.close();
  }
});

test('remote PaseoHost proxies readonly files and git via Paseo client and still blocks writes',async()=>{
  const rf=remoteFixture('srv-demo-b');
  const remoteFiles=new Map([
    [`${REMOTE_CWD}/src/app.ts`,Buffer.from('const a = 1;\nconst b = 20;\nconst c = 3;\n','utf8')],
    [`/tmp/outside.md`,Buffer.from('# Outside note\nline2\n','utf8')],
  ]);
  const calls=[];
  rf.client.readFile=async(cwd,rel)=>{
    calls.push(['readFile',cwd,rel]);
    const full=cwd==='/'?`/${rel}`:`${cwd.replace(/\/+$/,'')}/${rel}`;
    const bytes=remoteFiles.get(full);
    if(!bytes)throw Error('ENOENT');
    return {bytes,mime:'text/plain',size:bytes.length,path:rel,kind:'text'};
  };
  rf.client.listDirectory=async(cwd,rel)=>{
    calls.push(['listDirectory',cwd,rel]);
    return {
      path:rel,
      entries:[
        {name:'.DS_Store',path:'.DS_Store',kind:'file',size:12,modifiedAt:'2026-12-15T10:00:00.000Z'},
        {name:'app.ts',path:'src/app.ts',kind:'file',size:40,modifiedAt:'2026-12-15T12:00:00.000Z'},
        {name:'utils',path:'src/utils',kind:'directory',size:0,modifiedAt:'2026-12-15T11:00:00.000Z'},
      ],
    };
  };
  rf.client.getCheckoutStatus=async cwd=>{
    calls.push(['getCheckoutStatus',cwd]);
    return {
      cwd,error:null,requestId:'s1',isGit:true,isPaseoOwnedWorktree:false,
      repoRoot:cwd,mainRepoRoot:null,currentBranch:'feat/ui-fix',isDirty:true,
      baseRef:'main',aheadBehind:{ahead:2,behind:0},aheadOfOrigin:1,behindOfOrigin:0,
      hasRemote:true,remoteUrl:'ssh://example/repo.git',
    };
  };
  rf.client.getCheckoutDiff=async(cwd,compare)=>{
    calls.push(['getCheckoutDiff',cwd,compare.mode]);
    return {
      cwd,error:null,
      files:[{
        path:'src/app.ts',isNew:false,isDeleted:false,additions:1,deletions:1,status:'ok',
        hunks:[{
          oldStart:1,oldCount:3,newStart:1,newCount:3,
          lines:[
            {type:'header',content:'@@ -1,3 +1,3 @@'},
            {type:'context',content:'const a = 1;'},
            {type:'remove',content:'const b = 2;'},
            {type:'add',content:'const b = 20;'},
            {type:'context',content:'const c = 3;'},
          ],
        }],
      }],
    };
  };
  const store={
    get environmentId(){return rf.host.serverId;},
    authenticated:v=>v===TOKEN,
    projects:()=>rf.host.fileProjects(),
    project:id=>rf.host.fileProject(id),
  };
  const server=createHostServer({store},[],undefined,rf.host);
  await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));
  const endpoint=`http://127.0.0.1:${server.address().port}`;
  const rpc=async(method,params={})=>{
    const res=await fetch(`${endpoint}/rpc`,{
      method:'POST',
      headers:{Authorization:`Bearer ${TOKEN}`,'Content-Type':'application/json'},
      body:JSON.stringify({version:1,environmentId:'srv-demo-b',method,params}),
    });
    return {status:res.status,body:await res.json()};
  };
  try{
    const desc=(await rpc('environment.describe')).body.result;
    for(const cap of ['files.read','files.list','workspace.run','diff','git.index','git.fileDiff','git.branches']){
      assert.equal(desc.capabilities.includes(cap),true,`expected capability ${cap}`);
    }
    assert.equal(desc.capabilities.includes('files.write'),false);
    assert.equal(desc.capabilities.includes('paseo.hosts'),false);
    assert.equal((await rpc('projects.list',{})).status,200);

    const binOut=await rpc('workspace.run',{command:'read_binary_file',args:{path:`${REMOTE_CWD}/src/app.ts`}});
    assert.equal(binOut.status,200);
    assert.equal(Buffer.from(binOut.body.result,'base64').toString('utf8'),'const a = 1;\nconst b = 20;\nconst c = 3;\n');

    const outsideOut=await rpc('workspace.run',{command:'read_text_file',args:{path:'/tmp/outside.md'}});
    assert.equal(outsideOut.status,200);
    assert.equal(outsideOut.body.result,'# Outside note\nline2\n');

    const listOut=await rpc('workspace.run',{command:'list_dir',args:{path:`${REMOTE_CWD}/src`}});
    assert.equal(listOut.status,200);
    assert.deepEqual(listOut.body.result,[
      {name:'utils',path:`${REMOTE_CWD}/src/utils`,isDir:true,ignored:false},
      {name:'app.ts',path:`${REMOTE_CWD}/src/app.ts`,isDir:false,ignored:false},
    ]);

    const statOut=await rpc('workspace.run',{command:'stat_files',args:{paths:[`${REMOTE_CWD}/src/app.ts`,`${REMOTE_CWD}/src/missing.ts`]}});
    assert.equal(statOut.status,200);
    assert.equal(statOut.body.result[0].size,40);
    assert.equal(typeof statOut.body.result[0].mtimeMs,'number');
    assert.equal(statOut.body.result[1].missing,true);

    const idxOut=await rpc('workspace.run',{command:'git_diff_index',args:{cwd:REMOTE_CWD}});
    assert.equal(idxOut.status,200);
    assert.equal(idxOut.body.result.branch,'feat/ui-fix');
    assert.equal(idxOut.body.result.additions,1);
    assert.equal(idxOut.body.result.files[0].path,'src/app.ts');

    const fileDiffOut=await rpc('workspace.run',{command:'git_file_diff',args:{cwd:REMOTE_CWD,relative:'src/app.ts',staged:false}});
    assert.equal(fileDiffOut.status,200);
    assert.equal(fileDiffOut.body.result.original,'const a = 1;\nconst b = 2;\nconst c = 3;\n');
    assert.equal(fileDiffOut.body.result.current,'const a = 1;\nconst b = 20;\nconst c = 3;\n');

    const rawDiffOut=await rpc('git.diff',{projectId:`paseo:${REMOTE_CWD}`});
    assert.equal(rawDiffOut.status,200);
    assert.match(rawDiffOut.body.result,/\-const b = 2;\n\+const b = 20;/);

    const readOut=await rpc('files.read',{projectId:`paseo:${REMOTE_CWD}`,path:'src/app.ts'});
    assert.equal(readOut.status,200);
    assert.match(readOut.body.result,/const b = 20;/);

    const filesListOut=await rpc('files.list',{projectId:`paseo:${REMOTE_CWD}`,path:'src'});
    assert.equal(filesListOut.status,200);
    assert.equal(filesListOut.body.result[0].path,'src/utils');

    for(const writeCmd of ['write_text_file','create_path','git_commit']){
      const out=await rpc('workspace.run',{command:writeCmd,args:{path:`${REMOTE_CWD}/src/app.ts`,cwd:REMOTE_CWD}});
      assert.equal(out.status,400);
      assert.match(out.body.error,/远程宿主机暂不支持/);
    }
    assert.ok(calls.length>=6);
  }finally{
    server.close();
    server.closeAllConnections?.();
    rf.close();
  }
});

test('remote PaseoHost supports project index, tilde paths, conditional read cache, and readonly git history/worktrees/pr',async()=>{
  const rf=remoteFixture('srv-demo-b');
  let conditionalCalls=0;
  let fileRev='rev-1';
  let fileBody='hello v1\n';
  const dirTree=new Map([
    ['.',[
      {name:'src',kind:'directory',size:0,modifiedAt:'2026-12-20T10:00:00.000Z'},
      {name:'node_modules',kind:'directory',size:0,modifiedAt:'2026-12-20T10:00:00.000Z'},
      {name:'README.md',kind:'file',size:12,modifiedAt:'2026-12-20T10:00:00.000Z'},
    ]],
    ['src',[
      {name:'index.ts',kind:'file',size:24,modifiedAt:'2026-12-20T10:00:00.000Z'},
    ]],
    ['node_modules',[
      {name:'should-skip.js',kind:'file',size:10,modifiedAt:'2026-12-20T10:00:00.000Z'},
    ]],
  ]);
  rf.client.listDirectory=async(cwd,rel)=>{
    if(cwd!==REMOTE_CWD)throw Error(`unexpected cwd ${cwd}`);
    return {path:rel,entries:dirTree.get(rel)??[]};
  };
  rf.client.readFile=async(cwd,rel)=>{
    if(cwd==='~'&&rel==='.agents/AGENTS.md'){
      return {bytes:Buffer.from('# Home rules\n','utf8'),mime:'text/markdown',size:13,path:rel,kind:'text'};
    }
    return {bytes:Buffer.from(fileBody,'utf8'),mime:'text/plain',size:fileBody.length,path:rel,kind:'text'};
  };
  rf.client.readFileConditional=async(cwd,rel,opts)=>{
    conditionalCalls++;
    if(cwd==='~'&&rel==='.agents/AGENTS.md'){
      return {status:'modified',revision:'home-1',bytes:Buffer.from('# Home rules\n','utf8')};
    }
    if(opts?.ifRevision===fileRev)return {status:'not_modified',revision:fileRev};
    return {status:'modified',revision:fileRev,bytes:Buffer.from(fileBody,'utf8')};
  };
  rf.client.getCheckoutStatus=async()=>({
    cwd:REMOTE_CWD,error:null,requestId:'s1',isGit:true,currentBranch:'feat/remote-fs',
    baseRef:'main',hasRemote:true,
  });
  rf.client.getBranchSuggestions=async()=>({
    branches:['main','feat/remote-fs'],
    branchDetails:[
      {name:'main',committerDate:1700000000,hasLocal:true,hasRemote:true},
      {name:'feat/remote-fs',committerDate:1700000100,hasLocal:true,hasRemote:false},
      {name:'release/v2',committerDate:1700000050,hasLocal:false,hasRemote:true},
    ],
    error:null,
  });
  rf.client.listCheckoutCommits=async()=>({
    baseRef:'main',
    commits:[{
      sha:'abcdef1234567890',shortSha:'abcdef1',subject:'feat: add remote fs',
      authorName:'Juns',authorDate:'2026-12-20T06:00:00.000Z',isOnRemote:true,
      files:[{path:'src/index.ts',additions:5,deletions:1,status:'modified'}],
    }],
  });
  rf.client.getCommitFileDiff=async(cwd,sha,rel)=>({
    file:{
      path:rel,isNew:false,isDeleted:false,additions:1,deletions:1,status:'ok',
      hunks:[{lines:[{type:'context',content:'a'},{type:'remove',content:'b'},{type:'add',content:'c'}]}],
    },
  });
  rf.client.listCheckoutWorktrees=async()=>([
    {path:REMOTE_CWD,branchName:'feat/remote-fs',head:'abcdef1',createdAt:'2026-12-20T00:00:00Z',containsCwd:true},
    {path:'/home/dev/wt-2',branchName:'main',head:'1111111',createdAt:'2026-12-19T00:00:00Z',containsCwd:false},
  ]);
  rf.client.checkoutPrStatus=async()=>({
    cwd:REMOTE_CWD,error:null,
    status:{number:42,title:'Enable remote files',url:'https://example.test/pr/42',state:'OPEN'},
  });
  const store={
    get environmentId(){return rf.host.serverId;},
    authenticated:v=>v===TOKEN,
    projects:()=>rf.host.fileProjects(),
    project:id=>rf.host.fileProject(id),
  };
  const server=createHostServer({store},[],undefined,rf.host);
  await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));
  const endpoint=`http://127.0.0.1:${server.address().port}`;
  const rpc=async(method,params={})=>{
    const res=await fetch(`${endpoint}/rpc`,{
      method:'POST',
      headers:{Authorization:`Bearer ${TOKEN}`,'Content-Type':'application/json'},
      body:JSON.stringify({version:1,environmentId:'srv-demo-b',method,params}),
    });
    return {status:res.status,body:await res.json()};
  };
  try{
    const desc=(await rpc('environment.describe')).body.result;
    assert.equal(desc.capabilities.includes('files.index'),true);
    assert.equal(desc.capabilities.includes('git.worktrees'),true);
    assert.equal((await rpc('projects.list',{})).status,200);

    // Quick open / project index skips node_modules
    const projFiles=await rpc('workspace.run',{command:'list_project_files',args:{cwd:REMOTE_CWD}});
    assert.equal(projFiles.status,200);
    assert.deepEqual(projFiles.body.result.map(f=>f.relative),['README.md','src/index.ts']);

    const idxRpc=await rpc('files.index',{projectId:`paseo:${REMOTE_CWD}`});
    assert.equal(idxRpc.status,200);
    assert.deepEqual(idxRpc.body.result,['README.md','src/index.ts']);

    // Tilde path (both ~/... and legacy /~/...)
    const homeOut=await rpc('workspace.run',{command:'read_text_file',args:{path:'~/.agents/AGENTS.md'}});
    assert.equal(homeOut.status,200);
    assert.equal(homeOut.body.result,'# Home rules\n');
    const legacyHomeOut=await rpc('workspace.run',{command:'read_text_file',args:{path:'/~/.agents/AGENTS.md'}});
    assert.equal(legacyHomeOut.status,200);
    assert.equal(legacyHomeOut.body.result,'# Home rules\n');

    // Conditional read cache: 1st fetch returns rev-1, 2nd hits not_modified, 3rd picks up rev-2
    const r1=await rpc('workspace.run',{command:'read_text_file',args:{path:`${REMOTE_CWD}/src/index.ts`}});
    assert.equal(r1.body.result,'hello v1\n');
    const r2=await rpc('workspace.run',{command:'read_text_file',args:{path:`${REMOTE_CWD}/src/index.ts`}});
    assert.equal(r2.body.result,'hello v1\n');
    fileRev='rev-2';fileBody='hello v2\n';
    const r3=await rpc('workspace.run',{command:'read_text_file',args:{path:`${REMOTE_CWD}/src/index.ts`}});
    assert.equal(r3.body.result,'hello v2\n');
    assert.ok(conditionalCalls>=3);

    // Branches, history, commit files/diff, head message, worktrees, PR status
    const br=await rpc('workspace.run',{command:'git_branches',args:{cwd:REMOTE_CWD}});
    assert.equal(br.status,200);
    assert.deepEqual(br.body.result.branches,['feat/remote-fs','main']);
    assert.deepEqual(br.body.result.remotes,[{name:'release/v2',remote:'origin'}]);

    const hist=await rpc('workspace.run',{command:'git_history',args:{cwd:REMOTE_CWD,limit:50}});
    assert.equal(hist.status,200);
    assert.equal(hist.body.result.head,'abcdef1234567890');
    assert.equal(hist.body.result.commits[0].subject,'feat: add remote fs');

    const cfiles=await rpc('workspace.run',{command:'git_commit_files',args:{cwd:REMOTE_CWD,sha:'abcdef1'}});
    assert.equal(cfiles.status,200);
    assert.equal(cfiles.body.result[0].relative,'src/index.ts');

    const cdiff=await rpc('workspace.run',{command:'git_commit_file_diff',args:{cwd:REMOTE_CWD,sha:'abcdef1234567890',relative:'src/index.ts'}});
    assert.equal(cdiff.status,200);
    assert.equal(cdiff.body.result.original,'a\nb\n');
    assert.equal(cdiff.body.result.current,'a\nc\n');

    const headMsg=await rpc('workspace.run',{command:'git_head_message',args:{cwd:REMOTE_CWD}});
    assert.equal(headMsg.status,200);
    assert.equal(headMsg.body.result,'feat: add remote fs');

    const wts=await rpc('git.worktrees',{projectId:`paseo:${REMOTE_CWD}`});
    assert.equal(wts.status,200);
    assert.equal(wts.body.result.worktrees.length,2);
    assert.equal(wts.body.result.worktrees[0].main,true);

    const pr=await rpc('workspace.run',{command:'git_pr_status',args:{cwd:REMOTE_CWD}});
    assert.equal(pr.status,200);
    assert.equal(pr.body.result.number,42);
  }finally{
    server.close();
    server.closeAllConnections?.();
    rf.close();
  }
});

test('primary PaseoHost dispatches paseo.hosts.list and paseo.hosts.connect via HostRegistry',async()=>{
  const lf=fixture();
  const rf=remoteFixture('srv-demo-b');
  lf.client.getLastServerInfoMessage=()=>({serverId:SERVER,version:'0.17.4',features:{connectedHosts:true}});
  lf.client.listHosts=async()=>({
    self:{serverId:SERVER,label:'Local Mac'},
    hosts:[{registrationId:'r-ai',serverId:'srv-demo-b',label:'demo-host-b',enabled:true,status:'online',targetDescription:'ssh://demo-host-b',lastOnlineAt:null,error:null}],
  });
  lf.client.openHostRoute=async()=>'route-ai-1';
  lf.client.listAvailableProviders=async()=>({providers:[{provider:'hermes',available:true}]});
  const registry=new HostRegistry({
    originClient:lf.client,
    baseDirectory:lf.directory,
    token:TOKEN,
    createRoutedClient:()=>({...rf.client,connect:async()=>{},setReconnectEnabled(){},subscribeConnectionStatus:()=>()=>{},subscribeRawMessages:()=>()=>{}}),
    createAdapter:(c,dir,opts)=>new PaseoHost(c,dir,rows=>rows,{...opts,recentDays:0}),
    createServer:(store,adapter)=>createHostServer({store},[],undefined,adapter),
  });
  lf.host.hostRegistry=registry;
  try{
    const localCaps=(await lf.host.request('environment.describe',{})).result.capabilities;
    assert.ok(localCaps.includes('paseo.hosts'));
    const listed=(await lf.host.request('paseo.hosts.list',{})).result;
    assert.equal(listed.supported,true);
    assert.equal(listed.hosts[0].label,'demo-host-b');
    const connected=(await lf.host.request('paseo.hosts.connect',{serverId:'srv-demo-b'})).result;
    assert.equal(connected.serverId,'srv-demo-b');
    assert.equal(connected.status,'online');
    assert.match(connected.endpoint,/^http:\/\/127\.0\.0\.1:\d+$/);
    const remoteProjectsRes=await fetch(`${connected.endpoint}/rpc`,{
      method:'POST',
      headers:{Authorization:`Bearer ${TOKEN}`,'Content-Type':'application/json'},
      body:JSON.stringify({version:1,environmentId:'srv-demo-b',method:'projects.list',params:{}}),
    });
    const remoteProjects=(await remoteProjectsRes.json()).result;
    assert.equal(remoteProjects.length,1);
    assert.equal(remoteProjects[0].cwd,REMOTE_CWD);
  }finally{
    registry.close();
    rf.close();
    lf.close();
  }
});

test('paseo.readImage reads local, remote, outside-workspace, relative, tilde and chunked images and rejects non-images',async()=>{
  const rf=remoteFixture('srv-demo-img');
  const calls=[];
  const tiny=Buffer.from([0x89,0x50,0x4e,0x47,0x0d,0x0a,0x1a,0x0a,1,2,3,4]);
  const big=Buffer.alloc(3*1024*1024+128,0xab);
  rf.client.readFile=async(cwd,path)=>{
    calls.push({cwd,path});
    if(path.endsWith('secret.txt'))return {kind:'text',mime:'text/plain',bytes:Buffer.from('nope'),size:4,path};
    if(path.endsWith('big.png'))return {kind:'image',mime:'image/png',bytes:big,size:big.length,path};
    return {kind:'image',mime:'image/jpeg',bytes:tiny,size:tiny.length,path};
  };
  try{
    const caps=(await rf.host.request('environment.describe',{})).result.capabilities;
    assert.ok(caps.includes('paseo.read-image'));
    // Inside workspace -> uses workspace cwd
    const r1=(await rf.host.request('paseo.readImage',{cwd:'/home/dev/repo',path:'/home/dev/repo/out/a.jpg'})).result;
    assert.equal(r1.mimeType,'image/jpeg');
    assert.deepEqual(Buffer.from(r1.data,'base64'),tiny);
    assert.equal(r1.offset,tiny.length);
    assert.equal(r1.size,tiny.length);
    // Outside workspace (e.g. /tmp/paseo-provider-images) -> falls back to '/'
    await rf.host.request('paseo.readImage',{cwd:'/home/dev/repo',path:'/tmp/paseo-provider-images/x.jpg'});
    // Relative path -> uses workspace cwd
    await rf.host.request('paseo.readImage',{cwd:'/home/dev/repo',path:'./shot.jpg'});
    // Home path -> uses '~'
    await rf.host.request('paseo.readImage',{cwd:'/home/dev/repo',path:'~/pic.jpg'});
    assert.deepEqual(calls,[
      {cwd:'/home/dev/repo',path:'/home/dev/repo/out/a.jpg'},
      {cwd:'/',path:'/tmp/paseo-provider-images/x.jpg'},
      {cwd:'/home/dev/repo',path:'./shot.jpg'},
      {cwd:'~',path:'~/pic.jpg'},
    ]);
    // Chunked transfer for >3 MiB images only invokes daemon readFile once
    const c1=(await rf.host.request('paseo.readImage',{cwd:'/home/dev/repo',path:'/tmp/big.png',offset:0})).result;
    assert.equal(c1.size,big.length);
    assert.equal(c1.offset,3*1024*1024);
    const c2=(await rf.host.request('paseo.readImage',{cwd:'/home/dev/repo',path:'/tmp/big.png',offset:c1.offset})).result;
    assert.equal(c2.offset,big.length);
    assert.deepEqual(Buffer.concat([Buffer.from(c1.data,'base64'),Buffer.from(c2.data,'base64')]),big);
    assert.equal(calls.filter(c=>c.path==='/tmp/big.png').length,1);
    // Rejects non-images
    await assert.rejects(rf.host.request('paseo.readImage',{cwd:'/home/dev/repo',path:'/home/dev/repo/secret.txt'}),/not an image/);
  }finally{
    rf.close();
  }
});

test('paseo.descendants builds multi-host multi-level tree (collab.by + paseo.parent-agent-id), ancestor breadcrumbs, and caches summaries',async()=>{
  const lf=fixture();
  const demo_a=remoteFixture('srv-demo-a');
  const ai=remoteFixture('srv-demo-b');
  const leaderId='a'; // lf.a
  const timelineFetches=[];
  demo_a.client.fetchAgentHistory=async()=>({
    entries:[
      {
        agent:{id:'cap-3',title:'[队长3] demo-repo-a',provider:'claude',model:'claude-opus-5-5',status:'running',activeTurn:{turnId:'t1'},
          cwd:'/workspace/demo/worktrees/demo-repo-a/demo-feature',workspaceId:'w-c3',
          createdAt:'2026-11-25T12:00:00Z',updatedAt:'2026-11-25T12:10:00Z',
          labels:{'collab.by':leaderId}},
        project:{projectKey:'p-mc',projectName:'demo-feature',checkout:{cwd:'/workspace/demo/worktrees/demo-repo-a/demo-feature',currentBranch:'feat/v2'}},
      },
      {
        agent:{id:'grand-3a',title:'[孙3A] 直播schema',provider:'claude',model:'claude-sonnet-5-5',status:'idle',
          cwd:'/workspace/demo/worktrees/demo-repo-a/demo-feature',workspaceId:'w-c3',
          createdAt:'2026-11-25T12:02:00Z',updatedAt:'2026-11-25T12:08:00Z',
          labels:{'paseo.parent-agent-id':'cap-3'}},
        project:{projectKey:'p-mc',projectName:'demo-feature',checkout:{cwd:'/workspace/demo/worktrees/demo-repo-a/demo-feature',currentBranch:'feat/v2'}},
      },
      {
        agent:{id:'grand-3b',title:'[孙3B] demo-repo-b',provider:'claude',model:'claude-sonnet-5-5',status:'running',activeTurn:{turnId:'t2'},
          cwd:'/workspace/demo/worktrees/demo-repo-b/demo-feature',workspaceId:'w-3b',
          createdAt:'2026-11-25T12:03:00Z',updatedAt:'2026-11-25T12:09:00Z',
          labels:{'paseo.parent-agent-id':'cap-3'}},
        project:{projectKey:'p-ma',projectName:'demo-feature',checkout:{cwd:'/workspace/demo/worktrees/demo-repo-b/demo-feature',currentBranch:'feat/v2'}},
      },
    ],
    pageInfo:{hasMore:false,nextCursor:null},
  });
  demo_a.client.fetchAgentTimeline=async(id)=>{
    timelineFetches.push(`demo_a:${id}`);
    if(id==='cap-3')return {entries:[{item:{type:'assistant_message',text:'已拉起 2 个 Sonnet 5.5 孙子并行开发中。'}}]};
    if(id==='grand-3a')return {entries:[{item:{type:'assistant_message',text:'**完成**：schema 已合入。'}}]};
    return {entries:[{item:{type:'tool_call',name:'Bash',metadata:{title:'go test ./...'}}}]};
  };
  ai.client.fetchAgentHistory=async()=>({
    entries:[{
      agent:{id:'cap-4',title:'[队长4] 前端骨架',provider:'claude',model:'claude-opus-5-5',status:'idle',
        cwd:'/workspace/demo/worktrees/demo-repo-c/demo-feature-base',workspaceId:'w-c4',
        createdAt:'2026-11-25T12:01:00Z',updatedAt:'2026-11-25T12:07:00Z',
        labels:{'collab.by':leaderId}},
      project:{projectKey:'p-fe',projectName:'demo-feature-base',checkout:{cwd:'/workspace/demo/worktrees/demo-repo-c/demo-feature-base',currentBranch:'feat/fe'}},
    }],
    pageInfo:{hasMore:false,nextCursor:null},
  });
  ai.client.fetchAgentTimeline=async(id)=>{
    timelineFetches.push(`ai:${id}`);
    return {entries:[{item:{type:'assistant_message',text:'前端底座骨架已落盘 commit abc123。'}}]};
  };
  lf.client.getLastServerInfoMessage=()=>({serverId:SERVER,version:'0.17.4',features:{connectedHosts:true}});
  lf.client.listHosts=async()=>({
    self:{serverId:SERVER,label:'Local Mac'},
    hosts:[
      {registrationId:'r-demo-a',serverId:'srv-demo-a',label:'Demo Host A',enabled:true,status:'online',targetDescription:'ssh://demo-host-a'},
      {registrationId:'r-ai',serverId:'srv-demo-b',label:'Demo Host B',enabled:true,status:'online',targetDescription:'ssh://demo-host-b'},
    ],
  });
  lf.client.openHostRoute=async(sid)=>`route-${sid}`;
  const registry=new HostRegistry({
    originClient:lf.client,
    baseDirectory:lf.directory,
    token:TOKEN,
    createRoutedClient:({serverId})=>{
      const target=serverId==='srv-demo-a'?demo_a.client:ai.client;
      return {...target,connect:async()=>{},setReconnectEnabled(){},subscribeConnectionStatus:()=>()=>{},subscribeRawMessages:()=>()=>{}};
    },
    createAdapter:(c,dir,opts)=>new PaseoHost(c,dir,rows=>rows,{...opts,recentDays:0}),
    createServer:(store,adapter)=>createHostServer({store},[],undefined,adapter),
  });
  registry.primaryHost=lf.host;
  lf.host.hostRegistry=registry;
  lf.host.descendantRegistry=registry;
  try{
    const tree=(await lf.host.request('paseo.descendants',{agentId:leaderId})).result;
    assert.equal(tree.parent,null);
    assert.equal(tree.counts.total,4);
    assert.equal(tree.counts.running,2);
    assert.equal(tree.children.length,2);
    assert.equal(tree.children[0].agentId,'cap-3');
    assert.equal(tree.children[0].hostLabel,'Demo Host A');
    assert.equal(tree.children[0].repoName,'demo-repo-a');
    assert.match(tree.children[0].summary,/已拉起 2 个 Sonnet/);
    assert.equal(tree.children[0].children.length,2);
    assert.equal(tree.children[0].children[0].agentId,'grand-3a');
    assert.equal(tree.children[0].children[0].summary,'完成：schema 已合入。');
    assert.equal(tree.children[0].children[1].agentId,'grand-3b');
    assert.equal(tree.children[0].children[1].repoName,'demo-repo-b');
    assert.match(tree.children[0].children[1].summary,/执行中：go test/);
    assert.equal(tree.children[1].agentId,'cap-4');
    assert.equal(tree.children[1].hostLabel,'Demo Host B');
    assert.equal(tree.children[1].repoName,'demo-repo-c');
    assert.match(tree.children[1].summary,/前端底座骨架/);

    // Querying from grandchild on remote host yields full ancestor chain [cap-3, leader]!
    const routedDemoA=registry.routed.get('srv-demo-a').host;
    const grandView=(await routedDemoA.request('paseo.descendants',{agentId:'grand-3a'})).result;
    assert.equal(grandView.parent.agentId,'cap-3');
    assert.deepEqual(grandView.ancestors.map(a=>a.agentId),['cap-3',leaderId]);
    assert.equal(grandView.ancestors[1].serverId,SERVER);

    // Second query with unchanged updatedAt reuses summary cache (0 extra timeline RPCs)!
    const countBefore=timelineFetches.length;
    await lf.host.request('paseo.descendants',{agentId:leaderId});
    assert.equal(timelineFetches.length,countBefore);
  }finally{
    registry.close();
    ai.close();
    demo_a.close();
    lf.close();
  }
});

test('models.list resolves known cwd without rescanning directory, returns providers, and uses stale-while-revalidate',async()=>{
  const f=fixture();
  try{
    await f.host.directory(true);
    let historyCalls=0,modelCalls=0,featureCalls=0;
    const origHistory=f.client.fetchAgentHistory;
    f.client.fetchAgentHistory=async(...args)=>{historyCalls++;return origHistory(...args);};
    f.client.listAvailableProviders=async()=>({providers:[{provider:'claude',available:true}]});
    f.client.listProviderModels=async()=>{modelCalls++;return {models:[{provider:'claude',id:`m-${modelCalls}`,label:`Model ${modelCalls}`}]};};
    f.client.listProviderFeatures=async()=>{featureCalls++;return {features:[]};};
    // Expire directory TTL so a naive models.list would trigger a full multi-page directory rescan.
    f.host.directoryAt=0;
    const first=(await f.host.request('models.list',{cwd:'/fixture'})).result;
    assert.equal(historyCalls,0);
    assert.deepEqual(first.providers,['claude']);
    assert.equal(first.models.claude[0].id,'claude:m-1');
    assert.equal(modelCalls,1);
    assert.equal(featureCalls,1);
    // Expire catalog cache entry -> SWR returns cached m-1 immediately and refreshes in background.
    for(const entry of f.host.catalogs.values())entry.at=0;
    const stale=(await f.host.request('models.list',{cwd:'/fixture'})).result;
    assert.equal(stale.models.claude[0].id,'claude:m-1');
    await new Promise(r=>setTimeout(r,20));
    const refreshed=(await f.host.request('models.list',{cwd:'/fixture'})).result;
    assert.equal(refreshed.models.claude[0].id,'claude:m-2');
    assert.equal(historyCalls,0);
  }finally{f.close();}
});
test('timeline circuit breaker trips after 2 disconnect crashes, persists across restart, and self-heals on update or send',async()=>{
  const f=fixture();
  try{
    let timelineCalls=0,subCalls=0,unsubs=0;
    const origTimeline=f.client.fetchAgentTimeline;
    f.client.subscribeAgentTimeline=(_,cb)=>{subCalls++;return Object.assign(()=>{unsubs++;},{ready:Promise.resolve()});};
    f.client.fetchAgentTimeline=async()=>{
      timelineCalls++;
      const err=new Error('Transport closed (code 1006)');
      err.name='DaemonConnectionError';
      throw err;
    };
    await f.host.directory();
    // Concurrent overlapping syncs during 1 crash must only count as 1 failure (single-flight).
    const firstPair=await Promise.allSettled([
      f.host.request('sessions.sync',{sessionId:'a'}),
      f.host.request('sessions.sync',{sessionId:'a'}),
    ]);
    assert.equal(firstPair.filter(r=>r.status==='rejected').length,2);
    assert.equal(timelineCalls,1);
    assert.equal(f.host.isTimelineTripped('a',f.a.updatedAt),false);
    assert.equal(unsubs,1);

    // Second consecutive disconnect trips and persists the breaker.
    await assert.rejects(()=>f.host.request('sessions.sync',{sessionId:'a'}),/Transport closed/);
    assert.equal(timelineCalls,2);
    assert.equal(f.host.isTimelineTripped('a',f.a.updatedAt),true);

    // Third sync short-circuits without calling subscribeAgentTimeline or fetchAgentTimeline.
    const subBefore=subCalls;
    const degraded=(await f.host.request('sessions.sync',{sessionId:'a'})).result;
    assert.equal(timelineCalls,2);
    assert.equal(subCalls,subBefore);
    assert.equal(degraded.kind,'snapshot');
    assert.equal(degraded.value.session.blocks.at(-1).role,'error');
    assert.match(degraded.value.session.blocks.at(-1).text,/已暂停自动加载该会话历史/);
    const unchanged=(await f.host.request('sessions.sync',{sessionId:'a',revision:degraded.value.revision})).result;
    assert.equal(unchanged.kind,'unchanged');

    // sessions.historyBefore also short-circuits when tripped.
    await assert.rejects(()=>f.host.request('sessions.historyBefore',{sessionId:'a',epoch:'e',before:10}),/已暂停自动加载该会话历史/);
    assert.equal(timelineCalls,2);

    // Persisted quarantine survives a PaseoHost restart on the same state directory.
    const restarted=new PaseoHost(f.client,f.directory);
    restarted.connected=true;
    try{
      await restarted.directory();
      const degradedAfterRestart=(await restarted.request('sessions.sync',{sessionId:'a'})).result;
      assert.equal(timelineCalls,2);
      assert.equal(degradedAfterRestart.value.session.blocks.at(-1).role,'error');

      // Advancing updatedAt auto-clears the tripped state and resumes normal timeline sync.
      f.a.updatedAt='2026-10-25T00:05:00Z';
      f.client.fetchAgentTimeline=origTimeline;
      const recovered=(await restarted.request('sessions.sync',{sessionId:'a'})).result;
      assert.equal(recovered.kind,'snapshot');
      assert.equal(restarted.isTimelineTripped('a',f.a.updatedAt),false);
      assert.equal(recovered.value.session.blocks.some(b=>b.role==='error'),false);
      assert.ok(recovered.value.session.blocks.some(b=>b.text==='Synthetic reply'));
    }finally{restarted.close();}
  }finally{f.close();}
});
test('timeline circuit breaker ignores non-disconnect errors, resets after success, and clears on send or prune',async()=>{
  const f=fixture();
  try{
    let failMode='app';
    const origTimeline=f.client.fetchAgentTimeline;
    f.client.fetchAgentTimeline=async(...args)=>{
      if(failMode==='app')throw new Error('Session not found: abc');
      if(failMode==='disconnect')throw new Error('Host channel closed');
      return origTimeline(...args);
    };
    await f.host.directory();
    // Non-disconnect errors never trip.
    for(let i=0;i<3;i++)await assert.rejects(()=>f.host.request('sessions.sync',{sessionId:'a'}),/Session not found/);
    assert.equal(f.host.isTimelineTripped('a',f.a.updatedAt),false);

    // One disconnect followed by a success resets the counter.
    failMode='disconnect';
    await assert.rejects(()=>f.host.request('sessions.sync',{sessionId:'a'}),/Host channel closed/);
    failMode='ok';
    await f.host.request('sessions.sync',{sessionId:'a'});
    f.host.invalidate();
    failMode='disconnect';
    await assert.rejects(()=>f.host.request('sessions.sync',{sessionId:'a'}),/Host channel closed/);
    assert.equal(f.host.isTimelineTripped('a',f.a.updatedAt),false);

    // A second consecutive disconnect trips; sending a user command clears it.
    await assert.rejects(()=>f.host.request('sessions.sync',{sessionId:'a'}),/Host channel closed/);
    assert.equal(f.host.isTimelineTripped('a',f.a.updatedAt),true);
    await f.host.request('commands.dispatch',{sessionId:'a',commandId:'cmd-1',type:'send',text:'retry'});
    assert.equal(f.host.isTimelineTripped('a',f.a.updatedAt),false);

    // Prune drops records for agents removed from directory.
    await assert.rejects(()=>f.host.request('sessions.sync',{sessionId:'a'}),/Host channel closed/);
    await assert.rejects(()=>f.host.request('sessions.sync',{sessionId:'a'}),/Host channel closed/);
    assert.equal(f.host.isTimelineTripped('a',f.a.updatedAt),true);
    f.client.fetchAgentHistory=async()=>({entries:[],pageInfo:{nextCursor:null}});
    await f.host.directory(true);
    assert.equal(f.host.isTimelineTripped('a',f.a.updatedAt),false);
  }finally{f.close();}
});
test('paseo.descendants skips timeline summary fetch for tripped child agents',async()=>{
  const f=fixture();
  try{
    const root={...f.a,id:'root',title:'Root'};
    const poisoned={...f.a,id:'poisoned',title:'Poisoned child',labels:{'paseo.parent-agent-id':'root'}};
    const healthy={...f.a,id:'healthy',title:'Healthy child',labels:{'paseo.parent-agent-id':'root'}};
    const agents=[root,poisoned,healthy];
    f.client.fetchAgentHistory=async()=>({entries:agents.map(agent=>({...f.e,agent})),pageInfo:{nextCursor:null}});
    f.client.fetchAgent=async id=>({agent:agents.find(a=>a.id===id)});
    const fetched=[];
    f.client.fetchAgentTimeline=async id=>{
      fetched.push(id);
      if(id==='poisoned')throw new Error('Transport closed (code 1006)');
      return {agent:agents.find(a=>a.id===id),epoch:'e',hasOlder:false,entries:[
        {seqStart:1,seqEnd:1,timestamp:'2026-10-25T00:00:01Z',item:{type:'assistant_message',text:'Done'}},
      ]};
    };
    await f.host.directory();
    // Trip poisoned child's summary breaker via two disconnect errors; tail remains unblocked until sync itself fails.
    await f.host.request('paseo.descendants',{sessionId:'root',includeSummaries:true});
    await f.host.request('paseo.descendants',{sessionId:'root',includeSummaries:true});
    assert.equal(f.host.isTimelineTripped('poisoned',poisoned.updatedAt,'summary'),true);
    assert.equal(f.host.isTimelineTripped('poisoned',poisoned.updatedAt,'tail'),false);
    fetched.length=0;
    const res=(await f.host.request('paseo.descendants',{sessionId:'root',includeSummaries:true})).result;
    assert.equal(fetched.includes('poisoned'),false);
    assert.equal(res.counts.total,2);
    // Tripping 'tail' also causes descendants to skip the child.
    f.host.timelineBreaker.clear('poisoned');
    await assert.rejects(()=>f.host.request('sessions.sync',{sessionId:'poisoned'}),/Transport closed/);
    await assert.rejects(()=>f.host.request('sessions.sync',{sessionId:'poisoned'}),/Transport closed/);
    assert.equal(f.host.isTimelineTripped('poisoned',poisoned.updatedAt,'tail'),true);
    fetched.length=0;
    await f.host.request('paseo.descendants',{sessionId:'root',includeSummaries:true});
    assert.equal(fetched.includes('poisoned'),false);
  }finally{f.close();}
});
test('paseo.descendants backs off summary fetch for a child whose timeline the daemon keeps answering with an error',async t=>{
  const f=fixture();
  const realNow=Date.now;
  let clock=realNow();
  Date.now=()=>clock;
  try{
    const root={...f.a,id:'root',title:'Root'};
    const lost={...f.a,id:'lost',title:'Lost child',labels:{'paseo.parent-agent-id':'root'}};
    const agents=[root,lost];
    f.client.fetchAgentHistory=async()=>({entries:agents.map(agent=>({...f.e,agent})),pageInfo:{nextCursor:null}});
    f.client.fetchAgent=async id=>({agent:agents.find(a=>a.id===id)});
    const fetched=[];
    let failWith=null;
    const done={agent:lost,epoch:'e',hasOlder:false,entries:[{seqStart:1,seqEnd:1,timestamp:'2026-10-25T00:00:01Z',item:{type:'assistant_message',text:'Done'}}]};
    f.client.fetchAgentTimeline=async id=>{fetched.push(id);if(failWith)throw typeof failWith==='string'?new Error(failWith):failWith;return done;};
    const lostFetches=()=>fetched.filter(id=>id==='lost').length;
    const poll=async()=>(await f.host.request('paseo.descendants',{sessionId:'root',includeSummaries:true})).result.children.find(n=>n.agentId==='lost');
    let minute=0;
    const update=async()=>{agents[1]={...agents[1],updatedAt:new Date(Date.UTC(2026,9,25,1,++minute)).toISOString()};await f.host.directory(true);};
    await f.host.directory();
    assert.equal((await poll()).summary,'Done');
    // The child changes and its session is gone: after two error answers the old summary is kept without refetching.
    failWith='Session not found: lost-session';
    await update();
    assert.equal((await poll()).summary,'Done');
    assert.equal((await poll()).summary,'Done');
    assert.equal((await poll()).summary,'Done');
    assert.equal(lostFetches(),3);
    assert.equal(f.host.isTimelineTripped('lost',agents[1].updatedAt,'summary'),false);
    clock+=599999;
    await poll();
    assert.equal(lostFetches(),3);
    clock+=1;
    await poll();await poll();
    assert.equal(lostFetches(),4);
    // A single error answer does not back off: the next poll fetches again and shows the summary.
    await update();
    failWith='Internal error: Internal error';
    await poll();
    failWith=null;
    assert.equal((await poll()).summary,'Done');
    assert.equal(lostFetches(),6);
    // Failures without the daemon's answer keep retrying every poll.
    for(const error of ['Transport not connected (status: disconnected)','WebSocket not open (readyState=2)','Daemon client closed',
      'Logical output queue exceeded its byte limit',
      Object.assign(new Error('fetch_agent_timeline_request failed'),{code:'DAEMON_REQUEST_TIMEOUT'}),
      Object.assign(new Error('Host srv_remote is offline'),{code:'host_offline'})]){
      failWith=error;
      await update();
      const before=lostFetches();
      await poll();await poll();await poll();
      assert.equal(lostFetches(),before+3,String(error.message??error));
    }
    // Any other error the daemon answers backs off too, e.g. an archived provider session.
    failWith='session lost-session is archived. Run `codex unarchive lost-session` to unarchive it first.';
    await update();
    let before=lostFetches();
    await poll();await poll();await poll();
    assert.equal(lostFetches(),before+2);
    // An answer that arrives after the 4s summary timeout counts as well.
    await update();
    before=lostFetches();
    let rejectLate=null,started=null;
    f.client.fetchAgentTimeline=id=>{fetched.push(id);started?.();return new Promise((_,reject)=>{rejectLate=reject;});};
    t.mock.timers.enable({apis:['setTimeout']});
    try{
      const fetchStarted=new Promise(r=>{started=r;});
      const req=poll();
      await fetchStarted;
      t.mock.timers.tick(4100);
      await req;
    }finally{t.mock.timers.reset();}
    rejectLate(new Error('Session not found: lost-session'));
    await new Promise(r=>setImmediate(r));
    f.client.fetchAgentTimeline=async id=>{fetched.push(id);throw new Error('Session not found: lost-session');};
    await poll();await poll();
    assert.equal(lostFetches(),before+2);
  }finally{Date.now=realNow;f.close();}
});
test('paseo.descendants only counts error answers from the newest summary request',async t=>{
  const f=fixture();
  try{
    const root={...f.a,id:'root',title:'Root'};
    const lost={...f.a,id:'lost',title:'Lost child',labels:{'paseo.parent-agent-id':'root'}};
    const agents=[root,lost];
    f.client.fetchAgentHistory=async()=>({entries:agents.map(agent=>({...f.e,agent})),pageInfo:{nextCursor:null}});
    f.client.fetchAgent=async id=>({agent:agents.find(a=>a.id===id)});
    const done={agent:lost,epoch:'e',hasOlder:false,entries:[{seqStart:1,seqEnd:1,timestamp:'2026-10-25T00:00:01Z',item:{type:'assistant_message',text:'Done'}}]};
    const pending=[];
    let mode='ok',started=null;
    f.client.fetchAgentTimeline=id=>{
      if(id!=='lost')return Promise.resolve({...done,agent:agents.find(a=>a.id===id)});
      started?.();
      if(mode==='hang')return new Promise((resolve,reject)=>{pending.push({resolve,reject});});
      return mode==='fail'?Promise.reject(new Error('Internal error: Internal error')):Promise.resolve(done);
    };
    const poll=()=>f.host.request('paseo.descendants',{sessionId:'root',includeSummaries:true});
    const timedOutPoll=async()=>{
      const fetchStarted=new Promise(r=>{started=r;});
      t.mock.timers.enable({apis:['setTimeout']});
      try{
        const req=poll();
        await fetchStarted;
        t.mock.timers.tick(4100);
        await req;
      }finally{t.mock.timers.reset();}
    };
    const flush=()=>new Promise(r=>setImmediate(r));
    const update=async stamp=>{agents[1]={...agents[1],updatedAt:stamp};await f.host.directory(true);};
    const lostFailure=()=>[...f.host.descendantSummaryCache.entries()].find(([key])=>key.includes('lost'))?.[1]?.failure;
    await f.host.directory();
    // A and B both time out; B succeeds late, then A's late error answer arrives.
    await update('2026-10-25T00:05:00Z');
    mode='hang';
    await timedOutPoll();
    await timedOutPoll();
    pending[1].resolve(done);
    await flush();
    pending[0].reject(new Error('Session not found: lost-session'));
    await flush();
    assert.equal(lostFailure(),undefined);
    // A starts with no cached summary and times out, B succeeds and its entry is evicted, then A's late answer arrives.
    await update('2026-10-25T00:10:00Z');
    f.host.descendantSummaryCache.clear();
    await timedOutPoll();
    mode='ok';
    await poll();
    f.host.descendantSummaryCache.clear();
    pending[2].reject(new Error('Session not found: lost-session'));
    await flush();
    assert.equal(lostFailure(),undefined);
    // A times out, a pending-permission summary replaces the entry, then A's late answer arrives.
    await update('2026-10-25T00:15:00Z');
    mode='hang';
    await timedOutPoll();
    agents[1]={...agents[1],pendingPermissions:[{id:'p1',title:'Run tool'}]};
    await f.host.directory(true);
    await poll();
    pending[3].reject(new Error('Session not found: lost-session'));
    await flush();
    assert.equal(lostFailure(),undefined);
    // A late success of the newest request clears an earlier error answer.
    agents[1]={...agents[1],pendingPermissions:[]};
    await update('2026-10-25T00:20:00Z');
    mode='fail';
    await poll();
    assert.equal(lostFailure()?.count,1);
    mode='hang';
    await timedOutPoll();
    pending[4].resolve(done);
    await flush();
    assert.equal(lostFailure(),undefined);
    // A finishes within the UI timeout, but only after B has recorded a newer failure.
    await update('2026-10-25T00:25:00Z');
    const began=new Promise(resolve=>{started=resolve;});
    const earlier=poll();
    await began;
    mode='fail';await poll();
    assert.equal(lostFailure()?.count,1);
    pending.at(-1).resolve(done);await earlier;
    assert.equal(lostFailure()?.count,1,'the older success must preserve the newer failure');
  }finally{f.close();}
});
test('timeline circuit breaker regression: timeouts do not trip, overlapping drop counts once, historyBefore strike survives healthy tail, evicted sub releases, and close does not record strikes',async()=>{
  const f=fixture();
  try{
    const agents=Array.from({length:18},(_,i)=>({...f.a,id:`a${i}`,title:`Agent ${i}`,...(i===1?{labels:{'paseo.parent-agent-id':'a0'}}:{})}));
    f.client.fetchAgentHistory=async()=>({entries:agents.map(agent=>({...f.e,agent})),pageInfo:{nextCursor:null}});
    f.client.fetchAgent=async id=>({agent:agents.find(a=>a.id===id)});
    await f.host.directory();

    // 1. DaemonConnectionError with DAEMON_REQUEST_TIMEOUT must NOT trip while connected.
    f.client.fetchAgentTimeline=async()=>{
      const err=new Error('Timed out waiting for connection to send message');
      err.name='DaemonConnectionError';
      err.code='DAEMON_REQUEST_TIMEOUT';
      throw err;
    };
    for(let i=0;i<3;i++)await assert.rejects(()=>f.host.request('sessions.sync',{sessionId:'a0'}),/Timed out/);
    assert.equal(f.host.isTimelineTripped('a0',f.a.updatedAt,'tail'),false);

    // 2. Overlapping sync + descendants + historyBefore on one drop must count once per scope (never double-trip tail or before).
    let releaseDrop;
    const dropGate=new Promise(r=>{releaseDrop=r;});
    f.client.fetchAgentTimeline=async()=>{
      await dropGate;
      throw new Error('Transport closed (code 1006)');
    };
    const overlap=Promise.allSettled([
      f.host.request('sessions.sync',{sessionId:'a1'}),
      f.host.request('paseo.descendants',{sessionId:'a0',includeSummaries:true}),
      f.host.request('sessions.historyBefore',{sessionId:'a1',epoch:'e',before:5}),
      f.host.request('sessions.historyBefore',{sessionId:'a1',epoch:'e',before:4}),
    ]);
    await new Promise(r=>setTimeout(r,5));
    releaseDrop();
    const results=await overlap;
    assert.equal(results[0].status,'rejected');
    assert.equal(results[1].status,'fulfilled'); // descendants catches per-child errors
    assert.equal(results[2].status,'rejected');
    assert.equal(results[3].status,'rejected');
    assert.equal(f.host.isTimelineTripped('a1',f.a.updatedAt,'tail'),false);
    assert.equal(f.host.isTimelineTripped('a1',f.a.updatedAt,'before'),false);

    // 3. A historyBefore strike survives a healthy tail sync; second before disconnect trips before-scope only.
    let beforeCalls=0;
    f.client.fetchAgentTimeline=async(id,opts)=>{
      if(opts?.direction==='before'){
        beforeCalls++;
        throw new Error('Transport closed (code 1006)');
      }
      return {agent:agents.find(a=>a.id===id),epoch:'e',hasOlder:false,entries:[
        {seqStart:10,seqEnd:10,timestamp:'2026-10-25T00:00:00Z',item:{type:'assistant_message',text:'Healthy tail'}},
      ]};
    };
    await f.host.request('sessions.sync',{sessionId:'a1'}); // Clears tail strike, must keep before strike (count=1).
    await assert.rejects(()=>f.host.request('sessions.historyBefore',{sessionId:'a1',epoch:'e',before:10}),/Transport closed/);
    assert.equal(f.host.isTimelineTripped('a1',f.a.updatedAt,'before'),true);
    assert.equal(f.host.isTimelineTripped('a1',f.a.updatedAt,'tail'),false);
    const beforeSnapshot=beforeCalls;
    await assert.rejects(()=>f.host.request('sessions.historyBefore',{sessionId:'a1',epoch:'e',before:10}),/已暂停自动加载该会话历史/);
    assert.equal(beforeCalls,beforeSnapshot);
    // Healthy tail sync continues working cleanly even while scrollback is tripped.
    const tailOk=(await f.host.request('sessions.sync',{sessionId:'a1'})).result;
    assert.equal(tailOk.value.session.blocks.some(b=>b.text==='Healthy tail'),true);

    // 4. Eviction while awaiting sub.ready must release the pending subscription IMMEDIATELY (before sub.ready resolves).
    let resolveA2Sub,a2UnsubCount=0;
    f.client.subscribeAgentTimeline=(id)=>{
      if(id==='a2'){
        return Object.assign(()=>{a2UnsubCount++;},{ready:new Promise(r=>{resolveA2Sub=r;})});
      }
      return Object.assign(()=>{},{ready:Promise.resolve()});
    };
    f.client.fetchAgentTimeline=async id=>({agent:agents.find(a=>a.id===id),epoch:'e',hasOlder:false,entries:[]});
    const pendingA2=f.host.request('sessions.sync',{sessionId:'a2'});
    await new Promise(r=>setTimeout(r,5));
    // Fill 16 other histories to evict a2 while a2's sub.ready is still pending.
    for(let i=3;i<18;i++)await f.host.request('sessions.sync',{sessionId:`a${i}`});
    await f.host.request('sessions.sync',{sessionId:'a0'});
    assert.equal(f.host.histories.has('a2'),false);
    assert.equal(a2UnsubCount,1);
    resolveA2Sub();
    await pendingA2;
    assert.equal(a2UnsubCount,1);

    // 5. Intentional host.close() during an in-flight timeline load must not record a breaker strike.
    let rejectOnClose;
    f.client.fetchAgentTimeline=()=>new Promise((_,reject)=>{rejectOnClose=reject;});
    f.host.invalidate();
    const inflightBeforeClose=f.host.request('sessions.sync',{sessionId:'a3'});
    await new Promise(r=>setTimeout(r,5));
    f.host.close();
    rejectOnClose(new Error('Transport closed (code 1006)'));
    await assert.rejects(()=>inflightBeforeClose,/Transport closed/);
    assert.equal(f.host.timelineBreaker.records.has('a3'),false);
  }finally{f.close();}
});
test('timeline circuit breaker round-2 regressions: offline unsent guard, late descendant disconnect, summary/tail isolation, and tripped pendingQuestion',async t=>{
  const f=fixture();
  try{
    const root={...f.a,id:'root',title:'Root'};
    const children=Array.from({length:6},(_,i)=>({...f.a,id:`c${i}`,title:`Child ${i}`,labels:{'paseo.parent-agent-id':'root'}}));
    const questionAgent={
      ...f.a,id:'q1',title:'Question Agent',
      pendingPermissions:[{
        id:'perm-q1',kind:'question',name:'AskUserQuestion',title:'Need input',
        input:{questions:[{question:'Pick one',header:'Choice',options:[{label:'Alpha',description:'First'},{label:'Beta',description:'Second'}]}]},
      }],
    };
    const all=[root,...children,questionAgent];
    f.client.fetchAgentHistory=async()=>({entries:all.map(agent=>({...f.e,agent})),pageInfo:{nextCursor:null}});
    f.client.fetchAgent=async id=>({agent:all.find(a=>a.id===id)});
    await f.host.directory();

    // 1. Offline guard: timeout & unsent errors never count even when connected=false, and descendants skips unsent children after drop.
    const sentChildren=[];
    f.client.fetchAgentTimeline=async(id)=>{
      sentChildren.push(id);
      if(id==='c0'){
        f.host.connected=false;
        throw Object.assign(new Error('Transport closed (code 1006)'),{code:'DAEMON_CONNECTION_LOST',outcome:'unknown'});
      }
      throw Object.assign(new Error('Transport not connected'),{code:'DAEMON_CONNECTION_LOST'});
    };
    await f.host.request('paseo.descendants',{sessionId:'root',includeSummaries:true});
    // c4 and c5 were queued behind the 4 workers and must not be sent or struck while offline.
    assert.equal(sentChildren.includes('c4'),false);
    assert.equal(sentChildren.includes('c5'),false);
    assert.equal(f.host.timelineBreaker.records.has('c4\0summary'),false);
    assert.equal(f.host.timelineBreaker.records.has('c5\0summary'),false);
    // Timeout while offline also must never record a strike.
    const timeoutErr=Object.assign(new Error('Timed out waiting for connection'),{name:'DaemonConnectionError',code:'DAEMON_REQUEST_TIMEOUT'});
    assert.equal(f.host.recordTimelineError('c4',f.a.updatedAt,timeoutErr,{scope:'tail'}),null);
    assert.equal(f.host.timelineBreaker.records.has('c4'),false);
    f.host.connected=true;

    // 2. Short projected summary success must NOT erase a full canonical sync ('tail') strike.
    let syncFails=0;
    f.client.fetchAgentTimeline=async(id,opts)=>{
      if(opts?.projection==='projected'){
        return {agent:all.find(a=>a.id===id),epoch:'e',hasOlder:false,entries:[
          {seqStart:1,seqEnd:1,timestamp:'2026-10-25T00:00:01Z',item:{type:'assistant_message',text:'Short ok'}},
        ]};
      }
      syncFails++;
      throw new Error('Transport closed (code 1006)');
    };
    await assert.rejects(()=>f.host.request('sessions.sync',{sessionId:'c5'}),/Transport closed/);
    assert.equal(f.host.isTimelineTripped('c5',f.a.updatedAt,'tail'),false);
    await f.host.request('paseo.descendants',{sessionId:'root',includeSummaries:true});
    await assert.rejects(()=>f.host.request('sessions.sync',{sessionId:'c5'}),/Transport closed/);
    assert.equal(syncFails,2);
    assert.equal(f.host.isTimelineTripped('c5',f.a.updatedAt,'tail'),true);

    // 3. Late transport disconnect AFTER the 4s descendant summary timeout still records strikes and trips 'summary'.
    f.host.timelineBreaker.clear('c3');
    f.host.descendantSummaryCache.clear();
    let onC3Start=null;
    const lateRejectors=[];
    f.client.fetchAgentTimeline=(id)=>{
      if(id==='c3'){
        onC3Start?.();
        return new Promise((_,reject)=>{lateRejectors.push(reject);});
      }
      return Promise.resolve({agent:all.find(a=>a.id===id),epoch:'e',hasOlder:false,entries:[]});
    };
    t.mock.timers.enable({apis:['setTimeout']});
    try{
      for(let round=0;round<2;round++){
        const c3Started=new Promise(r=>{onC3Start=r;});
        const req=f.host.request('paseo.descendants',{sessionId:'root',includeSummaries:true});
        await c3Started;
        t.mock.timers.tick(4100);
        await req;
        // Now the daemon OOM-crashes after the 4s UI timeout already returned.
        lateRejectors.shift()(new Error('Transport closed (code 1006)'));
        await Promise.resolve();await Promise.resolve();
      }
    }finally{
      t.mock.timers.reset();
    }
    assert.equal(f.host.isTimelineTripped('c3',f.a.updatedAt,'summary'),true);

    // 4. Quarantined ('tail' tripped) degraded snapshot still preserves pendingQuestion form so user can answer it.
    f.client.fetchAgentTimeline=async()=>{throw new Error('Transport closed (code 1006)');};
    await assert.rejects(()=>f.host.request('sessions.sync',{sessionId:'q1'}),/Transport closed/);
    await assert.rejects(()=>f.host.request('sessions.sync',{sessionId:'q1'}),/Transport closed/);
    assert.equal(f.host.isTimelineTripped('q1',questionAgent.updatedAt,'tail'),true);
    const degradedQ=(await f.host.request('sessions.sync',{sessionId:'q1'})).result;
    assert.equal(degradedQ.value.needsInput,true);
    assert.ok(degradedQ.value.session.pendingQuestion);
    assert.equal(degradedQ.value.session.pendingQuestion.questions[0].prompt,'Pick one');
    assert.ok(degradedQ.value.session.blocks.some(b=>b.role==='error'&&/已暂停自动加载该会话历史/.test(b.text)));
  }finally{f.close();}
});

test('directoryRecentDays config: remote default 7, local full scan, explicit positive applies, 0/negative/invalid disables',()=>{
  assert.equal(directoryRecentDays(undefined,true),7);assert.equal(directoryRecentDays(undefined,false),0);
  assert.equal(directoryRecentDays(14,false),14);assert.equal(directoryRecentDays(3,true),3);
  for(const v of [0,-1,'7',NaN,Infinity,true])assert.equal(directoryRecentDays(v,true),0);
});

test('windowed remote directory sorts newest-first, excludes archived, stops at cutoff, pins out-of-window agents opened by id, and coalesces unknown statuses',async()=>{
  const rf=remoteFixture('srv-window');
  try{
    const host=new PaseoHost(rf.client,rf.directory,rows=>rows,{isRemoteHost:true,expectedServerId:'srv-window'});host.connected=true;
    assert.equal(host.recentDays,7);assert.equal(host.directoryTtl,30000);
    const day=86400000,at=d=>new Date(Date.now()-d*day).toISOString();
    const row=(id,d)=>({...rf.e,agent:{...rf.a,id,updatedAt:at(d)}});
    const pages=[[row('n1',0.1),row('n2',2)],[row('n3',6),row('old1',8)],[row('old2',9)]];
    const requests=[];
    rf.client.fetchAgentHistory=async req=>{requests.push(req);const i=req.page.cursor?Number(req.page.cursor):0;return {entries:pages[i],pageInfo:{nextCursor:i+1<pages.length?String(i+1):null}};};
    for(let i=0;i<2;i++)host.timelineBreaker.recordDisconnect('old2');
    await host.directory(true);
    assert.equal(host.isTimelineTripped('old2'),true,'a partial window cannot prune a quarantined older session');
    assert.equal(requests.length,2,'stops on the page whose tail is older than the cutoff');
    assert.deepEqual(requests[0],{page:{limit:200},filter:{includeArchived:false},sort:[{key:'updated_at',direction:'desc'}]});
    assert.deepEqual([...host.entries.keys()].sort(),['n1','n2','n3']);
    // Fresh for 30 s: an unforced list does not refetch.
    await host.directory();assert.equal(requests.length,2);
    // Out-of-window / archived statuses are ignored; a new in-window unknown id invalidates once.
    host.applyAgentStatus({payload:{agentId:'old1',info:{...rf.a,id:'old1',updatedAt:at(8)}}});assert.notEqual(host.directoryAt,0);
    host.applyAgentStatus({payload:{agentId:'arch',info:{...rf.a,id:'arch',updatedAt:at(0),archivedAt:at(0)}}});assert.notEqual(host.directoryAt,0);
    host.applyAgentStatus({payload:{agentId:'fresh',info:{...rf.a,id:'fresh',updatedAt:at(0)}}});assert.equal(host.directoryAt,0);
    await host.directory();await host.directoryWork;assert.equal(requests.length,4); // SWR: refresh runs in background.
    host.applyAgentStatus({payload:{agentId:'fresh',info:{...rf.a,id:'fresh',updatedAt:at(0)}}});assert.notEqual(host.directoryAt,0,'repeat broadcast does not reload again');
    // Opening an out-of-window agent by id fetches it directly and keeps it listed.
    rf.client.fetchAgent=async id=>id==='old2'?{agent:{...rf.a,id,updatedAt:at(9)},project:rf.e.project}:null;
    const entry=await host.target('old2');assert.equal(entry.agent.id,'old2');
    await host.directory(true);assert.equal(host.entries.has('old2'),true);
    await assert.rejects(host.target('nope'),/Unknown Paseo agent/);
    host.close();
  }finally{rf.close();}
});

test('remote project remains open for new sessions when the recent window is empty',async()=>{
  const rf=remoteFixture('srv-dormant');
  try{
    rf.host.recentDays=7;
    rf.a.updatedAt=new Date(Date.now()-8*86400000).toISOString();
    let pages=0;
    rf.client.fetchAgentHistory=async()=>{pages++;return {entries:[rf.e],pageInfo:{nextCursor:'older'}};};
    const list=async params=>(await rf.host.request('projects.list',params)).result;
    assert.deepEqual(await list({}),[]);
    const [project]=await list({includeAll:true,includeIcons:true});
    assert.equal(project.cwd,REMOTE_CWD);
    assert.equal(pages,1);
    assert.deepEqual((await rf.host.request('sessions.list',{projectId:project.id})).result,[]);
    rf.client.createWorkspace=async({source})=>{
      assert.deepEqual(source,{kind:'directory',path:REMOTE_CWD});
      return {workspace:{id:'new-workspace'}};
    };
    rf.client.createAgent=async({agentId,workspaceId,config})=>({...rf.a,id:agentId,workspaceId,cwd:config.cwd});
    const created=(await rf.host.request('commands.dispatch',{type:'create',commandId:'dormant-create',
      projectId:project.id,harness:'codex',model:'codex:gpt-5.4'})).result;
    assert.equal(created.paseoCreated,true);

    rf.client.fetchAgentHistory=async()=>({entries:[],pageInfo:{}});
    rf.client.listProjects=async()=>({projects:[{projectRootPath:'/idle',projectDisplayName:'Idle'}]});
    await rf.host.directory(true);
    assert.deepEqual((await list({includeAll:true})).map(p=>[p.cwd,p.name]),[['/idle','Idle']]);
  }finally{rf.close();}
});

test('windowed remote directory serves a stale snapshot immediately and triggers exactly one background refresh',async()=>{
  const rf=remoteFixture('srv-swr');
  try{
    const host=new PaseoHost(rf.client,rf.directory,rows=>rows,{isRemoteHost:true,expectedServerId:'srv-swr'});host.connected=true;
    const fresh=new Date().toISOString();let calls=0,release;
    rf.client.fetchAgentHistory=async()=>{calls++;if(calls===2)await new Promise(r=>{release=r;});return {entries:[{...rf.e,agent:{...rf.a,id:`a${calls}`,updatedAt:fresh}}],pageInfo:{}};};
    await host.directory();assert.equal(calls,1);
    host.directoryAt=Date.now()-31000; // TTL expired
    await host.directory();await host.directory();
    assert.equal(calls,2,'one refresh for two stale calls');assert.deepEqual([...host.entries.keys()],['a1'],'stale snapshot served while refreshing');
    release();await host.directoryWork;assert.deepEqual([...host.entries.keys()],['a2']);
    host.invalidate();rf.client.fetchAgentHistory=async()=>{calls++;throw Error('boom');};
    await host.directory();await new Promise(r=>setTimeout(r,0));assert.equal(calls,3);assert.deepEqual([...host.entries.keys()],['a2'],'failure keeps snapshot');
    host.close();
  }finally{rf.close();}
});

test('windowed remote directory resolves before workspaces arrive and attaches them afterwards',async()=>{
  const rf=remoteFixture('srv-ws');
  try{
    const host=new PaseoHost(rf.client,rf.directory,rows=>rows,{isRemoteHost:true,expectedServerId:'srv-ws'});host.connected=true;
    rf.client.fetchAgentHistory=async()=>({entries:[{...rf.e,agent:{...rf.a,updatedAt:new Date().toISOString()}}],pageInfo:{}});
    let release,calls=0;
    rf.client.fetchWorkspaces=async()=>{calls++;await new Promise(r=>{release=r;});return {entries:[{id:'w-remote',name:'Remote WS',title:'Pinned title',pinnedAt:'2026-11-27T00:00:00Z',workspaceKind:'directory'}],pageInfo:{}};};
    await host.directory(true);
    const projectId=[...host.projects.keys()][0];
    let row=(await host.request('sessions.list',{projectId})).result[0];
    assert.equal(row.title,'Remote WS','falls back to project.workspaceName');assert.equal(row.pinned,false);assert.equal(calls,1);
    release();await host.workspaceWork;
    row=(await host.request('sessions.list',{projectId})).result[0];
    assert.equal(row.title,'Pinned title');assert.equal(row.pinned,true);
    // A steady-state refresh reuses the known workspace object: no flash while the next lookup is pending.
    await host.directory(true);row=(await host.request('sessions.list',{projectId})).result[0];
    assert.equal(row.pinned,true);assert.equal(calls,2);release();await host.workspaceWork;
    host.close();
  }finally{rf.close();}
});

test('remote first history load is one small tail page that reports hasOlder, and historyBefore pages 40 rows',async()=>{
  const rf=remoteFixture('srv-hist');
  try{
    const rows=(from,to)=>Array.from({length:to-from+1},(_,i)=>({seqStart:from+i,seqEnd:from+i,timestamp:'2026-11-24T00:00:00Z',item:{type:'user_message',text:`m${from+i}`}}));
    const calls=[];
    rf.client.fetchAgentTimeline=async(_,o)=>{calls.push([o.direction,o.limit]);
      if(o.direction==='tail')return {agent:rf.a,epoch:'e1',hasOlder:true,startCursor:{epoch:'e1',seq:1000-o.limit+1},endCursor:{epoch:'e1',seq:1000},entries:rows(1000-o.limit+1,1000)};
      const end=o.cursor.seq-1;return {agent:rf.a,epoch:'e1',hasOlder:end-o.limit>0,startCursor:{epoch:'e1',seq:end-o.limit+1},entries:rows(end-o.limit+1,end)};};
    const h=await rf.host.history(rf.a.id);
    assert.deepEqual(calls,[['tail',40]]);
    assert.equal(h.entries.length,40);assert.equal(h.page.hasOlder,true);
    assert.deepEqual(h.snapshot.session.historyWindow,{epoch:'e1',before:961});
    const older=(await rf.host.request('sessions.historyBefore',{sessionId:rf.a.id,epoch:'e1',before:961,limit:100})).result;
    assert.deepEqual(calls.at(-1),['before',40]);assert.equal(older.before,921);assert.equal(older.blocks.length>0,true);
  }finally{rf.close();}
});

test('remote contiguous history refresh pulls only rows after the last seq, loops on hasNewer, and reloads the tail on replacement',async()=>{
  const rf=remoteFixture('srv-after');
  try{
    const row=(seq,text=`m${seq}`)=>({seqStart:seq,seqEnd:seq,timestamp:'2026-11-24T00:00:00Z',item:{type:'assistant_message',text}});
    const range=(a,b)=>Array.from({length:b-a+1},(_,i)=>row(a+i));
    let head=100,grown=null,onMessage;const calls=[];
    rf.client.subscribeAgentTimeline=(_,cb)=>{onMessage=cb;return Object.assign(()=>{},{ready:Promise.resolve()});};
    rf.client.fetchAgentTimeline=async(_,o)=>{calls.push([o.direction,o.cursor?.seq??null,o.limit]);
      if(o.direction==='tail')return {agent:rf.a,epoch:'e1',hasOlder:true,endCursor:{epoch:'e1',seq:head},entries:range(head-o.limit+1,head)};
      // 'after' is exclusive of cursor.seq; a grown last row comes back whole with the same seqStart.
      const from=o.cursor.seq+1,to=Math.min(head,o.cursor.seq+o.limit),entries=[...(grown&&o.cursor.seq===100?[grown]:[]),...(from<=to?range(from,to):[])];
      return {agent:rf.a,epoch:'e1',reset:false,staleCursor:false,gap:false,hasNewer:to<head,endCursor:entries.length?{epoch:'e1',seq:Math.max(o.cursor.seq,to)}:null,entries};};
    let h=await rf.host.history(rf.a.id);assert.deepEqual(calls,[['tail',null,40]]);
    await new Promise(r=>setTimeout(r,0)); // subscription live -> one gap-closing refresh
    h=await rf.host.history(rf.a.id);assert.deepEqual(calls.at(-1),['after',100,40]);assert.equal(h.entries.length,40);
    head=150;grown=row(100,'m100 grown');onMessage({type:'agent_stream'});
    h=await rf.host.history(rf.a.id);
    assert.deepEqual(calls.slice(-2),[['after',100,40],['after',140,40]]);
    assert.equal(h.entries.length,90);assert.equal(h.entries.at(-1).seqStart,150);
    assert.equal(h.entries.find(e=>e.seqStart===100).item.text,'m100 grown');
    assert.equal(h.snapshot.session.historyWindow.before,61);
    onMessage({type:'agent.timeline.replacement'});
    h=await rf.host.history(rf.a.id);assert.deepEqual(calls.at(-1),['tail',null,40]);assert.equal(h.entries.length,40);
    // A send racing an incremental fetch must discard both its rows and its cursor.
    const fetch=rf.client.fetchAgentTimeline;let first=true;
    rf.client.fetchAgentTimeline=async(id,options)=>{
      const page=await fetch(id,options);
      if(!first)return page;
      first=false;rf.host.invalidate();
      return {...page,endCursor:{epoch:'e1',seq:999},entries:[row(999,'stale row')]};
    };
    head=151;onMessage({type:'agent_stream'});
    h=await rf.host.history(rf.a.id);
    assert.deepEqual(calls.slice(-2),[['after',150,40],['after',150,40]]);
    assert.equal(h.entries.at(-1).seqEnd,151);assert.equal(h.page.endCursor.seq,151);
    head=1200;onMessage({type:'agent_stream'});
    h=await rf.host.history(rf.a.id);assert.equal(h.page.endCursor.seq,1151);
    // No new stream event: the next sync still catches the rest of the known backlog.
    h=await rf.host.history(rf.a.id);assert.equal(h.page.endCursor.seq,head);
  }finally{rf.close();}
});

test('remote after-refresh advances past filtered empty pages and oversized tail keeps historyBefore cursor',async()=>{
  const rf=remoteFixture('srv-empty-tail');
  try{
    const row=(seq,text=`m${seq}`)=>({seqStart:seq,seqEnd:seq,timestamp:'2026-11-24T00:00:00Z',item:{type:'assistant_message',text}});
    const range=(a,b)=>Array.from({length:b-a+1},(_,i)=>row(a+i));
    let onMessage;const afterSeqs=[];
    rf.client.subscribeAgentTimeline=(_,cb)=>{onMessage=cb;return Object.assign(()=>{},{ready:Promise.resolve()});};
    rf.client.fetchAgentTimeline=async(_,o)=>{
      if(o.direction==='tail'){
        return {agent:rf.a,epoch:'e1',hasOlder:false,startCursor:{epoch:'e1',seq:1},endCursor:{epoch:'e1',seq:1005},entries:range(1,1005)};
      }
      afterSeqs.push(o.cursor.seq);
      if(o.cursor.seq===1005){
        return {agent:rf.a,epoch:'e1',reset:false,staleCursor:false,gap:false,hasNewer:true,endCursor:{epoch:'e1',seq:1045},entries:[]};
      }
      return {agent:rf.a,epoch:'e1',reset:false,staleCursor:false,gap:false,hasNewer:false,endCursor:{epoch:'e1',seq:1046},entries:[row(1046,'after-filtered')]};
    };
    let h=await rf.host.history(rf.a.id);
    assert.equal(h.entries.length,1000);
    assert.equal(h.entries[0].seqStart,6);
    assert.equal(h.page.hasOlder,true);
    assert.deepEqual(h.snapshot.session.historyWindow,{epoch:'e1',before:6});
    onMessage({type:'agent_stream'});
    h=await rf.host.history(rf.a.id);
    assert.deepEqual(afterSeqs,[1005,1045]);
    assert.equal(h.page.endCursor.seq,1046);
    assert.equal(h.entries.at(-1).seqEnd,1046);
    assert.equal(h.entries.at(-1).item.text,'after-filtered');
    assert.equal(h.dirty,false);
  }finally{rf.close();}
});

test('pre-send directory scan cannot roll a running session back to idle and sends in other chats never disrupt history(a)',async()=>{
  const f=fixture();
  try{
    const dir=f.directory;
    f.a.cwd=dir;f.e.project.checkout.cwd=dir;
    const mkAgent=(id,ws)=>({...f.a,id,workspaceId:ws,title:`Chat ${id}`,status:'idle',activeTurn:null,updatedAt:'2026-10-25T00:00:05Z'});
    const agents=new Map([['a',{...f.a,status:'idle',activeTurn:null}],['b',mkAgent('b','wb')],['c',mkAgent('c','wc')],['d',mkAgent('d','wd')]]);
    const entryFor=a=>({...f.e,agent:{...a},project:{...f.e.project,checkout:{...f.e.project.checkout,cwd:dir}}});
    let pauseWorkspaces=null,workspacesPaused=null;
    f.client.fetchAgentHistory=async()=>({entries:[...agents.values()].map(entryFor),pageInfo:{}});
    f.client.fetchWorkspaces=async()=>{
      if(pauseWorkspaces){workspacesPaused?.();await pauseWorkspaces;}
      return {entries:[{id:'w',title:'Main',workspaceDirectory:dir},{id:'wb',title:'B',workspaceDirectory:dir},{id:'wc',title:'C',workspaceDirectory:dir},{id:'wd',title:'D',workspaceDirectory:dir}],pageInfo:{}};
    };
    f.client.fetchAgent=async id=>agents.has(id)?{agent:{...agents.get(id)}}:null;
    f.client.sendAgentMessage=async id=>{
      const cur=agents.get(id);
      agents.set(id,{...cur,status:'running',activeTurn:{turnId:`turn-${id}`},updatedAt:'2026-10-25T00:01:00Z'});
      return {accepted:true};
    };
    await f.host.directory(true);

    // 1. Blocker 4: directory scan starts while 'a' is idle, pauses during workspace fetch;
    // 'a' receives a send + running status event; stale directory scan must NOT roll 'a' back to idle.
    const wsGate=Promise.withResolvers(),wsHit=Promise.withResolvers();
    pauseWorkspaces=wsGate.promise;workspacesPaused=wsHit.resolve;
    const staleScan=f.host.directory(true);
    await wsHit.promise;
    await f.host.command({type:'send',sessionId:'a',commandId:'send-a-1',text:'go'});
    f.host.applyAgentStatus({payload:{agentId:'a',info:{...agents.get('a')}}});
    assert.equal(f.host.entries.get('a').paseoBucket,'running');
    pauseWorkspaces=null;workspacesPaused=null;wsGate.resolve();
    await staleScan;
    assert.equal(f.host.entries.get('a').agent.status,'running');
    assert.equal(f.host.entries.get('a').paseoBucket,'running');

    // 2. Blocker 5: three sends in unrelated chats b, c, d while history('a') is fetching
    // must NOT invalidate or fail history('a'). Warm once so incremental fetch uses 1 call.
    f.client.fetchAgentTimeline=async id=>({agent:{...agents.get(id)},epoch:'e1',entries:[{seqStart:1,seqEnd:1,timestamp:'2026-10-25T00:00:01Z',item:{type:'user_message',text:'hi'}}],startCursor:null,hasOlder:false});
    await f.host.history('a');
    f.host.histories.get('a').dirty=true;
    const tlGate=Promise.withResolvers(),tlHit=Promise.withResolvers();
    let tlCalls=0;
    f.client.fetchAgentTimeline=async id=>{
      tlCalls++;
      if(id==='a'&&tlCalls===1){tlHit.resolve();await tlGate.promise;}
      return {agent:{...agents.get(id)},epoch:'e1',entries:[{seqStart:1,seqEnd:1,timestamp:'2026-10-25T00:00:01Z',item:{type:'user_message',text:'hi'}},{seqStart:2,seqEnd:2,timestamp:'2026-10-25T00:00:02Z',item:{type:'assistant_message',text:'working'}}],startCursor:null,hasOlder:false};
    };
    const histPromise=f.host.history('a');
    await tlHit.promise;
    await f.host.command({type:'send',sessionId:'b',commandId:'send-b-1',text:'b'});
    await f.host.command({type:'send',sessionId:'c',commandId:'send-c-1',text:'c'});
    await f.host.command({type:'send',sessionId:'d',commandId:'send-d-1',text:'d'});
    tlGate.resolve();
    const h=await histPromise;
    assert.equal(tlCalls,1,'unrelated sends in b/c/d must not force retries of history(a)');
    assert.equal(h.snapshot.session.id,'a');
  }finally{f.close();}
});
}

test('a status-only agent_status during an in-flight directory refresh keeps the snapshot and merges the newer status',async()=>{
  const f=fixture();
  try{
    await f.host.directory(true);
    let release,entered;const gate=new Promise(r=>{release=r;}),started=new Promise(r=>{entered=r;});
    const stale={...f.e,agent:{...f.e.agent,status:'idle',activeTurn:null}};
    f.client.fetchAgentHistory=async()=>{entered();await gate;return {entries:[stale],pageInfo:{nextCursor:null}};};
    const loadedAt=f.host.directoryAt;
    const refresh=f.host.directory(true);
    await started;
    f.host.applyAgentStatus({payload:{agentId:'a',info:{...f.e.agent,status:'running',activeTurn:{turnId:'t-live'}}}});
    release();await refresh;
    assert.ok(f.host.directoryAt>=loadedAt&&f.host.directoryAt!==0,'snapshot is committed, not discarded');
    assert.equal(f.host.entries.get('a').agent.status,'running');
    assert.equal(f.host.entries.get('a').agent.activeTurn?.turnId,'t-live');
  }finally{f.close();}
});

const placeholder=(token,over={},data={})=>({seqStart:9,seqEnd:9,item:{type:'plugin',id:`suggestion-${token}`,pluginId:'next-input',kind:'next-input',version:1,data:{agentId:'a',workspaceId:'w',token,status:'idle',text:'',...data},...over}});
const asked={seqStart:1,seqEnd:1,item:{type:'user_message',text:'q'}};

test('nextInputToken only accepts the newest next-input v1 placeholder of this agent after the last user message',()=>{
  assert.equal(nextInputToken([asked,placeholder('t1')],'a'),'t1');
  assert.equal(nextInputToken([asked,placeholder('old'),placeholder('new')],'a'),'new');
  assert.equal(nextInputToken([asked,placeholder('t1'),{seqStart:10,seqEnd:10,item:{type:'user_message',text:'next'}}],'a'),null);
  assert.equal(nextInputToken([asked,placeholder('t1',{},{agentId:'other'})],'a'),null);
  assert.equal(nextInputToken([asked,placeholder('t1',{pluginId:'other'})],'a'),null);
  assert.equal(nextInputToken([asked,placeholder('t1',{kind:'other'})],'a'),null);
  assert.equal(nextInputToken([asked,placeholder('t1',{version:2})],'a'),null);
  assert.equal(nextInputToken([asked,{seqStart:9,seqEnd:9,item:{type:'assistant_message',text:'x'}}],'a'),null);
});

test('sessions.sync exposes the token only while idle; paseo.nextInput forwards solely to next-input suggestions.predict',async()=>{
  const f=fixture();try{
    const calls=[];
    f.client.listAvailableProviders=async()=>({providers:[{provider:'hermes',available:true}]});
    f.client.invokePluginRpc=async(...args)=>{calls.push(args);return {status:'ready',text:'go on',extra:1};};
    f.client.fetchAgentTimeline=async()=>({agent:f.a,epoch:'e',hasOlder:false,entries:[asked,placeholder('t1')]});
    assert.ok((await f.host.request('environment.describe',{})).result.capabilities.includes('paseo.nextInput'));
    const idle=(await f.host.request('sessions.sync',{sessionId:'a'})).result.value;
    assert.deepEqual(idle.session.paseoNextInput,{token:'t1'});
    assert.ok(!idle.session.blocks.some(b=>b.text?.includes('suggestion')));
    f.a.status='running';f.host.invalidate();
    assert.equal((await f.host.request('sessions.sync',{sessionId:'a'})).result.value.session.paseoNextInput,undefined);
    const out=await f.host.request('paseo.nextInput',{sessionId:'a',token:'t1',pluginId:'evil',method:'x'});
    assert.deepEqual(out.result,{status:'ready',text:'go on'});
    assert.deepEqual(calls,[['next-input','suggestions.predict',{agentId:'a',token:'t1'}]]);
    await assert.rejects(f.host.request('paseo.nextInput',{sessionId:'a'}),/Invalid next-input/);
    assert.equal(calls.length,1);
    // Only a user's retry (exactly true) asks next-input to run a failed request again.
    await f.host.request('paseo.nextInput',{sessionId:'a',token:'t1',retry:true});
    await f.host.request('paseo.nextInput',{sessionId:'a',token:'t1',retry:'yes'});
    assert.deepEqual(calls.slice(1),[['next-input','suggestions.predict',{agentId:'a',token:'t1',retry:true}],
      ['next-input','suggestions.predict',{agentId:'a',token:'t1'}]]);
  }finally{f.close();}
});

import {CLIENT_CAPS} from 'paseo-source/packages/protocol/src/client-capabilities.ts';
import {HOST_CLIENT_CAPABILITIES} from './sdk.mjs';
test('only the primary host client asks Paseo for plugin rows; the legacy bridge and remote hosts do not',()=>{
  assert.equal(HOST_CLIENT_CAPABILITIES[CLIENT_CAPS.pluginTimelineItems],true,
    'Paseo drops plugin timeline rows (history fetch and live stream) for clients without pluginTimelineItems, so next-input never gets a token; host.mjs must connect with HOST_CLIENT_CAPABILITIES');
  assert.equal(PASEO_CLIENT_CAPABILITIES[CLIENT_CAPS.pluginTimelineItems],false,
    'The --paseo-legacy-ui bridge renders every plugin row as an unsupported assistant message; keep plugin rows off in the shared capabilities');
});
test('a next-input placeholder written seconds after a turn does not stretch that turn duration',()=>{
  const e=(seq,type,at)=>({seqStart:seq,seqEnd:seq,timestamp:at,item:{type,text:`m${seq}`}});
  const plugin=(seq,at)=>({seqStart:seq,seqEnd:seq,timestamp:at,item:{type:'plugin',pluginId:'next-input',kind:'next-input',version:1,data:{agentId:'a',token:'t'}}});
  assert.equal(projectBlocks({epoch:'e',agent:{status:'idle'}},[e(1,'user_message',1000),e(2,'assistant_message',6000),plugin(3,9500)])[0].durationMs,5000);
  const blocks=projectBlocks({epoch:'e',agent:{status:'idle'}},[e(1,'user_message',1000),e(2,'assistant_message',6000),plugin(3,9500),e(4,'user_message',20000),e(5,'assistant_message',21000)]);
  assert.deepEqual(blocks.map(b=>[b.role,b.durationMs]),[['user',5000],['assistant',undefined],['user',1000],['assistant',undefined]]);
});

test('side questions require a connected B1 host and a capable session to start',async()=>{
  const f=fixture();try{
    let enabled=false;
    f.client.listAvailableProviders=async()=>({providers:[]});
    f.client.getLastServerInfoMessage=()=>({serverId:SERVER,features:{agentSideQuestions:enabled}});
    const caps=async()=>(await f.host.request('environment.describe',{})).result.capabilities;
    assert.ok(!(await caps()).includes('paseo.sideQuestions'));
    for(const op of ['start','get','cancel'])
      await assert.rejects(f.host.request('paseo.sideQuestion.'+op,{sessionId:'a',jobId:'j',question:'hi'}),/Update the host/);
    enabled=true;
    assert.ok((await caps()).includes('paseo.sideQuestions'));
    assert.equal((await f.host.history('a')).snapshot.session.paseoSideQuestions,false);
    await assert.rejects(f.host.request('paseo.sideQuestion.start',{sessionId:'a',question:'hi'}),/unsupported/);
    f.a.capabilities={supportsSideQuestions:true};f.host.invalidate();
    assert.equal((await f.host.history('a')).snapshot.session.paseoSideQuestions,true);
    f.a.labels={'paseo.parent-agent-id':'leader'};f.host.invalidate();
    assert.equal((await f.host.history('a')).snapshot.session.paseoSideQuestions,false);
    f.host.connected=false;
    assert.ok(!(await caps()).includes('paseo.sideQuestions'));
  }finally{f.close();}
});

test('side question RPC forwards only the selected agent, job, question and exchange fields',async()=>{
  const f=fixture(),calls=[];try{
    f.client.getLastServerInfoMessage=()=>({serverId:SERVER,features:{agentSideQuestions:true}});
    f.a.capabilities={supportsSideQuestions:true};
    f.client.startSideQuestion=async(...args)=>{calls.push(args);return {jobId:'j'};};
    f.client.readSideQuestion=async(...args)=>{calls.push(args);return {state:args[2]?'cancelled':'running'};};
    const p={sessionId:'a',agentId:'other',question:'next',jobId:'j',cancel:true,history:[{question:'q',response:'r',extra:true}]};
    for(const [op,want] of [['start',{jobId:'j'}],['get',{state:'running'}],['cancel',{state:'cancelled'}]])
      assert.deepEqual((await f.host.request('paseo.sideQuestion.'+op,p)).result,want);
    assert.deepEqual(calls,[['a','next',[{question:'q',response:'r'}]],['a','j',false],['a','j',true]]);
    for(const bad of [{sessionId:' '},{question:' '},{question:'问'.repeat(2731)},{history:{}},{history:null},
      {history:[null]},{history:[{question:'q'}]},{history:Array(21).fill(p.history[0])},{history:[{question:'q',response:'界'.repeat(10923)}]}])
      await assert.rejects(f.host.request('paseo.sideQuestion.start',{...p,...bad}),/Invalid side question/);
    for(const op of ['get','cancel'])
      await assert.rejects(f.host.request('paseo.sideQuestion.'+op,{...p,jobId:0}),/Invalid side question/);
    assert.equal(calls.length,3);assert.equal(f.events.sends,0);assert.equal(f.events.cancels,0);
  }finally{f.close();}
});

test('background work RPCs gate host capabilities, validate the target and forward the exact stop token',async()=>{
  const f=fixture(),calls=[];try{
    const features={agentBackgroundWork:false,agentBackgroundWorkStop:false};
    let serverId=SERVER;
    f.client.getLastServerInfoMessage=()=>({serverId,features});
    f.client.listAvailableProviders=async()=>({providers:[]});
    const work={id:'work',kind:'shell',description:'Worker',startedAt:f.a.updatedAt,canStop:true,stopToken:'opaque'};
    f.client.listAgentBackgroundWork=async id=>{calls.push(['list',id]);return [work];};
    f.client.stopAgentBackgroundWork=async(...args)=>{calls.push(['stop',...args]);};
    const caps=async()=>(await f.host.request('environment.describe',{})).result.capabilities.filter(cap=>cap.startsWith('paseo.backgroundWork'));
    const params={sessionId:'a',agentId:'other',id:work.id,stopToken:work.stopToken};
    const list=()=>f.host.request('paseo.backgroundWork.list',params);
    const stop=(over={})=>f.host.request('paseo.backgroundWork.stop',{...params,...over});
    assert.deepEqual(await caps(),[]);
    await assert.rejects(list(),/Update the host/);
    await assert.rejects(stop(),/Update the host/);
    features.agentBackgroundWork=true;
    assert.deepEqual(await caps(),['paseo.backgroundWork']);
    assert.deepEqual((await list()).result,{items:[{...work,command:null,canStop:false,stopToken:null}]});
    features.agentBackgroundWorkStop=true;
    assert.deepEqual(await caps(),['paseo.backgroundWork','paseo.backgroundWork.stop']);
    assert.deepEqual((await list()).result,{items:[{...work,command:null}]});
    await assert.rejects(stop({id:' '}),/Invalid background work/);
    await assert.rejects(stop({stopToken:0}),/Invalid background work/);
    await assert.rejects(stop({sessionId:'missing'}),/Unknown Paseo agent/);
    assert.deepEqual((await stop()).result,{ok:true});
    serverId='different-daemon';
    await assert.rejects(list(),/identity changed/);
    await assert.rejects(stop(),/identity changed/);
    f.host.connected=false;
    assert.deepEqual(await caps(),[]);
    assert.deepEqual(calls,[['list','a'],['list','a'],['stop','a',{id:'work',canStop:true,stopToken:'opaque'}]]);
  }finally{f.close();}
});

test('background work observations update only their session revision, beat stale lists and release on disconnect or close',async()=>{
  const f=fixture(),observers=[];let releases=0;try{
    const features={agentBackgroundWork:false,agentBackgroundWorkStop:true};
    f.client.getLastServerInfoMessage=()=>({serverId:SERVER,features});
    f.a.backgroundWork={count:1};
    f.client.observeAgentBackgroundWork=()=>({
      subscribe:observer=>observers.push(observer),
      release:async()=>{releases++;},
    });
    const connect=()=>{f.host.connected=false;f.host.connected=true;};
    connect();
    assert.equal(observers.length,0);
    features.agentBackgroundWork=true;
    connect();
    f.host.connected=true;
    assert.equal(observers.length,1);
    const sync=async revision=>(await f.host.request('sessions.sync',{sessionId:'a',revision})).result;
    const first=await sync(),{directoryAt,directoryGeneration}=f.host;
    assert.equal(first.value.session.paseoBackgroundWork,undefined);
    assert.equal(first.value.session.paseoBackgroundWorkCount,1);
    const work={id:'shell-1',kind:'shell',description:null,command:'sleep 5',startedAt:f.a.updatedAt,canStop:true,stopToken:'token'};
    const push=(agentId,items,observer=observers.at(-1))=>observer.update({type:'agent.background_work.update',payload:{agentId,items}});
    push('other',[work]);
    assert.equal((await sync(first.value.revision)).kind,'unchanged');

    let finishList;
    const listStarted=new Promise(started=>{
      f.client.listAgentBackgroundWork=()=>new Promise(resolve=>{finishList=resolve;started();});
    });
    const list=f.host.request('paseo.backgroundWork.list',{sessionId:'a'});
    await listStarted;
    push('a',[{...work,extra:'ignored'}]);
    finishList([]);
    assert.deepEqual((await list).result,{items:[work]});
    const update=await sync(first.value.revision);
    assert.equal(update.kind,'delta');
    assert.deepEqual(update.blocks,[]);
    assert.deepEqual(update.value.session.paseoBackgroundWork,[work]);
    push('a',[]);
    const cleared=await sync(update.value.revision);
    assert.equal(cleared.kind,'delta');
    assert.deepEqual(cleared.value.session.paseoBackgroundWork,[]);
    assert.equal(f.host.directoryAt,directoryAt);
    assert.equal(f.host.directoryGeneration,directoryGeneration);

    let reconnectList;
    const reconnectStarted=new Promise(started=>{
      f.client.listAgentBackgroundWork=id=>new Promise(resolve=>{reconnectList=resolve;started(id);});
    });
    connect();
    assert.equal(releases,1);
    assert.equal(observers.length,2);
    push('a',[work],observers[0]);
    assert.equal(await reconnectStarted,'a');
    const disconnected=await sync(cleared.value.revision);
    assert.equal(disconnected.value.session.paseoBackgroundWork,undefined);
    assert.equal(disconnected.value.session.paseoBackgroundWorkCount,1);
    const listing=f.host.backgroundWork.listing.get('a');
    reconnectList([work]);
    await listing;
    const restored=await sync(disconnected.value.revision);
    assert.deepEqual(restored.value.session.paseoBackgroundWork,[work]);
    f.host.close();
    assert.equal(releases,2);
  }finally{f.close();}
});

test('archiveIfIdle checks the live agent and the full labeled child directory before archiving',async()=>{
  const f=fixture(),archives=[],queries=[];try{
    await f.host.directory();
    const history=f.client.fetchAgentHistory;
    let child={id:'older-child',workspaceId:'another-workspace',labels:{'paseo.parent-agent-id':'a'}};
    f.client.fetchAgentHistory=async params=>{
      if(!params.filter.labels)return history(params);
      queries.push(params);
      return {entries:child?[{agent:child}]:[]};
    };
    f.client.archiveAgent=async id=>{archives.push(id);f.a.archivedAt=f.a.updatedAt;return {archivedAt:f.a.archivedAt};};
    const archive=async()=>(await f.host.request('paseo.archiveIfIdle',{sessionId:'a'})).result;
    f.client.fetchAgent=async id=>({agent:{...f.a,id,status:'running'}});
    assert.deepEqual(await archive(),{archived:false,reason:'busy'});
    assert.equal(queries.length,0);
    f.client.fetchAgent=async id=>({agent:{...f.a,id}});
    assert.deepEqual(await archive(),{archived:false,reason:'has_active_children'});
    assert.deepEqual(queries[0].filter,{includeArchived:false,includeBackground:true,labels:{'paseo.parent-agent-id':'a'}});
    assert.deepEqual(archives,[]);
    child={...child,archivedAt:f.a.updatedAt};
    assert.deepEqual(await archive(),{archived:true,sessionId:'a'});
    assert.equal(f.host.entries.get('a').agent.archivedAt,f.a.updatedAt);
    assert.deepEqual(await archive(),{archived:false,alreadyArchived:true});
    assert.deepEqual(archives,['a']);
  }finally{f.close();}
});

test('fork context is read-only for both idle and running agents and forwards only the requested boundaries',async()=>{
  const f=fixture(),calls=[];try{
    const features={agentForkContext:false};
    f.client.getLastServerInfoMessage=()=>({serverId:SERVER,features});
    f.client.listAvailableProviders=async()=>({providers:[]});
    const attachment={type:'text',mimeType:'text/plain',contextKind:'chat_history',text:'Conversation'};
    const boundaryCursor={epoch:'timeline',seq:0};
    const payload={attachment,itemCount:3};
    f.client.buildAgentForkContext=async(id,boundary)=>{calls.push([id,boundary]);return {...payload,...boundary};};
    const fork=(over={})=>f.host.request('paseo.forkContext',{sessionId:'a',agentId:'other',...over});
    const advertised=async()=>(await f.host.request('environment.describe',{})).result.capabilities.includes('paseo.fork');
    assert.equal(await advertised(),false);
    await assert.rejects(fork(),/Update the host/);
    features.agentForkContext=true;
    assert.equal(await advertised(),true);
    assert.deepEqual((await fork()).result,{title:null,text:attachment.text,itemCount:3,boundaryMessageId:null,boundaryCursor:null});

    f.a.status='running';f.a.activeTurn={turnId:'turn'};
    attachment.title='Fork of conversation';
    assert.deepEqual((await fork({boundaryMessageId:'msg',boundaryCursor})).result,{
      title:attachment.title,text:attachment.text,itemCount:3,boundaryMessageId:'msg',boundaryCursor,
    });
    payload.attachment=null;
    await assert.rejects(fork({boundaryCursor}),/no fork context/);
    f.a.archivedAt=f.a.updatedAt;
    await assert.rejects(fork(),/Archived Paseo/);
    await assert.rejects(fork({sessionId:'missing'}),/Unknown Paseo agent/);
    f.host.connected=false;
    assert.equal(await advertised(),false);
    await assert.rejects(fork(),/disconnected/);
    assert.deepEqual(calls,[['a',{}],['a',{boundaryMessageId:'msg',boundaryCursor}],['a',{boundaryCursor}]]);
    assert.deepEqual(f.events,{sends:0,cancels:0,writes:[]});
  }finally{f.close();}
});

test('a side question loads a dormant top-level Claude or Codex session through its command list first',async()=>{
  const f=fixture(),calls=[];try{
    f.client.getLastServerInfoMessage=()=>({serverId:SERVER,features:{agentSideQuestions:true}});
    let loads=true,error=null;
    f.client.listCommands=async opts=>{
      calls.push(['load',opts]);
      if(loads)Object.assign(f.a,{status:'idle',capabilities:{supportsSideQuestions:true}});
      return {agentId:'a',commands:[],error};
    };
    f.client.startSideQuestion=async(...args)=>{calls.push(['start',...args]);return {jobId:'j'};};
    const offered=async()=>{f.host.invalidate();return (await f.host.history('a')).snapshot.session.paseoSideQuestions;};
    const ask=()=>f.host.request('paseo.sideQuestion.start',{sessionId:'a',question:'q'});
    const dormant=agent=>Object.assign(f.a,{status:'closed',capabilities:{supportsStreaming:false},archivedAt:null,labels:{}},agent);
    // A collected runtime reports the stored default capabilities, which carry no side-question flag.
    dormant({provider:'codex'});
    assert.equal(await offered(),true);
    assert.deepEqual((await ask()).result,{jobId:'j'});
    assert.deepEqual((await ask()).result,{jobId:'j'});
    assert.deepEqual(calls.splice(0),[['load',{agentId:'a'}],['start','a','q',[]],['start','a','q',[]]]);
    dormant({provider:'claude-code'});error='Agent does not support listing commands';
    assert.deepEqual((await ask()).result,{jobId:'j'});
    loads=false;dormant({provider:'claude',status:'idle',capabilities:{supportsSideQuestions:false}});error=null;
    assert.equal(await offered(),true);
    await assert.rejects(ask(),/unsupported/);
    error='resume failed';
    await assert.rejects(ask(),/resume failed/);
    assert.deepEqual(calls.splice(0),[['load',{agentId:'a'}],['start','a','q',[]],['load',{agentId:'a'}],['load',{agentId:'a'}]]);
    // Monocode stops waiting after 30 seconds: a slower load starts nothing, and the loaded session answers next time.
    const load=f.client.listCommands,now=performance.now;
    f.client.listCommands=async opts=>{const loaded=await load(opts),at=now.call(performance);performance.now=()=>at+21_000;return loaded;};
    loads=true;error=null;dormant({provider:'codex'});
    try{await assert.rejects(ask(),/took too long to load/);}finally{performance.now=now;f.client.listCommands=load;}
    assert.deepEqual((await ask()).result,{jobId:'j'});
    assert.deepEqual(calls.splice(0),[['load',{agentId:'a'}],['start','a','q',[]]]);
    for(const agent of [{provider:'codex',archivedAt:'2026-12-08T00:00:00Z'},{provider:'codex',labels:{'paseo.parent-agent-id':'leader'}},
      {provider:'example-hermes-storage'}]){
      dormant(agent);
      assert.equal(await offered(),false);
      await assert.rejects(ask(),/unsupported/);
    }
    assert.deepEqual(calls,[]);assert.equal(f.events.sends,0);
  }finally{f.close();}
});

test('paseo.commands advertises SDK support and returns only commands for the bound agent',async()=>{
  const f=fixture();try{
    assert.ok(!f.host.capabilities().includes('paseo.commands'));
    await assert.rejects(f.host.request('paseo.commands',{sessionId:'a'}),/not supported/);
    const calls=[];
    const command={name:'review',description:'Review changes',argumentHint:'[path]'};
    f.client.listCommands=async opts=>{calls.push(opts);return {agentId:'a',commands:[{...command,private:'hidden'},command],error:null};};
    assert.ok(f.host.capabilities().includes('paseo.commands'));
    const ask=p=>f.host.request('paseo.commands',p);
    for(const p of [null,{},{sessionId:''},{sessionId:2},{sessionId:'a',draftConfig:{}}])await assert.rejects(ask(p),/Invalid/);
    assert.deepEqual((await ask({sessionId:'a'})).result,{commands:[command]});
    assert.deepEqual(calls,[{agentId:'a'}]);
    f.client.listCommands=async()=>({agentId:'other',commands:[command]});
    await assert.rejects(ask({sessionId:'a'}),/identity/);
    f.client.listCommands=async()=>({agentId:'a',commands:[],error:'provider unavailable'});
    await assert.rejects(ask({sessionId:'a'}),/provider unavailable/);
  }finally{f.close();}
});

test('Paseo history preserves the footer metrics on their source rows and session metrics on the snapshot',async()=>{
  const f=fixture();try{
    f.host.projectTimeline=rows=>projectTimelineRows({rows,mode:'projected'});
    f.a.sessionMetrics=[{label:'Session cost',value:'$0.08',secret:true}];
    const row=(seq,item,turnMetrics)=>({seqStart:seq,seqEnd:seq,timestamp:seq*1000,item,turnMetrics});
    const entries=[
      row(1,{type:'user_message',text:'first'}),
      row(2,{type:'assistant_message',text:'done'},[{label:'Tokens',value:'51',tone:'ok',secret:true}]),
      row(3,{type:'user_message',text:'second'}),
      row(4,{type:'tool_call',name:'Read',callId:'r',status:'completed'},[{label:'Cost',value:'$0.01'}]),
      row(5,{type:'plugin',pluginId:'next-input'})
    ];
    f.client.fetchAgentTimeline=async()=>({agent:f.a,epoch:'e',entries,hasOlder:false});
    const {session}=(await f.host.history('a')).snapshot;
    assert.deepEqual(session.paseoSessionMetrics,[{label:'Session cost',value:'$0.08'}]);
    assert.deepEqual(session.blocks.map(b=>b.paseoTurnMetrics),[undefined,[{label:'Tokens',value:'51',tone:'ok'}],undefined,[{label:'Cost',value:'$0.01'}]]);
    assert.equal(session.blocks[2].durationMs,1000);
  }finally{f.close();}
});

test('a scheduled turn keeps its metrics off the prompt turn before it',async()=>{
  const f=fixture();try{
    f.host.projectTimeline=rows=>projectTimelineRows({rows,mode:'projected'});
    const row=(seq,turnId,item,turnMetrics)=>({seqStart:seq,seqEnd:seq,timestamp:seq*1000,turnId,item,turnMetrics});
    const entries=[
      row(1,'t1',{type:'user_message',text:'first'}),
      row(2,'t1',{type:'assistant_message',text:'done'},[{label:'Tokens',value:'51'}]),
      row(3,'t2',{type:'tool_call',name:'heartbeat',callId:'paseo-system:m',status:'completed'}),
      row(4,'t2',{type:'assistant_message',text:'patrolled'},[{label:'Tokens',value:'9'}]),
    ];
    f.client.fetchAgentTimeline=async()=>({agent:f.a,epoch:'e',entries,hasOlder:false});
    const {session}=(await f.host.history('a')).snapshot;
    assert.deepEqual(session.blocks.map(b=>b.paseoTurnMetrics),[undefined,[{label:'Tokens',value:'51'}],undefined,undefined]);
    // A page that opens mid-turn names that turn, so the client can check the prompt on the page before.
    const page=projectBlocks({epoch:'p'},entries.slice(3).concat(row(5,'t3',{type:'user_message',text:'next'}),
      row(6,'t3',{type:'assistant_message',text:'ok'},[{label:'Tokens',value:'5'}])));
    assert.deepEqual(page.map(b=>[b.paseoTurnMetrics?.[0].value,b.paseoMetricsTurnId]),[['9','t2'],[undefined,undefined],['5',undefined]]);
  }finally{f.close();}
});

test('remote turn completion updates metrics already stamped behind the timeline cursor',async()=>{
  const f=fixture();try{
    f.host.isRemoteHost=true;
    let metrics,tailReads=0;
    const rows=[{seqStart:1,seqEnd:1,timestamp:1000,item:{type:'user_message',text:'question'}},
      {seqStart:2,seqEnd:2,timestamp:2000,item:{type:'assistant_message',text:'answer'}}];
    f.client.fetchAgentTimeline=async(_,options)=>{
      if(options.direction==='tail')tailReads++;
      return {agent:f.a,epoch:'e',endCursor:{epoch:'e',seq:2},entries:options.direction==='after'?[]:[rows[0],{...rows[1],turnMetrics:metrics}]};
    };
    await f.host.history('a');
    metrics=[{label:'Tokens',value:'51'}];
    f.changed({type:'agent_stream',payload:{event:{type:'turn_completed',metrics}}});
    const h=await f.host.history('a');
    assert.deepEqual(h.snapshot.session.blocks[1].paseoTurnMetrics,metrics);
    assert.equal(tailReads,2);
  }finally{f.close();}
});

test('models.list probes antigravity once across models and projects, skipping unselectable models',async()=>{
  const f=fixture();
  try{
    const dir2=join(f.directory,'other');mkdirSync(dir2);
    f.client.fetchAgentHistory=async()=>({entries:[
      {...f.e,agent:{...f.a,id:'a1',cwd:f.directory},project:{...f.e.project,checkout:{cwd:f.directory}}},
      {...f.e,agent:{...f.a,id:'a2',cwd:dir2},project:{...f.e.project,checkout:{cwd:dir2}}},
    ],pageInfo:{}});
    await f.host.directory(true);
    let featureCalls=0;
    f.client.listAvailableProviders=async()=>({providers:[{provider:'antigravity',available:true}]});
    f.client.listProviderModels=async()=>({models:[
      {provider:'antigravity',id:'gemini-4-neon',label:'Neon',isDefault:true},
      {provider:'antigravity',id:'gemini-4-flash',label:'Flash'},
      {provider:'antigravity',id:'gemini-hidden',label:'Hidden',isSelectable:false},
    ]});
    f.client.listProviderFeatures=async()=>{featureCalls++;return {features:[{id:'auto_accept',type:'toggle',label:'Auto',value:false}]};};
    const first=(await f.host.request('models.list',{cwd:f.directory})).result;
    const second=(await f.host.request('models.list',{cwd:dir2})).result;
    assert.equal(featureCalls,1);
    assert.deepEqual(first.models.antigravity.map(m=>[m.id,m.hidden,m.settings.map(s=>s.id)]),[
      ['antigravity:gemini-4-neon',false,['paseo.auto_accept']],
      ['antigravity:gemini-4-flash',false,['paseo.auto_accept']],
      ['antigravity:gemini-hidden',true,[]],
    ]);
    assert.equal(second.models.antigravity.length,3);
  }finally{f.close();}
});

test('models.list probes omp once, falls back on feature error, negative-caches list only, and allows config recovery',async()=>{
  const f=fixture();
  try{
    const dir2=join(f.directory,'other-omp');mkdirSync(dir2);
    f.client.fetchAgentHistory=async()=>({entries:[
      {...f.e,agent:{...f.a,id:'o1',cwd:f.directory},project:{...f.e.project,checkout:{cwd:f.directory}}},
      {...f.e,agent:{...f.a,id:'o2',cwd:dir2},project:{...f.e.project,checkout:{cwd:dir2}}},
    ],pageInfo:{}});
    await f.host.directory(true);
    let featureCalls=0,failProbe=true;
    f.client.listAvailableProviders=async()=>({providers:[{provider:'omp',available:true}]});
    f.client.listProviderModels=async()=>({models:[
      {provider:'omp',id:'default-m',label:'Default',isDefault:true},
      {provider:'omp',id:'broken-1',label:'Broken 1'},
      {provider:'omp',id:'broken-2',label:'Broken 2'},
    ]});
    f.client.listProviderFeatures=async({cwd})=>{
      featureCalls++;
      if(failProbe&&cwd===f.directory)return {error:'OMP RPC exited with code 1'};
      return {features:[{id:'fast_mode',type:'toggle',label:'Fast',value:false}]};
    };
    const first=(await f.host.request('models.list',{cwd:f.directory})).result;
    assert.equal(featureCalls,1);
    assert.equal(first.errors.omp,undefined);
    assert.deepEqual(first.models.omp.map(m=>m.id),['omp:default-m','omp:broken-1','omp:broken-2']);
    // Same cwd within negative TTL does not re-probe during models.list.
    const second=(await f.host.request('models.list',{cwd:f.directory})).result;
    assert.equal(featureCalls,1);
    assert.equal(second.models.omp.length,3);
    // Failure in project A never blocks healthy project B.
    const other=(await f.host.request('models.list',{cwd:dir2})).result;
    assert.equal(featureCalls,2);
    assert.deepEqual(other.models.omp[0].settings.map(s=>s.id),['paseo.fast_mode']);
    // Explicit config() retries even after a prior list failure once provider recovers.
    failProbe=false;
    for(const k of [...f.host.catalogs.keys()])if(k.includes('features'))f.host.catalogs.delete(k);
    // Re-seed failure on dir1, then recover before explicit config().
    failProbe=true;
    await f.host.request('models.list',{cwd:f.directory});
    const callsAfterFail=featureCalls;
    failProbe=false;
    const cfg=await f.host.config('omp',f.directory,{model:'omp:default-m',modelSettings:{'paseo.fast_mode':'true'}});
    assert.equal(featureCalls,callsAfterFail+1);
    assert.deepEqual(cfg.featureValues,{fast_mode:true});
  }finally{f.close();}
});

test('in-flight failing models.list in project A does not break concurrent explicit config() in project B',async()=>{
  const f=fixture();
  try{
    const dir2=join(f.directory,'other-concurrent');mkdirSync(dir2);
    f.client.fetchAgentHistory=async()=>({entries:[
      {...f.e,agent:{...f.a,id:'c1',cwd:f.directory},project:{...f.e.project,checkout:{cwd:f.directory}}},
      {...f.e,agent:{...f.a,id:'c2',cwd:dir2},project:{...f.e.project,checkout:{cwd:dir2}}},
    ],pageInfo:{}});
    await f.host.directory(true);
    for(const [provider,modelId,featureId] of [['omp','default-m','fast_mode'],['antigravity','gemini-4-neon','auto_accept']]){
      f.host.catalogs.clear();
      const gate=Promise.withResolvers(),started=Promise.withResolvers();
      f.client.listAvailableProviders=async()=>({providers:[{provider,available:true}]});
      f.client.listProviderModels=async()=>({models:[{provider,id:modelId,label:modelId,isDefault:true}]});
      f.client.listProviderFeatures=async({cwd})=>{
        if(cwd===f.directory){
          started.resolve();
          await gate.promise;
          return {error:`${provider} broken in dir1`};
        }
        return {features:[{id:featureId,type:'toggle',label:featureId,value:false}]};
      };
      const listPromise=f.host.request('models.list',{cwd:f.directory});
      await started.promise;
      const cfg=await f.host.config(provider,dir2,{model:`${provider}:${modelId}`,modelSettings:{[`paseo.${featureId}`]:'true'}});
      assert.deepEqual(cfg.featureValues,{[featureId]:true});
      gate.resolve();
      const listRes=(await listPromise).result;
      assert.equal(listRes.errors[provider],undefined);
      // B's populated positive cache survives A's delayed failure.
      const cached=await f.host.features(provider,dir2,modelId);
      assert.deepEqual(cached.map(feat=>feat.id),[featureId]);
    }
  }finally{f.close();}
});

test('models.list bounds concurrency and preserves model catalog if feature budget expires',async()=>{
  const f=fixture();
  try{
    await f.host.directory(true);
    let inFlight=0,maxInFlight=0,featureCalls=0;
    f.client.listAvailableProviders=async()=>({providers:[{provider:'claude',available:true}]});
    f.client.listProviderModels=async()=>({models:Array.from({length:6},(_,i)=>({provider:'claude',id:`m-${i}`,label:`M${i}`}))});
    f.client.listProviderFeatures=async({model})=>{
      featureCalls++;inFlight++;maxInFlight=Math.max(maxInFlight,inFlight);
      await new Promise(r=>setTimeout(r,10));
      inFlight--;
      return {features:[{id:`feat_${model}`,type:'toggle',label:model,value:false}]};
    };
    const res=(await f.host.request('models.list',{cwd:'/fixture'})).result;
    assert.equal(featureCalls,6);
    assert.ok(maxInFlight<=2,`expected concurrency <= 2, got ${maxInFlight}`);
    assert.deepEqual(res.models.claude.map(m=>m.settings[0]?.id),['paseo.feat_m-0','paseo.feat_m-1','paseo.feat_m-2','paseo.feat_m-3','paseo.feat_m-4','paseo.feat_m-5']);

    // Simulate slow feature probes exceeding COLD_PROVIDER_TIMEOUT_MS using Date.now stub:
    // catalog stays intact and remaining probes are not dispatched past deadline.
    f.host.catalogs.clear();
    let slowCalls=0;
    const realNow=Date.now;
    let fakeNow=realNow();
    Date.now=()=>fakeNow;
    try{
      f.client.listProviderModels=async()=>({models:Array.from({length:6},(_,i)=>({provider:'claude',id:`slow-${i}`,label:`Slow ${i}`}))});
      f.client.listProviderFeatures=async()=>{
        slowCalls++;
        fakeNow+=5000;
        return {features:[{id:'x',type:'toggle',label:'X',value:false}]};
      };
      const timedRes=(await f.host.request('models.list',{cwd:'/fixture'})).result;
      assert.equal(timedRes.errors.claude,undefined);
      assert.equal(timedRes.models.claude.length,6);
      assert.ok(slowCalls<6,`expected remaining probes to stop after budget, got ${slowCalls}`);
    }finally{
      Date.now=realNow;
    }
  }finally{f.close();}
});

test('provider subagents surface in paseo.descendants, open read-only via paseo.providerSubagent.open, sync timeline, and paginate',async()=>{
  const f=fixture();
  try{
    const sub1={
      id:'sub-ag-1',
      parentAgentId:'a',
      provider:'antigravity',
      title:'Codebase Reviewer',
      description:'Audit structure',
      subtitle:'Read 4 files',
      status:'completed',
      createdAt:'2026-10-25T00:01:00Z',
      updatedAt:'2026-10-25T00:02:00Z',
      toolCallId:'tc-invoke-1',
      cwd:'/fixture',
    };
    const subNested={
      id:'sub-ag-2',
      parentAgentId:'a',
      parentSubagentId:'sub-ag-1',
      provider:'antigravity',
      title:'Nested Researcher',
      description:null,
      subtitle:null,
      status:'running',
      createdAt:'2026-10-25T00:01:30Z',
      updatedAt:'2026-10-25T00:02:30Z',
      toolCallId:'tc-invoke-2',
      cwd:'/fixture',
    };
    f.client.getLastServerInfoMessage=()=>({serverId:SERVER,version:'0.22.0',features:{projectedSubagentTimeline:true}});
    f.client.listProviderSubagents=async(parentId)=>{
      assert.equal(parentId,'a');
      return {parentAgentId:parentId,subagents:[sub1,subNested],error:null};
    };
    f.client.fetchProviderSubagentTimeline=async(parentId,subId,opts)=>{
      assert.equal(parentId,'a');
      if(opts.direction==='before'){
        return {
          epoch:'sub-ep-1',
          hasOlder:false,
          descriptor:sub1,
          rows:[{seq:1,seqStart:1,seqEnd:1,timestamp:'2026-10-25T00:01:05Z',item:{type:'user_message',text:'Review article'}}],
          error:null,
        };
      }
      if(subId==='sub-ag-1'){
        return {
          epoch:'sub-ep-1',
          hasOlder:true,
          descriptor:sub1,
          rows:[{seq:2,seqStart:2,seqEnd:2,timestamp:'2026-10-25T00:01:55Z',item:{type:'assistant_message',text:'Found 3 structural issues.'}}],
          error:null,
        };
      }
      return {
        epoch:'sub-ep-2',
        hasOlder:false,
        descriptor:subNested,
        rows:[{seq:1,seqStart:1,seqEnd:1,timestamp:'2026-10-25T00:02:20Z',item:{type:'tool_call',callId:'c1',name:'read_file',status:'running',metadata:{title:'Read README'}}}],
        error:null,
      };
    };
    await f.host.directory(true);

    // 1. Parent descendants tree includes nested provider subagents with summaries and toolCallId.
    const tree=(await f.host.request('paseo.descendants',{agentId:'a',serverId:SERVER})).result;
    assert.equal(tree.children.length,1);
    const first=tree.children[0];
    assert.equal(first.agentId,'paseo-subagent:a:sub-ag-1');
    assert.equal(first.providerSubagent,true);
    assert.equal(first.labeledChild,true);
    assert.equal(first.toolCallId,'tc-invoke-1');
    assert.equal(first.status,'done');
    assert.equal(first.summary,'Found 3 structural issues.');
    assert.equal(first.children.length,1);
    assert.equal(first.children[0].agentId,'paseo-subagent:a:sub-ag-2');
    assert.equal(first.children[0].status,'running');

    // 2. Querying descendants of the provider subagent populates parent/ancestors for back-navigation.
    const childTree=(await f.host.request('paseo.descendants',{agentId:'paseo-subagent:a:sub-ag-2',serverId:SERVER})).result;
    assert.equal(childTree.parent.agentId,'paseo-subagent:a:sub-ag-1');
    assert.equal(childTree.ancestors[1].agentId,'a');

    // 3. Opening via paseo.providerSubagent.open returns project + read-only summary with parent link.
    const opened=(await f.host.request('paseo.providerSubagent.open',{sessionId:'paseo-subagent:a:sub-ag-1'})).result;
    assert.equal(opened.project.id,'paseo:/fixture');
    assert.equal(opened.session.id,'paseo-subagent:a:sub-ag-1');
    assert.equal(opened.session.paseoProviderSubagent,true);
    assert.equal(opened.session.paseoSubagentParentId,'a');
    assert.equal(opened.session.readOnly,true);

    // 4. sessions.sync and sessions.historyBefore project subagent timeline without mutations.
    const synced=(await f.host.request('sessions.sync',{sessionId:'paseo-subagent:a:sub-ag-1'})).result;
    assert.equal(synced.kind,'snapshot');
    assert.equal(synced.value.session.paseoProviderSubagent,true);
    assert.equal(synced.value.session.blocks[0].text,'Found 3 structural issues.');
    assert.deepEqual(synced.value.session.historyWindow,{epoch:'sub-ep-1',before:2});

    const older=(await f.host.request('sessions.historyBefore',{sessionId:'paseo-subagent:a:sub-ag-1',epoch:'sub-ep-1',before:2,limit:40})).result;
    assert.equal(older.blocks[0].role,'user');
    assert.equal(older.blocks[0].text,'Review article');
    assert.equal(older.before,null);

    // 5. view succeeds as no-op; send/configure/archiveIfIdle refuse mutations cleanly.
    const viewed=(await f.host.request('commands.dispatch',{type:'view',sessionId:'paseo-subagent:a:sub-ag-1',commandId:'v1'})).result;
    assert.equal(viewed.sessionId,'paseo-subagent:a:sub-ag-1');
    await assert.rejects(f.host.request('commands.dispatch',{type:'send',sessionId:'paseo-subagent:a:sub-ag-1',commandId:'s1',text:'hi'}),/read-only/i);
    const arch=(await f.host.request('paseo.archiveIfIdle',{sessionId:'paseo-subagent:a:sub-ag-1',projectId:'paseo:/fixture'})).result;
    assert.equal(arch.archived,false);
  }finally{f.close();}
});
test('paseoFolder projects via sessions.list, updates on agent_status, and writes via paseo.setAgentFolders',async()=>{
  const f=fixture();
  try{
    let features={entityMetadata:true};
    const metaWrites=[];
    f.client.getLastServerInfoMessage=()=>({serverId:SERVER,version:'0.22.0',features});
    f.client.setAgentMetadata=async(agentId,patch)=>{
      if(agentId==='fail-me')throw Error('boom');
      metaWrites.push([agentId,patch]);
      return {agentId,metadata:patch};
    };
    const agents=[
      {...f.a,id:'a1',metadata:{monocodeFolder:{id:'f1',name:'机票',colorIndex:2,updatedAt:1000}}},
      {...f.a,id:'a2',metadata:{}},
    ];
    f.client.fetchAgentHistory=async()=>({entries:agents.map(agent=>({...f.e,agent})),pageInfo:{}});
    await f.host.directory(true);

    const first=(await f.host.request('sessions.list',{projectId:'paseo:/fixture',withRevision:true})).result;
    assert.deepEqual(first.values.find(v=>v.id==='a1').paseoFolder,{id:'f1',name:'机票',colorIndex:2,updatedAt:1000});
    assert.equal(first.values.find(v=>v.id==='a2').paseoFolder,null);

    // Live agent_status folder update bumps directoryGeneration and changes sessions.list revision.
    const genBefore=f.host.directoryGeneration;
    f.host.applyAgentStatus({type:'agent_status',payload:{agentId:'a2',info:{...agents[1],metadata:{monocodeFolder:{id:'f1',name:'机票',colorIndex:2,updatedAt:1500}}}}});
    assert.equal(f.host.directoryGeneration,genBefore+1);
    const second=(await f.host.request('sessions.list',{projectId:'paseo:/fixture',withRevision:true,revision:first.revision})).result;
    assert.notEqual(second.unchanged,true);
    assert.notEqual(second.structuralRevision,first.structuralRevision);
    assert.deepEqual(second.values.find(v=>v.id==='a2').paseoFolder,{id:'f1',name:'机票',colorIndex:2,updatedAt:1500});

    // paseo.setAgentFolders writes metadata, updates cached entry immediately, skips provider subagents, and isolates failures.
    const writeRes=(await f.host.request('paseo.setAgentFolders',{updates:[
      {agentId:'a1',folder:null},
      {agentId:'a2',folder:{id:'f2',name:'文档',customColor:'#ff6600',updatedAt:2000}},
      {agentId:'paseo-subagent:a1:sub-1',folder:{id:'f2',name:'文档',updatedAt:2000}},
      {agentId:'fail-me',folder:{id:'f2',name:'文档',updatedAt:2000}},
    ]})).result;
    assert.equal(writeRes.supported,true);
    assert.equal(writeRes.updated,2);
    assert.equal(writeRes.failed,1);
    assert.deepEqual(writeRes.succeeded.sort(),['a1','a2']);
    assert.deepEqual(metaWrites,[
      ['a1',{monocodeFolder:null}],
      ['a2',{monocodeFolder:{id:'f2',name:'文档',customColor:'#ff6600',updatedAt:2000}}],
    ]);
    const third=(await f.host.request('sessions.list',{projectId:'paseo:/fixture'})).result;
    assert.equal(third.find(v=>v.id==='a1').paseoFolder,null);
    assert.deepEqual(third.find(v=>v.id==='a2').paseoFolder,{id:'f2',name:'文档',customColor:'#ff6600',updatedAt:2000});

    // Unsupported daemon degrades cleanly without throwing.
    features={entityMetadata:false};
    const unsupported=(await f.host.request('paseo.setAgentFolders',{updates:[{agentId:'a1',folder:null}]})).result;
    assert.deepEqual(unsupported,{supported:false,updated:0,failed:0,succeeded:[]});
  }finally{f.close();}
});

test('remote PaseoHost merges symlinked checkouts and linked worktrees sharing daemon checkout root while preserving winner projectId and agent cwds',async()=>{
  const rf=remoteFixture('srv-demo-b');
  try{
    const linkCwd='/workspace/demo/code/demo-project';
    const realCwd='/workspace/demo/real/demo-project';
    const wtCwd='/workspace/demo/worktrees/demo-project/feat-1';
    const otherCwd='/tmp/demo-work/demo-project';
    const mk=(id,cwd,ws,updatedAt,extraCheckout={})=>({
      agent:{...rf.a,id,cwd,workspaceId:ws,updatedAt},
      project:{
        projectKey:'remote:example.test/demo/demo-project',
        projectName:'demo-project',
        workspaceName:`WS ${id}`,
        checkout:{cwd,isGit:true,currentBranch:'master',worktreeRoot:realCwd,isPaseoOwnedWorktree:false,mainRepoRoot:null,...extraCheckout},
      },
    });
    rf.client.fetchAgentHistory=async()=>({
      entries:[
        mk('a-link-1',linkCwd,'w-1','2026-12-23T01:00:00Z'),
        mk('a-link-2',linkCwd,'w-2','2026-12-23T02:00:00Z'),
        mk('a-real-mobile',realCwd,'w-3','2026-12-23T03:00:00Z'),
        mk('a-wt',wtCwd,'w-4','2026-12-23T04:00:00Z',{worktreeRoot:wtCwd,isPaseoOwnedWorktree:true,mainRepoRoot:realCwd}),
        mk('a-other-clone',otherCwd,'w-5','2026-12-23T05:00:00Z',{worktreeRoot:otherCwd,mainRepoRoot:null}),
      ],
      pageInfo:{nextCursor:null},
    });
    await rf.host.directory(true);

    const listed=rf.host.projectList(false);
    assert.deepEqual(listed.map(p=>p.id).sort(),[`paseo:${linkCwd}`,`paseo:${otherCwd}`].sort());
    const sessions=(await rf.host.request('sessions.list',{projectId:`paseo:${linkCwd}`})).result;
    assert.deepEqual(sessions.map(s=>s.id).sort(),['a-link-1','a-link-2','a-real-mobile','a-wt']);
    // Execution cwds remain per-agent, never rewritten to winner's symlink path.
    assert.equal(sessions.find(s=>s.id==='a-real-mobile').cwd,realCwd);
    assert.equal(sessions.find(s=>s.id==='a-wt').cwd,wtCwd);
    // Independent clone in /tmp stays separate.
    const otherSessions=(await rf.host.request('sessions.list',{projectId:`paseo:${otherCwd}`})).result;
    assert.deepEqual(otherSessions.map(s=>s.id),['a-other-clone']);
    const live=mk('a-live',otherCwd,'w-6','2026-12-23T06:00:00Z',{worktreeRoot:otherCwd});
    rf.host.applyAgentUpdate({type:'agent_update',payload:{kind:'upsert',...live}});
    const updated=(await rf.host.request('sessions.list',{projectId:`paseo:${otherCwd}`})).result;
    assert.deepEqual(updated.map(s=>s.id).sort(),['a-live','a-other-clone']);
  }finally{rf.close();}
});

test('observeAgents subscribes on connect and applies real-time agent_update upserts and removals without waiting for remote TTL',async()=>{
  const rf=remoteFixture('srv-live-updates');
  rf.host.recentDays=7;
  try{
    let updateHandler=null,released=false,observeCalls=0;
    rf.client.observeAgents=opts=>{
      observeCalls++;
      assert.deepEqual(opts,{filter:{includeArchived:false}});
      return {
        ready:Promise.resolve(),
        subscribe:({update})=>{updateHandler=update;return ()=>{};},
        release:async()=>{released=true;},
      };
    };
    const nowIso=new Date().toISOString();
    const parent={...rf.a,id:'parent-1',workspaceId:'w-shared',title:'Parent',createdAt:nowIso,updatedAt:nowIso};
    const project={projectKey:'remote:demo/ai_scope',projectName:'ai_scope',workspaceName:'Q1',checkout:{cwd:'/remote/ai_scope',isGit:true,currentBranch:'main'}};
    rf.client.fetchAgentHistory=async()=>({entries:[{agent:parent,project}],pageInfo:{nextCursor:null}});
    rf.host.connected=false;
    rf.host.connected=true;
    assert.equal(observeCalls,1);
    assert.equal(typeof updateHandler,'function');
    await rf.host.directory(true);

    let historyCalls=0;
    rf.client.fetchAgentHistory=async()=>{historyCalls++;return {entries:[{agent:parent,project}],pageInfo:{nextCursor:null}};};

    const child1={...parent,id:'child-1',title:'Child 1',status:'running',labels:{'paseo.parent-agent-id':'parent-1','paseo.parent-server-id':'srv-live-updates'}};
    const child2={...parent,id:'child-2',title:'Child 2',status:'idle',requiresAttention:true,labels:{'paseo.parent-agent-id':'parent-1','paseo.parent-server-id':'srv-live-updates'}};
    updateHandler({type:'agent_update',payload:{kind:'upsert',agent:child1,project}});
    updateHandler({type:'agent_update',payload:{kind:'upsert',agent:child2,project}});

    const listed=(await rf.host.request('sessions.list',{projectId:'paseo:/remote/ai_scope'})).result;
    assert.equal(historyCalls,0,'agent_update upsert inserts new children without forcing a full rescan');
    assert.deepEqual(listed.map(s=>s.id).sort(),['child-1','child-2','parent-1']);
    assert.equal(listed.find(s=>s.id==='child-1').paseoParentAgentId,'parent-1');
    assert.equal(listed.find(s=>s.id==='child-2').paseoParentAgentId,'parent-1');
    assert.equal(listed.find(s=>s.id==='parent-1').paseoWorkspaceAnchor,true);

    // Removal immediately prunes windowed remote entries.
    updateHandler({type:'agent_update',payload:{kind:'remove',agentId:'child-2'}});
    const afterRemove=(await rf.host.request('sessions.list',{projectId:'paseo:/remote/ai_scope'})).result;
    assert.deepEqual(afterRemove.map(s=>s.id).sort(),['child-1','parent-1']);

    rf.host.connected=false;
    assert.equal(released,true);
  }finally{rf.close();}
});

test('viewing an attention chat or receiving an agent_update during an in-flight remote directory refresh preserves both the snapshot and new children',async()=>{
  const rf=remoteFixture('srv-inflight');
  rf.host.recentDays=7;
  try{
    const nowIso=new Date().toISOString();
    const project={projectKey:'remote:demo/ai_scope',projectName:'ai_scope',workspaceName:'Q1',checkout:{cwd:'/remote/ai_scope',isGit:true,currentBranch:'main'}};
    const parent={...rf.a,id:'parent-1',workspaceId:'w-shared',title:'Parent',requiresAttention:true,updatedAt:nowIso,createdAt:nowIso};
    rf.client.fetchAgentHistory=async()=>({entries:[{agent:parent,project}],pageInfo:{nextCursor:null}});
    rf.client.fetchAgent=async id=>({agent:parent,project});
    await rf.host.directory(true);

    let release,entered;const gate=new Promise(r=>{release=r;}),started=new Promise(r=>{entered=r;});
    rf.client.fetchAgentHistory=async()=>{entered();await gate;return {entries:[{agent:parent,project}],pageInfo:{nextCursor:null}};};
    const inflight=rf.host.directory(true);
    await started;

    // Clicking a finished chat (`view`) and receiving a live child upsert while `directory(true)` is in flight
    // must NOT discard the snapshot or lose the new child.
    await rf.host.command({type:'view',commandId:'view-1',sessionId:'parent-1'});
    const child={...parent,id:'child-new',title:'Child New',requiresAttention:false,labels:{'paseo.parent-agent-id':'parent-1','paseo.parent-server-id':'srv-inflight'}};
    rf.host.applyAgentUpdate({type:'agent_update',payload:{kind:'upsert',agent:child,project}});

    release();
    await inflight;
    assert.ok(rf.host.directoryAt>0,'in-flight directory snapshot must commit instead of being discarded');
    assert.equal(rf.host.entries.has('child-new'),true,'new child from agent_update survives directory commit');
    assert.equal(rf.host.entries.get('parent-1').paseoBucket,'done','viewed episode remains marked done');
    assert.equal(rf.host.entries.get('child-new').paseoParentAgentId,'parent-1');
  }finally{rf.close();}
});
