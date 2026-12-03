import {test} from 'node:test';
import assert from 'node:assert/strict';
import {normalizeUsageReports,fetchPaseoUsage,formatReportError,ALLOWED_USAGE_SOURCES,PaseoUsageTracker} from './usage.mjs';

const T0=Date.parse('2026-05-01T00:00:00Z');
const win=(extra={})=>({id:'five_hour',label:'Session',shortLabel:'5h',summary:true,usedPct:28,resetsAt:'2026-05-01T03:00:00Z',durationSeconds:18000,...extra});
const entry=(sourceId,id,extra={})=>({id,sourceId,sourceLabel:sourceId[0].toUpperCase()+sourceId.slice(1),account:{},fetchedAt:'2026-05-01T00:00:00Z',
  report:{status:'available',windows:[win()]},...extra});

test('only codex and antigravity survive, ordered codex first then by id',()=>{
  const out=normalizeUsageReports([entry('grok','g'),entry('antigravity','b'),entry('claude','c'),entry('codex','z'),entry('opencode','o'),entry('codex','a'),entry('devin','d'),{id:'x',sourceId:'pi'},null],T0);
  assert.deepEqual(ALLOWED_USAGE_SOURCES,['codex','antigravity']);
  assert.deepEqual(out.sources.map(s=>s.id),['a','z','b']);
  assert.equal(out.fetchedAt,T0);
});
test('percent derivation, null buckets and timestamp normalization',()=>{
  const [s]=normalizeUsageReports([entry('codex','c',{account:{label:'work'},report:{status:'available',planLabel:'pro',observedAt:'2026-05-01T00:30:00Z',windows:[
    win(),win({id:'wk',usedPct:undefined,remainingPct:90,runsOutAt:'2026-05-01T02:00:00Z'}),win({id:'off',usedPct:null,remainingPct:null,resetsAt:null}),win({id:'over',usedPct:140})],
    balances:[{id:'credits',label:'Credits',remaining:12.5,unit:'credits'}]}})]).sources;
  assert.equal(s.accountLabel,'work');assert.equal(s.planLabel,'pro');assert.equal(s.retained,false);assert.equal(s.error,null);
  assert.equal(s.observedAt,T0+30*60_000);assert.equal(s.fetchedAt,T0);
  const [a,b,c,d]=s.windows;
  assert.equal(a.remainingPct,72);assert.equal(a.resetsAt,T0+3*3600_000);assert.equal(a.runsOutAt,null);assert.equal(a.summary,true);
  assert.equal(b.usedPct,10);assert.equal(b.runsOutAt,T0+2*3600_000);
  assert.equal(c.usedPct,null);assert.equal(c.remainingPct,null);assert.equal(c.resetsAt,null);
  assert.equal(d.remainingPct,0);
  assert.deepEqual(s.balances[0],{id:'credits',label:'Credits',used:null,remaining:12.5,limit:null,unit:'credits',resetsAt:null,tone:null});
});
test('lastSuccessful keeps the last-known windows with a retained flag and typed error',()=>{
  const last={fetchedAt:'2026-04-30T23:00:00Z',report:{status:'available',planLabel:'plus',windows:[win({usedPct:50})]}};
  const cases=[
    [{status:'unavailable',problem:{kind:'expired',expiresAt:'2026-05-01T00:00:00Z'}},'Sign-in expired'],
    [{status:'unavailable',problem:{kind:'rejected',status:401}},'Request rejected (HTTP 401)'],
    [{status:'unavailable',problem:{kind:'no_quota',detail:'No plan'}},'No plan'],
    [{status:'error',error:'boom'},'boom'],
  ];
  for(const [report,error] of cases){
    const [s]=normalizeUsageReports([entry('antigravity','a',{report,lastSuccessful:last})]).sources;
    assert.equal(s.retained,true);assert.equal(s.status,report.status);assert.equal(s.error,error);
    assert.equal(s.planLabel,'plus');assert.equal(s.windows[0].remainingPct,50);assert.equal(s.observedAt,Date.parse(last.fetchedAt));
  }
  const [bare]=normalizeUsageReports([entry('codex','c',{report:{status:'error',error:'x'}})]).sources;
  assert.equal(bare.retained,false);assert.deepEqual(bare.windows,[]);assert.equal(bare.error,'x');assert.equal(bare.observedAt,null);
  assert.equal(formatReportError({status:'available'}),null);
});
test('fetchPaseoUsage forwards forceRefresh and filters streamed plus final reports',async()=>{
  const calls=[];
  const client={async listUsageReports(options,onReport){calls.push(options);onReport(entry('grok','g'));onReport(entry('codex','c'));return {requestId:'r',reports:[entry('antigravity','a'),entry('grok','g')]};}};
  const a=await fetchPaseoUsage(client,{});
  const b=await fetchPaseoUsage(client,{forceRefresh:true});
  assert.deepEqual(calls,[{forceRefresh:false},{forceRefresh:true}]);
  assert.deepEqual(a.sources.map(s=>s.sourceId),['codex','antigravity']);assert.equal(b.sources.length,2);
  assert.deepEqual((await fetchPaseoUsage(client,{forceRefresh:'yes'}).then(()=>calls.at(-1))),{forceRefresh:false});
});
test('a slow source times out into the already streamed reports; nothing streamed rejects',async()=>{
  const slow={listUsageReports:(o,onReport)=>{onReport(entry('codex','c'));return new Promise(()=>{});}};
  const out=await fetchPaseoUsage(slow,{},30);
  assert.deepEqual(out.sources.map(s=>s.id),['c']);
  const dead={listUsageReports:()=>new Promise(()=>{})};
  await assert.rejects(fetchPaseoUsage(dead,{},30),/timed out/);
});
test('unsupported hosts and daemon errors surface cleanly',async()=>{
  const client={listUsageReports:async()=>{throw Error('Update the host to see usage.');}};
  await assert.rejects(fetchPaseoUsage(client,{}),/Update the host/);
  const sync={listUsageReports(){throw Error('sync throw');}};
  await assert.rejects(fetchPaseoUsage(sync,{}),/sync throw/);
});
test('PaseoUsageTracker subscribes to status.usage_report_changed and serves pushed updates from cache',async()=>{
  let handler=null,released=0,listCalls=0;
  const client={
    getLastServerInfoMessage:()=>({features:{usageReportUpdates:true}}),
    observeEvents(events){
      assert.deepEqual(events,['status.usage_report_changed']);
      return {subscribe(s){handler=s.update;},release(){released++;}};
    },
    async listUsageReports(){
      listCalls++;
      return {requestId:'r',reports:[entry('codex','c',{report:{status:'available',observedAt:'2026-05-01T00:00:00Z',windows:[win({usedPct:20})]}})]};
    },
  };
  const tracker=new PaseoUsageTracker();
  const first=await tracker.get(client,{},T0);
  assert.equal(first.live,true);assert.equal(listCalls,1);assert.equal(first.sources[0].windows[0].usedPct,20);
  // Live push from daemon updates cached report without extra listUsageReports RPC.
  handler({type:'status',payload:{status:'usage_report_changed',report:entry('codex','c',{report:{status:'available',observedAt:'2026-05-01T00:05:00Z',windows:[win({usedPct:35})]}})}});
  // Stale push is ignored.
  handler({type:'status',payload:{status:'usage_report_changed',report:entry('codex','c',{report:{status:'available',observedAt:'2026-05-01T00:01:00Z',windows:[win({usedPct:99})]}})}});
  const second=await tracker.get(client,{},T0+30_000);
  assert.equal(listCalls,1);assert.equal(second.live,true);assert.equal(second.sources[0].windows[0].usedPct,35);
  // Explicit forceRefresh bypasses cache but never rolls the newer pushed report back to the older fetch.
  const forced=await tracker.get(client,{forceRefresh:true},T0+35_000);
  assert.equal(listCalls,2);assert.equal(forced.sources[0].windows[0].usedPct,35);
  tracker.close();assert.equal(released,1);
});

