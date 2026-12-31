import init,{start} from './app.js';
const $=s=>document.querySelector(s);
const msg=$('#msg'), form=$('form'), home=$('#home'), feed=$('main'), rows=$('article');
const status=$('#status'), drafts=['',''];
const app=$('#app'),menu=$('#options');
let thread=false;
const fail=()=>status.textContent='Не удалось запустить GPUI. Проверьте поддержку WebGPU или WebGL2.';
const timeout=setTimeout(fail,20000);
window.ready=host=>queueMicrotask(()=>{
 clearTimeout(timeout);status.hidden=true;
 const params=new URLSearchParams(location.search);
 const live=params.has('horizon');
 let history=[],sending=false,client;
 msg.disabled=live;
 if(live){
  $('#add').remove();
  status.hidden=false;status.textContent='Подключение…';
 }
 const offsets=[null,null];
 const surface=$('body>canvas');
 surface.setAttribute('aria-hidden','true');
 // The GPUI canvas is decorative; only the browser composer accepts text.
 for(const mirror of document.querySelectorAll('body > textarea'))mirror.inert=true;
 msg.addEventListener('keydown',e=>{
  if(e.isComposing && e.key==='Enter')e.preventDefault();
 });
 const reduce=matchMedia('(prefers-reduced-motion: reduce)');
 let frame, blinkTimer, left=0, top=0, visible=false, dx=0, dy=0, open=1, readingRow=null, relaxTimer;
 function still(){return reduce.matches}
 function draw(){host.place(left,top,dx,dy,open,visible)}
 let gazeFrame=0, targetX=0, targetY=0, lastTick=0, followingMouse=false;
 function aim(x,y){
  targetX=x;targetY=y;
  if(!gazeFrame){lastTick=performance.now();gazeFrame=requestAnimationFrame(glide)}
 }
 function glide(now){
  const step=1-Math.exp(-Math.max(0,now-lastTick)/75);
  lastTick=now;
  dx+=(targetX-dx)*step;dy+=(targetY-dy)*step;
  if(Math.hypot(targetX-dx,targetY-dy)<0.025){
   dx=targetX;dy=targetY;gazeFrame=0;
  }else gazeFrame=requestAnimationFrame(glide);
  draw();
 }
 function blink(){
  clearTimeout(blinkTimer);
  if(!visible || still() || document.hidden){open=1;return}
  open=open===1?0:1;
  draw();
  blinkTimer=setTimeout(blink,open?2200+Math.random()*3700:130);
 }
 function motion(){
  clearTimeout(blinkTimer);
  cancelAnimationFrame(gazeFrame);gazeFrame=0;followingMouse=false;
  dx=dy=0;open=1;draw();
  if(!still() && visible && !document.hidden)blinkTimer=setTimeout(blink,1400);
 }
 reduce.onchange=motion;
 document.addEventListener('visibilitychange',motion);
 // Textareas expose a selection offset but not the caret rectangle.
 const mirror=document.createElement('div');
 mirror.setAttribute('aria-hidden','true');
 mirror.style.cssText='position:fixed;left:0;top:0;visibility:hidden;white-space:pre-wrap;overflow-wrap:break-word;pointer-events:none';
 document.body.append(mirror);
 const typing=()=>document.activeElement===msg && msg.value.length>0;
 function watchCaret(){
  const css=getComputedStyle(msg);
  mirror.style.font=css.font;
  mirror.style.lineHeight=css.lineHeight;
  mirror.style.padding=css.padding;
  mirror.style.width=msg.clientWidth+'px';
  const offset=msg.selectionDirection==='backward'?msg.selectionStart:msg.selectionEnd;
  const marker=document.createElement('span');
  marker.textContent=msg.value.slice(offset)||'\u200b';
  mirror.replaceChildren(msg.value.slice(0,offset),marker);
  const caret=marker.getClientRects()[0];
  const box=msg.getBoundingClientRect();
  const x=box.left+caret.left-msg.scrollLeft-left-21;
  const y=box.top+caret.top+caret.height/2-msg.scrollTop-top-25;
  const distance=Math.max(65,Math.hypot(x,y));
  aim(4*x/distance,3*y/distance);
  mirror.replaceChildren();
 }
 for(const event of ['focus','input','selectionchange'])msg.addEventListener(event,()=>{
  followingMouse=false;position();
 });
 msg.addEventListener('scroll',position);
 msg.addEventListener('blur',position);
 document.addEventListener('pointermove',e=>{
  if(!visible || still() || e.pointerType==='touch' || (!typing() && readingRow===rows.lastElementChild))return;
  followingMouse=true;
  const x=e.clientX-left-21,y=e.clientY-top-25;
  const d=Math.max(100,Math.hypot(x,y));
  aim(4*x/d,3*y/d);
 });
 function position(){
  cancelAnimationFrame(frame);
  frame=requestAnimationFrame(()=>{
   const last=rows.lastElementChild;
   if(!last || last.classList.contains('me')){
    visible=false;surface.style.clipPath='circle(0)';motion();return;
   }
   const rect=last.getBoundingClientRect();
   left=rect.left;top=rect.bottom+11; // 16px gap minus the 5px canvas inset
   const bounds=feed.getBoundingClientRect();
   const wasVisible=visible;
   visible=top>=bounds.top && top+48<=bounds.bottom;
   surface.style.setProperty('--origin',`${left+21}px ${top+25}px`);
   surface.style.clipPath=visible?`inset(${top+5}px ${innerWidth-left-43}px ${innerHeight-top-46}px ${left}px round 23px 20px 18px 19px / 25px 23px 17px 16px)`:'circle(0)';
   if(visible!==wasVisible)motion();
   if(visible && !still() && typing()){
    if(!followingMouse)watchCaret();
   }
   else if(visible && !still() && readingRow===last){
    const range=document.createRange();
    const node=last.firstChild;
    const word=/\S+(?=\s*$)/.exec(node.data);
    if(word){
     range.setStart(node,word.index);
     range.setEnd(node,word.index+word[0].length);
     const box=Array.from(range.getClientRects()).at(-1);
     if(box){
      const x=(box.left+box.width/2-left-21)/last.clientWidth;
      aim(Math.max(-1,Math.min(4,6*x-0.8)),-3+Math.max(0,x));
     }
    }
   }
   draw();
  });
 }
 // Each feed has independent message IDs, but both reference one demo task.
 const events=[new Map([[1,'Backup']]),new Map([[1,'Backup']])];
 const labels={Backup:'В работе',Waiting:'Требуется решение',Installing:'В работе',Done:'Завершено',Cancelled:'Отменено'};
 function taskEvent(event){
  const follow=atBottom(), before=host.count(thread);
  const counts=[host.count(false),host.count(true)];
  if(!host.event(event))return;
  const phase=host.phase();
  for(const [index,count] of counts.entries()){
   if(host.count(Boolean(index))>count)events[index].set(count,phase);
  }
  for(let id=before;id<host.count(thread);id++)add(id);
  refreshTask();
  if(follow)feed.scrollTop=feed.scrollHeight;
  position();
  if(phase==='Installing')setTimeout(()=>taskEvent('finish'),3500);
 }
 function refreshTask(){
  rows.querySelectorAll('.decision,.phase').forEach(el=>el.remove());
  const phase=host.phase();
  const latest=Array.from(rows.querySelectorAll('.task')).at(-1);
  const state=document.createElement('span');
  state.className='phase';state.textContent=labels[phase];
  (latest.querySelector('.branch') || latest).append(state);
  if(phase==='Waiting' || (thread && ['Backup','Installing'].includes(phase))){
   const actions=document.createElement('span');actions.className='decision';
   function action(label,event){
    const button=document.createElement('button');button.textContent=label;
    button.onclick=()=>taskEvent(event);actions.append(button);
   }
   if(phase==='Waiting')action('Продолжить','approve');
   action(phase==='Waiting'?'Отменить':'Остановить задачу','cancel');
   latest.append(actions);
  }
 }
 function add(id){
  const user=host.user(thread,id);
  const row=document.createElement(user?'div':'p');
  row.className=user?'me':'assistant';
  row.setAttribute('role','group');
  row.setAttribute('aria-label',user?'Вы':'Кодрик');
  const text=host.text(thread,id);
  const event=events[+thread].get(id);
  if(event)row.classList.add('task');
  if(!thread && event==='Done'){
   const title=document.createElement('b');
   const split=text.indexOf('.')+1;
   title.textContent=text.slice(0,split);
   row.append(title,text.slice(split));
  }else row.textContent=text;
  if(!thread && event){
   const link=$('#link').content.firstElementChild.cloneNode(true);
   link.onclick=go;
   row.append(link);
  }
  rows.append(row);
 }
 function show(){
  const time=document.createElement('time');
  time.textContent='Сегодня, 21:12';
  rows.replaceChildren(time);
  for(let i=0;i<host.count(thread);i++)add(i);
  refreshTask();
  feed.setAttribute('aria-label',thread?'Настройка ESP32':'Диалог');
  feed.scrollTop=offsets[+thread]??feed.scrollHeight;
  position();
 }
 feed.onscroll=position;
 new ResizeObserver(position).observe(rows);
 new ResizeObserver(position).observe(feed);
 if(!live){show();setTimeout(()=>taskEvent('backup'),5500)}
 function atBottom(){return feed.scrollHeight-feed.clientHeight-feed.scrollTop<30}
 function fit(){
  const follow=atBottom();
  const vv=window.visualViewport;
  app.style.setProperty('--keyboard',`${vv?Math.max(0,innerHeight-vv.height-vv.offsetTop):0}px`);
  msg.style.height='auto';msg.style.height=`${msg.scrollHeight}px`;
  if(follow)feed.scrollTop=feed.scrollHeight;
  $('#send').disabled=msg.disabled||sending||!msg.value.trim();
  position();
 }
 msg.oninput=fit;window.addEventListener('resize',fit);window.visualViewport?.addEventListener('resize',fit);fit();
 const title=home.innerHTML;
 const more=$('#more'),notice=$('#notice');
 more.disabled=false;
 home.onclick=()=>thread?go():more.click();
 document.onkeydown=e=>{
  if(e.key==='Escape' && thread && !menu.matches(':popover-open') && !e.isComposing)go();
 };
 let noticeTimer;
 function lastReply(){return live?history.findLast(m=>!m.user)?.text:host.text(thread,host.count(thread)-1)}
 menu.onbeforetoggle=e=>{
  if(e.newState!=='open')return;
  notice.textContent='';
  $('#copy').disabled=!lastReply();
  $('#save span').textContent=thread?'Сохранить ветку':'Сохранить диалог';
 };
 $('#copy').onclick=async()=>{
  menu.hidePopover();
  try{
   await navigator.clipboard.writeText(lastReply());
   notice.textContent='Ответ скопирован';
  }catch{notice.textContent='Не удалось скопировать ответ'}
  clearTimeout(noticeTimer);
  noticeTimer=setTimeout(()=>notice.textContent='',2200);
 };
 $('#save').onclick=()=>{
  menu.hidePopover();
  const lines=live?history.map(m=>`${m.user?'Вы':'Кодрик'}: ${m.text}`):Array.from({length:host.count(thread)},(_,i)=>
   `${host.user(thread,i)?'Вы':'Кодрик'}: ${host.text(thread,i)}`);
  const link=document.createElement('a');
  link.href=URL.createObjectURL(new Blob([lines.join('\n\n')],{type:'text/plain;charset=utf-8'}));
  link.download=thread?'Настройка ESP32.txt':'Диалог с Кодриком.txt';
  link.click();
  setTimeout(()=>URL.revokeObjectURL(link.href),1000);
 };
 if(!live)$('#add').onclick=()=>$('#file').click();
 $('#file').onchange=e=>{if(e.target.files.length){msg.value+=e.target.files[0].name;fit();msg.focus()}};
 function go(){
  offsets[+thread]=atBottom()?null:feed.scrollTop;
  drafts[+thread]=msg.value;thread=!thread;msg.value=drafts[+thread];
  home.innerHTML=thread?'‹ &nbsp; Настройка ESP32':title;
  msg.placeholder=thread?'Ответить в ветке':'Написать Кодрику';
  menu.hidePopover();notice.textContent='';fit();show();
 };
 msg.onkeydown=e=>{if(e.key==='Enter'&&!e.isComposing&&e.keyCode!==229&&!e.shiftKey&&!matchMedia('(pointer:coarse)').matches){e.preventDefault();form.requestSubmit()}};
 if(live){
  const connection=document.createElement('div');connection.setAttribute('role','status');
  connection.style.cssText='text-align:center;color:var(--soft);font-size:14px';
  form.before(connection);
  const stop=document.createElement('button');
  stop.type='button';stop.textContent='Остановить ответ';
  stop.style.cssText='display:inline-flex;width:auto;margin-left:8px;font-size:inherit';
  function update(state){
   const follow=atBottom();
   history=state.messages;
   rows.setAttribute('aria-busy',String(state.running));
   history.forEach(({user,text},i)=>{
    let row=rows.children[i];
    if(!row||row.classList.contains('me')!==user){
     const next=document.createElement(user?'div':'p');
     if(user)next.className='me';
     if(row)row.replaceWith(next);else rows.append(next);
     row=next;
    }
    if(row.textContent!==text){
     if(row.firstChild&&text.startsWith(row.textContent))row.firstChild.appendData(text.slice(row.textContent.length));
     else row.textContent=text;
    }
   });
   while(rows.children.length>history.length)rows.lastChild.remove();
   readingRow=state.running&&rows.lastChild?.matches('p')?rows.lastChild:null;
   status.hidden=true;
   connection.textContent=state.error||(state.running?'Кодрик отвечает…':state.connected?'':'Подключение…');
   if(state.stopTarget){
    stop.onclick=()=>client.stop(state.stopTarget);
    connection.append(stop);
   }
   msg.disabled=!state.connected;
   more.disabled=!history.length;
   if(follow)feed.scrollTop=feed.scrollHeight;
   fit();
  }
  import('./transport.js').then(({connect})=>{
   if(params.get('horizon')!=='1')throw new Error();
   client=connect(params.get('id'),update);
   window.addEventListener('pagehide',()=>client.close());
   window.addEventListener('pageshow',e=>{if(e.persisted)location.reload()});
  }).catch(()=>{status.textContent='Не удалось открыть сессию. Проверьте ссылку.'});
  form.onsubmit=async e=>{
   e.preventDefault();
   const text=msg.value;
   if(!client||msg.disabled||sending||!text.trim())return;
   sending=true;fit();
   try{if(await client.send(text)&&msg.value===text)msg.value=''}
   finally{sending=false;fit()}
  };
  return;
 }
 form.onsubmit=async e=>{
  e.preventDefault();if(!msg.value.trim())return;
  const source=thread,id=host.send(source,msg.value);add(id-1);add(id);feed.scrollTop=feed.scrollHeight;msg.value='';fit();msg.focus();
  const sample=source?'Это локальное превью ветки ESP32. Решение об обновлении принимается только кнопками под вопросом.':'Это локальное превью. Я показываю, как появляется ответ и как меняется направление взгляда при переносе строки.';
  for(const word of sample.match(/\S+\s*/g)){
   await new Promise(resolve=>setTimeout(resolve,150));host.append(source,id,word);
   if(thread!==source)continue;
   const follow=atBottom();

   const row=rows.children[id+1];
   if(row.firstChild)row.firstChild.appendData(word);
   else row.textContent=host.text(source,id);
   if(row===rows.lastElementChild){
    readingRow=row;
    clearTimeout(relaxTimer);
    relaxTimer=setTimeout(()=>{
     readingRow=null;
     if(row===rows.lastElementChild && visible && !still() && !typing())aim(0,0);
    },400);
   }
   if(follow)feed.scrollTop=feed.scrollHeight;
   position();
  }
 };
});
try{
 const wasm=await fetch(new URL('./app_bg.wasm',import.meta.url));
 if(!wasm.ok)throw Error('WASM load failed');
 const module_or_path=wasm.headers.get('X-Horizon-Gzip')==='1'
  ? new Response(wasm.body.pipeThrough(new DecompressionStream('gzip')),{headers:{'Content-Type':'application/wasm'}})
  : wasm;
 await init({module_or_path});start();
}catch(error){clearTimeout(timeout);fail();console.error(error)}
