// Paseo attachments use the Host chunk-upload protocol (host/attachments.ts).
// Keep the references bound to their messages for transcript rendering.
import {isUtf8} from 'node:buffer';
import {closeSync,existsSync,mkdirSync,openSync,readFileSync,readSync,renameSync,statSync,writeFileSync,writeSync} from 'node:fs';
import {join} from 'node:path';

export const MAX_ATTACHMENT_BYTES=20*1024*1024;
const MAX_TEXT_ATTACHMENT_BYTES=2*1024*1024;
export const MAX_ATTACHMENTS_PER_SEND=20;
export const MAX_CHUNK_BYTES=512*1024;
const UUID_RE=/^[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
export const ALLOWED_IMAGE_MIMES=new Set(['image/png','image/jpeg','image/webp','image/gif']);
const plain=v=>v!==null&&typeof v==='object'&&!Array.isArray(v);
const PNG_MAGIC=Buffer.from([0x89,0x50,0x4e,0x47,0x0d,0x0a,0x1a,0x0a]);
function matchesImageMagic(bytes,mimeType) {
  if(mimeType==='image/png')return bytes.length>=8&&bytes.subarray(0,8).equals(PNG_MAGIC);
  if(mimeType==='image/jpeg')return bytes.length>=3&&bytes[0]===0xff&&bytes[1]===0xd8&&bytes[2]===0xff;
  if(mimeType==='image/gif')return bytes.length>=6&&(bytes.subarray(0,6).toString('ascii')==='GIF87a'||bytes.subarray(0,6).toString('ascii')==='GIF89a');
  if(mimeType==='image/webp')return bytes.length>=12&&bytes.subarray(0,4).toString('ascii')==='RIFF'&&bytes.subarray(8,12).toString('ascii')==='WEBP';
  return false;
}

export class AttachmentStore {
  constructor(directory) {
    this.dir=join(directory,'paseo-attachments');
    this.indexPath=join(directory,'paseo-attachments-index.json');
    this.index={};
    try{
      const value=JSON.parse(readFileSync(this.indexPath,'utf8'));
      if(plain(value))this.index=value;
    }catch(e){if(e.code!=='ENOENT'&&!(e instanceof SyntaxError))throw e;}
  }
  pathFor(id) {
    if(typeof id!=='string'||!UUID_RE.test(id))throw Error('Invalid attachment ID');
    return join(this.dir,id);
  }
  upload(input) {
    if(!plain(input))throw Error('Invalid attachment chunk');
    const path=this.pathFor(input.id),{offset,size,data:encoded}=input;
    if(!Number.isSafeInteger(offset)||offset<0||!Number.isSafeInteger(size)||size<0||size>MAX_ATTACHMENT_BYTES
      ||typeof encoded!=='string'||encoded.length>Math.ceil(MAX_CHUNK_BYTES/3)*4
      ||(encoded.length>0&&(!/^[A-Za-z0-9+/]*={0,2}$/.test(encoded)||encoded.length%4)))throw Error('Invalid attachment chunk');
    const bytes=Buffer.from(encoded,'base64');
    if(bytes.length>MAX_CHUNK_BYTES||offset+bytes.length>size)throw Error('Invalid attachment chunk size');
    mkdirSync(this.dir,{recursive:true,mode:0o700});
    const fd=openSync(path,offset===0?'a+':'r+',0o600);
    try{
      const length=statSync(path).size;
      if(length===offset)writeSync(fd,bytes,0,bytes.length,offset);
      else if(length>=offset+bytes.length){
        const existing=Buffer.alloc(bytes.length);
        readSync(fd,existing,0,existing.length,offset);
        if(!existing.equals(bytes))throw Error('Attachment retry does not match uploaded bytes');
      }else throw Error('Attachment chunks are out of order');
      return {offset:offset+bytes.length};
    }finally{closeSync(fd);}
  }
  prepareSend(value) {
    if(value==null)value=[];
    if(!Array.isArray(value)||value.length>MAX_ATTACHMENTS_PER_SEND)throw Error('Invalid attachments');
    const refs=[],images=[],textAttachments=[];let total=0;
    for(const entry of value){
      if(!plain(entry)||typeof entry.id!=='string'||!UUID_RE.test(entry.id)||typeof entry.name!=='string'||!entry.name.trim()||entry.name.length>255
        ||!Number.isSafeInteger(entry.size)||entry.size<1||entry.size>MAX_ATTACHMENT_BYTES)throw Error('Invalid attachment');
      const isText=entry.kind==='text';
      if(!(isText?entry.mimeType==='text/plain':entry.kind==='image'&&ALLOWED_IMAGE_MIMES.has(entry.mimeType)))
        throw Error('此适配层仅支持图片（PNG、JPEG、WebP、GIF）与纯文本附件；其他文件请在 Paseo 发送。');
      if(isText&&entry.size>MAX_TEXT_ATTACHMENT_BYTES)throw Error('单个文本附件不能超过 2 MB。');
      total+=entry.size;
      if(total>MAX_ATTACHMENT_BYTES)throw Error('附件总大小超过 20 MB 限制。');
      const path=this.pathFor(entry.id);
      let actual=-1;try{actual=statSync(path).size;}catch(e){if(e.code!=='ENOENT')throw e;}
      if(actual!==entry.size)throw Error(`Attachment ${entry.name} is incomplete`);
      const data=readFileSync(path);
      const {id,name,mimeType,kind,size}=entry;
      const context=isText&&entry.contextKind==='chat_history'?{contextKind:'chat_history'}:{};
      if(isText){
        if(!isUtf8(data))throw Error('文本附件必须使用有效的 UTF-8 编码。');
        textAttachments.push({type:'text',mimeType,title:name,text:data.toString('utf8'),...context});
      }else{
        if(!matchesImageMagic(data,mimeType))throw Error('图片文件内容与声明的格式不匹配，无法发送。');
        images.push({data:data.toString('base64'),mimeType});
      }
      refs.push({id,name,mimeType,kind,size,...context});
    }
    return {refs,images,textAttachments};
  }
  // Streams validated image refs sequentially via Paseo 0.18+'s chunked file.upload.request
  // and tags each returned uploaded_file attachment with role="image" for native vision blocks.
  async uploadToPaseo(client,refs) {
    if(!refs?.length)return [];
    const uploaded=[];
    for(const ref of refs){
      const bytes=readFileSync(this.pathFor(ref.id));
      const res=await client.uploadFile({fileName:ref.name,mimeType:ref.mimeType,bytes});
      if(res?.error||!res?.file||res.file.type!=='uploaded_file'){
        throw Error(res?.error||`Failed to upload image attachment ${ref.name}`);
      }
      uploaded.push({...res.file,role:'image'});
    }
    return uploaded;
  }
  bindToMessage(sessionId,messageId,refs) {
    if(!refs?.length)return;
    const messages=this.index[sessionId]??={};
    delete messages[messageId];messages[messageId]=refs; // keep persistent history mapping across >200 messages
    mkdirSync(join(this.indexPath,'..'),{recursive:true});
    const temp=`${this.indexPath}.tmp`;
    writeFileSync(temp,JSON.stringify(this.index),{mode:0o600});renameSync(temp,this.indexPath);
  }
  forMessage(sessionId,messageId) {
    return this.index[sessionId]?.[messageId]??null;
  }
  // Serves only images bound to the requested session; client paths are never used.
  read(input) {
    if(!plain(input))throw Error('Image attachment not found');
    const attachment=Object.values(this.index[String(input.sessionId??'')]??{}).flat().find(file=>file.id===input.id&&file.kind==='image');
    if(!attachment)throw Error('Image attachment not found');
    const {offset}=input;
    if(!Number.isSafeInteger(offset)||offset<0||offset>attachment.size)throw Error('Invalid attachment offset');
    const path=this.pathFor(attachment.id);
    if(!existsSync(path)||statSync(path).size!==attachment.size)throw Error('Attachment is incomplete');
    // Non-final chunks are divisible by three so the client can join base64 pieces.
    const bytes=Buffer.alloc(Math.min(3*Math.floor(MAX_CHUNK_BYTES/3),attachment.size-offset));
    const fd=openSync(path,'r');
    try{
      const read=readSync(fd,bytes,0,bytes.length,offset);
      return {data:bytes.subarray(0,read).toString('base64'),offset:offset+read,size:attachment.size};
    }finally{closeSync(fd);}
  }
}