test('in-flight pushes survive a complete snapshot, while omitted older sources expire',async()=>{
  const tracker=new PaseoUsageTracker();
  const started=Promise.withResolvers(),pending=Promise.withResolvers();
  const codex=entry('codex','c');
  const client={
    getLastServerInfoMessage:()=>({features:{usageReportUpdates:true}}),
    observeEvents:()=>({subscribe(){}}),
    listUsageReports:async()=>({reports:[entry('antigravity','gone')]}),
  };
  await tracker.get(client,{},T0);
  client.listUsageReports=()=>{started.resolve();return pending.promise;};
  const result=tracker.get(client,{forceRefresh:true},T0+1);
  await started.promise;
  tracker.applyPushed(entry('antigravity','new'));
  tracker.applyPushed({...codex,account:{label:'just pushed'}});
  pending.resolve({reports:[codex]});
  const {sources}=await result;
  assert.deepEqual(sources.map(s=>[s.id,s.accountLabel]),[['c','just pushed'],['new',null]]);
  assert.deepEqual((await tracker.get(client,{},T0+2)).sources,sources);

  tracker.timeoutMs=10;
  client.listUsageReports=(_,stream)=>{stream(codex);return new Promise(()=>{});};
  assert.deepEqual((await tracker.get(client,{forceRefresh:true})).sources.map(s=>s.id),['c','new']);
  client.listUsageReports=async()=>({reports:[codex]});
  assert.deepEqual((await tracker.get(client,{forceRefresh:true})).sources.map(s=>s.id),['c']);
});

