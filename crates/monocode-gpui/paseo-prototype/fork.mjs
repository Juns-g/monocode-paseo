export async function buildPaseoForkContext(host,{sessionId,boundaryMessageId,boundaryCursor}){
  host.identity();
  const features=host.client.getLastServerInfoMessage()?.features;
  if(features?.agentForkContext!==true)throw Error('Update the host to fork a conversation.');
  const {agent}=await host.target(sessionId);
  if(agent.archivedAt)throw Error('Archived Paseo conversations cannot be forked');
  const supportsCursor=features?.agentForkContextCursor!==false;
  let options={};
  if(supportsCursor){
    options={
      ...(boundaryMessageId?{boundaryMessageId}:{}),
      ...(boundaryCursor?{boundaryCursor}:{}),
    };
  }else if(boundaryMessageId){
    options={boundaryMessageId};
  }else if(boundaryCursor){
    throw Error('Update the host to fork from an earlier turn.');
  }
  const payload=await host.client.buildAgentForkContext(agent.id,options);
  host.identity();
  const {attachment,itemCount}=payload;
  if(!attachment)throw Error('Paseo returned no fork context');
  return {title:attachment.title??null,text:attachment.text,itemCount,
    boundaryMessageId:payload.boundaryMessageId??null,boundaryCursor:payload.boundaryCursor??null};
}
