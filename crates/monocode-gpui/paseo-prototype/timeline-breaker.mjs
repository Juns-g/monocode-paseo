import {readFileSync,renameSync,writeFileSync} from 'node:fs';
import {join} from 'node:path';

export const TIMELINE_BREAKER_THRESHOLD=2;
export const TIMELINE_BREAKER_WINDOW_MS=2*60*1000;

const UNSENT_PATTERN=/Transport not connected|Connection lost before message could be sent/i;
const TIMEOUT_PATTERN=/timed out|timeout/i;
const DISCONNECT_PATTERN=/Transport closed|Connection lost|Host channel closed|ECONNRESET|socket hang up|connection closed|DAEMON_UNREACHABLE/i;
// Raised by the SDK client or its transport while it closes; the daemon never answered.
const CLIENT_GONE_PATTERN=/WebSocket not open|WebSocket closed while draining|Daemon client (?:closed|is disposed)|Host route failed|Logical output queue exceeded/i;

function recordKey(agentId,scope='tail'){
  return scope==='tail'?agentId:`${agentId}\0${scope}`;
}

function keyAgentId(key){
  const sep=key.indexOf('\0');
  return sep===-1?key:key.slice(0,sep);
}

export function isTimelineDisconnectError(error,connected=true){
  if(!error)return false;
  if(error.code==='DAEMON_REQUEST_TIMEOUT'||error.name==='DaemonRpcError')return false;
  const message=String(error.message??error);
  if(UNSENT_PATTERN.test(message)||TIMEOUT_PATTERN.test(message))return false;
  if(error.code==='DAEMON_CONNECTION_LOST'||error.code==='DAEMON_UNREACHABLE')return true;
  if(DISCONNECT_PATTERN.test(message))return true;
  return !connected;
}

/** True when the request reached the daemon and it answered with an error (agent or session gone, provider failure),
 *  as opposed to a disconnect, an unsent request, a closing client or a timeout. */
export function isTimelineAnsweredError(error,connected=true){
  if(!error||!connected)return false;
  if(error.name==='DaemonConnectionError'||error.code==='host_offline'||String(error.code??'').startsWith('DAEMON_'))return false;
  const message=String(error.message??error);
  return !(UNSENT_PATTERN.test(message)||TIMEOUT_PATTERN.test(message)||DISCONNECT_PATTERN.test(message)
    ||CLIENT_GONE_PATTERN.test(message));
}

export class TimelineBreaker {
  constructor(directory,options={}){
    this.path=directory?join(directory,'paseo-timeline-breaker.json'):null;
    this.threshold=options.threshold??TIMELINE_BREAKER_THRESHOLD;
    this.windowMs=options.windowMs??TIMELINE_BREAKER_WINDOW_MS;
    this.now=options.now??(()=>Date.now());
    this.records=new Map();
    if(this.path){
      try{
        const raw=JSON.parse(readFileSync(this.path,'utf8'));
        if(Array.isArray(raw)){
          for(const entry of raw){
            if(!Array.isArray(entry)||entry.length!==2)continue;
            const [key,rec]=entry;
            if(typeof key!=='string'||!rec||typeof rec!=='object')continue;
            if(!Number.isFinite(rec.count)||rec.count<1||!Number.isFinite(rec.firstAt))continue;
            this.records.set(key,{
              count:Math.trunc(rec.count),
              firstAt:rec.firstAt,
              updatedAt:typeof rec.updatedAt==='string'?rec.updatedAt:null,
              trippedAt:Number.isFinite(rec.trippedAt)?rec.trippedAt:null,
              reason:typeof rec.reason==='string'?rec.reason:'Transport closed',
              lastEpoch:null,
            });
          }
        }
      }catch{}
    }
  }
  save(){
    if(!this.path)return;
    try{
      const temp=this.path+'.tmp';
      const serialized=[...this.records.entries()].map(([k,v])=>[k,{
        count:v.count,firstAt:v.firstAt,updatedAt:v.updatedAt,trippedAt:v.trippedAt,reason:v.reason,
      }]);
      writeFileSync(temp,JSON.stringify(serialized),{mode:0o600});
      renameSync(temp,this.path);
    }catch{}
  }
  readKey(key,updatedAt=null){
    const rec=this.records.get(key);
    if(!rec)return null;
    if(updatedAt!=null&&rec.updatedAt!=null&&rec.updatedAt!==updatedAt){
      this.records.delete(key);
      this.save();
      return null;
    }
    if(rec.trippedAt==null){
      if(this.now()-rec.firstAt>this.windowMs){
        this.records.delete(key);
        this.save();
      }
      return null;
    }
    return rec;
  }
  state(agentId,updatedAt=null,scope='tail'){
    const tail=this.readKey(recordKey(agentId,'tail'),updatedAt);
    if(tail)return tail;
    if(scope!=='tail')return this.readKey(recordKey(agentId,scope),updatedAt);
    return null;
  }
  isTripped(agentId,updatedAt=null,scope='tail'){
    return this.state(agentId,updatedAt,scope)!==null;
  }
  recordDisconnect(agentId,updatedAt=null,error=null,options={}){
    const scope=options.scope??'tail';
    const epoch=options.epoch??null;
    const key=recordKey(agentId,scope);
    const now=this.now();
    const prev=this.records.get(key);
    if(prev&&epoch!=null&&prev.lastEpoch===epoch)return prev;
    const sameEpisode=prev
      &&(updatedAt==null||prev.updatedAt==null||prev.updatedAt===updatedAt)
      &&(prev.trippedAt!=null||now-prev.firstAt<=this.windowMs);
    const count=sameEpisode?prev.count+1:1;
    const firstAt=sameEpisode?prev.firstAt:now;
    const trippedAt=count>=this.threshold?(sameEpisode&&prev.trippedAt!=null?prev.trippedAt:now):null;
    const reason=String(error?.message??error??'Transport closed').slice(0,200);
    const next={count,firstAt,updatedAt:updatedAt??(sameEpisode?prev.updatedAt:null),trippedAt,reason,lastEpoch:epoch};
    this.records.set(key,next);
    this.save();
    return next;
  }
  recordSuccess(agentId,scope='tail'){
    this.clear(agentId,scope);
    if(scope==='tail')this.clear(agentId,'summary');
  }
  clear(agentId,scope=null){
    let changed=false;
    if(scope!=null){
      changed=this.records.delete(recordKey(agentId,scope));
    }else{
      for(const key of [...this.records.keys()]){
        if(keyAgentId(key)===agentId){this.records.delete(key);changed=true;}
      }
    }
    if(changed)this.save();
  }
  prune(liveAgentIds){
    let changed=false;
    for(const key of [...this.records.keys()]){
      if(!liveAgentIds.has(keyAgentId(key))){this.records.delete(key);changed=true;}
    }
    if(changed)this.save();
  }
  noticeText(record){
    return `已暂停自动加载该会话历史：连续 ${record.count} 次读取 timeline 时触发 Paseo Daemon 异常断连（${record.reason}），疑似单条历史消息过大导致 Daemon 崩溃。为避免循环断连影响其他会话，已熔断自动拉取；请在 Paseo 中处理，或发送新消息重试。`;
  }
}