test('a slower earlier fetch cannot roll back the newer usage snapshot',async()=>{
  const first=Promise.withResolvers(),second=Promise.withResolvers();
  const responses=[first,second];
  const client={
    getLastServerInfoMessage:()=>({features:{usageReportUpdates:true}}),
    observeEvents:()=>({subscribe(){}}),
    listUsageReports:()=>responses.shift().promise,
  };
  const tracker=new PaseoUsageTracker();
  const older=tracker.get(client,{},T0);
  const newer=tracker.get(client,{forceRefresh:true},T0+1);
  second.resolve({reports:[entry('antigravity','new')]});
  const latest=await newer;
  assert.deepEqual(latest.sources.map(s=>s.id),['new']);
  first.resolve({reports:[entry('codex','old')]});
  assert.deepEqual(await older,latest);
  assert.deepEqual((await tracker.get(client,{},T0+2)).sources,latest.sources);
});

test('forceRefresh never rolls back a live report pushed during the fetch to an older observedAt',async()=>{
  const tracker=new PaseoUsageTracker();
  const report=(at,usedPct)=>entry('codex','c',{report:{status:'available',observedAt:at,windows:[win({usedPct})]}});
  const pending=Promise.withResolvers(),started=Promise.withResolvers();
  const client={
    getLastServerInfoMessage:()=>({features:{usageReportUpdates:true}}),
    observeEvents:()=>({subscribe(){}}),
    listUsageReports:()=>{started.resolve();return pending.promise;},
  };
  const result=tracker.get(client,{forceRefresh:true},T0+1);
  await started.promise;
  tracker.applyPushed(report('2026-05-01T00:05:00Z',35));
  pending.resolve({reports:[report('2026-05-01T00:00:00Z',20)]});
  assert.equal((await result).sources[0].windows[0].usedPct,35);
});

test('forceRefresh never rolls back a newer live pushed report to an older fetch',async()=>{
  const tracker=new PaseoUsageTracker();
  const report=(at,usedPct)=>entry('codex','c',{report:{status:'available',observedAt:at,windows:[win({usedPct})]}});
  const client={
    getLastServerInfoMessage:()=>({features:{usageReportUpdates:true}}),
    observeEvents:()=>({subscribe(){}}),
    listUsageReports:async()=>({reports:[report('2026-05-01T00:00:00Z',20)]}),
  };
  await tracker.get(client,{},T0);
  tracker.applyPushed(report('2026-05-01T00:05:00Z',35));
  assert.equal((await tracker.get(client,{forceRefresh:true},T0+1)).sources[0].windows[0].usedPct,35);
});
