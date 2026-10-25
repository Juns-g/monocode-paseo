import {homedir} from 'node:os';
import {join,dirname} from 'node:path';
import {readFileSync} from 'node:fs';
import {fileURLToPath} from 'node:url';
import {randomUUID} from 'node:crypto';
import {DaemonClient} from '/Users/juns/code/paseo-fork/packages/client/src/daemon-client.ts';
import {createWebSocketTransportFactory} from '/Users/juns/code/paseo-fork/packages/client/src/daemon-client-websocket-transport.ts';
import {CLIENT_CAPS} from '/Users/juns/code/paseo-fork/packages/protocol/src/client-capabilities.ts';
import {DEFAULT_CLIENT_CAPABILITIES} from '/Users/juns/code/paseo-fork/packages/client/src/connection/index.ts';
import WebSocket from '/Users/juns/code/paseo-fork/node_modules/ws/wrapper.mjs';
import {readLocalCredentialForTarget} from '/Users/juns/code/paseo-fork/packages/server/src/server/local-credential.ts';

const endpoint='127.0.0.1:6973';
export function createClient() {
return new DaemonClient({url:'ws://127.0.0.1:6973/ws',
  transportFactory:createWebSocketTransportFactory((url,options)=>new WebSocket(url,options?.protocols,{headers:options?.headers})),
  clientId:`monocode-paseo-prototype-${randomUUID()}`,clientType:'cli',appVersion:'0.1.0',
  localCredential:()=>{
    const home=process.env.PASEO_HOME||readFileSync(join(dirname(fileURLToPath(import.meta.url)),'paseo-home.txt'),'utf8').trim()||join(homedir(),'.paseo');
    // Same verified local port, including Desktop's wildcard listener. Never sent remotely.
    return readLocalCredentialForTarget(home,endpoint)||readLocalCredentialForTarget(home,'0.0.0.0:6973')||undefined;
  },
  reconnect:{enabled:true,baseDelayMs:500,maxDelayMs:5000},connectTimeoutMs:10000,
  capabilities:{...Object.fromEntries(Object.keys(DEFAULT_CLIENT_CAPABILITIES).map(key=>[key,false])),[CLIENT_CAPS.ownedSubscriptions]:true,[CLIENT_CAPS.allProviders]:true,[CLIENT_CAPS.explicitEventSubscriptions]:true,[CLIENT_CAPS.selectiveAgentTimeline]:true,[CLIENT_CAPS.reasoningMergeEnum]:true,[CLIENT_CAPS.timelineNotifications]:true,[CLIENT_CAPS.timelineReplacementInvalidation]:true},
  logger:{debug(){},info(){},warn(){},error(){},trace(){},child(){return this;}},
});
}
