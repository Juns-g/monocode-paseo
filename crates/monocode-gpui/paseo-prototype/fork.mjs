export async function buildPaseoForkContext(host,{sessionId,boundaryMessageId,boundaryCursor}){
  host.identity();
  if(host.client.getLastServerInfoMessage()?.features?.agentForkContext!==true)throw Error('Update the host to fork a conversation.');
  const {agent}=await host.target(sessionId);
  if(agent.archivedAt)throw Error('Archived Paseo conversations cannot be forked');
  const payload=await host.client.buildAgentForkContext(agent.id,{
    ...(boundaryMessageId?{boundaryMessageId}:{}),
    ...(boundaryCursor?{boundaryCursor}:{}),
  });
  host.identity();
  const {attachment,itemCount}=payload;
  if(!attachment)throw Error('Paseo returned no fork context');
  return {title:attachment.title??null,text:attachment.text,itemCount,
    boundaryMessageId:payload.boundaryMessageId??null,boundaryCursor:payload.boundaryCursor??null};
}
