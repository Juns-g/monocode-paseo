export class PaseoBackgroundWork {
  constructor(host,onChange){
    this.host=host;
    this.onChange=onChange;
    this.byAgent=new Map();
    this.listing=new Map();
    this.sequence=0;
    this.observation=null;
  }
  features(){return this.host.client.getLastServerInfoMessage()?.features;}
  items(agentId){
    if(this.features()?.agentBackgroundWork===true)return this.byAgent.get(agentId)?.items;
  }
  normalize(items){
    const supportsStop=this.features()?.agentBackgroundWorkStop===true;
    return items.map(({id,kind,description,command,startedAt,canStop,stopToken})=>{
      const stoppable=supportsStop&&canStop===true&&Boolean(stopToken);
      return {id,kind,description:description??null,command:command??null,startedAt,
        canStop:stoppable,stopToken:stoppable?stopToken:null};
    });
  }
  replace(agentId,items,sequence){
    const previous=this.byAgent.get(agentId);
    if(previous&&previous.sequence>sequence)return previous.items;
    const changed=JSON.stringify(previous?.items)!==JSON.stringify(items);
    const latest=changed?items:previous.items;
    this.byAgent.set(agentId,{items:latest,sequence});
    if(changed)this.onChange(agentId);
    return latest;
  }
  observe(){
    const {client}=this.host;
    if(this.features()?.agentBackgroundWork!==true||typeof client.observeAgentBackgroundWork!=='function')return;
    const observation=client.observeAgentBackgroundWork();
    this.observation=observation;
    observation.subscribe({
      snapshot:()=>{},
      update:message=>{
        if(this.observation!==observation||message.type!=='agent.background_work.update')return;
        const {agentId,items}=message.payload;
        this.replace(agentId,this.normalize(items),++this.sequence);
      },
    });
    void this.resync(observation);
  }
  async resync(observation){
    for(const sessionId of [...this.host.histories.keys()]){
      if(this.observation!==observation)return;
      await this.list({sessionId}).catch(()=>{});
    }
  }
  async list({sessionId}){
    this.host.identity();
    if(this.features()?.agentBackgroundWork!==true)throw Error('Update the host to see background work.');
    const listing=this.listing;
    if(!listing.has(sessionId)){
      const request=this.fetch(sessionId).finally(()=>listing.delete(sessionId));
      listing.set(sessionId,request);
    }
    return listing.get(sessionId);
  }
  async fetch(sessionId){
    const cache=this.byAgent,sequence=++this.sequence;
    const {agent}=await this.host.target(sessionId);
    const items=this.normalize(await this.host.client.listAgentBackgroundWork(agent.id));
    this.host.identity();
    // Keep a newer push or list that arrived while the list RPC was in flight.
    return {items:this.byAgent===cache?this.replace(agent.id,items,sequence):items};
  }
  async stop({sessionId,id,stopToken}){
    this.host.identity();
    if(this.features()?.agentBackgroundWorkStop!==true)throw Error('Update the host to stop background work.');
    if(typeof id!=='string'||!id.trim()||typeof stopToken!=='string'||!stopToken.trim())throw Error('Invalid background work ID or stop token');
    const {agent}=await this.host.target(sessionId);
    await this.host.client.stopAgentBackgroundWork(agent.id,{id,canStop:true,stopToken});
    this.host.identity();
    return {ok:true};
  }
  close(){
    const observation=this.observation;
    this.observation=null;
    this.byAgent=new Map();
    this.listing=new Map();
    observation?.release().catch(()=>{});
  }
}
