import {language,setLanguage,t as tr} from './i18n.js'
const hosted=document.documentElement.hasAttribute('data-horizon');
const $=s=>document.querySelector(s);
const msg=$('#msg'), form=$('form'), home=$('#home'), feed=$('main'), rows=$('article');
const status=$('#status'), drafts=['',''];
const app=$('#app'),menu=$('#options');
let thread=false;
const fail=()=>status.textContent=hosted?tr('Не удалось открыть Горизонт. Обновите страницу.'):'Не удалось запустить GPUI. Проверьте поддержку WebGPU или WebGL2.';
const timeout=setTimeout(fail,20000);
window.ready=host=>queueMicrotask(()=>{
 clearTimeout(timeout);status.hidden=true;
 const params=new URLSearchParams(location.search);
 const live=hosted||params.has('horizon');
 const unified=hosted||params.get('horizon')==='unified';
 let history=[],sending=false,client;
 msg.disabled=live;
 if(live){
  $('#add').remove();
  status.hidden=false;status.textContent=tr('Подключение…');
 }
 const offsets=[null,null];
 const surface=$('body>canvas');
 surface.setAttribute('aria-hidden','true');
 // The GPUI canvas is decorative; only the browser composer accepts text.
 for(const mirror of document.querySelectorAll('body > textarea'))mirror.inert=true;
 surface.inert=true;
 if(hosted)form.append(surface);
 if(host.hit){host.hit.hidden=true;form.append(host.hit)}
 // Avoid Safari's focus zoom without resetting a manually enlarged page.
 if(hosted && /iPhone/.test(navigator.userAgent)){
  const viewport=$('meta[name=viewport]');
  msg.addEventListener('focus',()=>{
   if(window.visualViewport?.scale!==1)return;
   const original=viewport.content;
   viewport.content=original+',maximum-scale=1';
   msg.addEventListener('blur',()=>{viewport.content=original},{once:true});
  });
 }
 // Some IMEs commit before the final Enter keydown (WebKit keyCode 229).
 let composing=false;
 document.addEventListener('compositionstart',()=>composing=true,true);
 document.addEventListener('compositionend',()=>composing=false,true);
 document.addEventListener('keydown',e=>{
  if((composing || e.isComposing || e.keyCode===229) && ['Enter','Escape'].includes(e.key)){
   e.stopPropagation();
   if(e.key==='Enter' && e.target===msg)e.preventDefault();
  }
 },true);
 form.addEventListener('submit',e=>{
  if(composing){e.preventDefault();e.stopImmediatePropagation()}
 },true);
 const reduce=matchMedia('(prefers-reduced-motion: reduce)');
 const activity=$('#activity');
 let waitingForUserRow=false, thinkingTimer;
 function ponder(){
  if(!active() || !rows.classList.contains('pending'))return;
  aim(1.7+Math.sin(performance.now()/690)*1.5,-2.2+Math.cos(performance.now()/450)*.8);
  thinkingTimer=setTimeout(ponder,100);
 }
 const states={working:'Кодрик отвечает…',idle:'',question:'Кодрик ждёт ответа',error:'Ошибка ответа',done:'Ответ готов'};
 let phase='idle', emotion='neutral', frame, blinkTimer, sleepTimer, finishTimer;
 let left=0, top=0, visible=false, dx=0, dy=0, open=1, asleep=false;
 let gazeFrame=0, targetX=0, targetY=0, lastTick=0, followingMouse=false;
 const active=()=>visible && !document.hidden && !reduce.matches;
 let hoveredPhrase=null;
 function hoverPhrase(event){
  if(event.pointerType!=='mouse')return;
  const target=event.type==='pointerout'?event.relatedTarget:event.target;
  const phrase=target?.closest?.('[data-emotion]')??null;
  if(phrase===hoveredPhrase)return;
  hoveredPhrase=phrase;
  draw();
 }
 rows.addEventListener('pointerover',hoverPhrase);
 rows.addEventListener('pointerout',hoverPhrase);
 function draw(){
  if(!visible || document.hidden)return;
  const replay=hoveredPhrase?.isConnected && (phase==='idle' || phase==='done');
  const mood=replay?hoveredPhrase.dataset.emotion:
    unified && phase==='done'?emotion:phase==='working' && emotion!=='neutral'?emotion:phase;
  host.place(left,top,dx,dy,open,true,active() && mood==='happy',
    !active()?'static':asleep?'sleep':mood);
 }
 function aim(x,y){
  if(!active() || asleep)return;
  targetX=x;targetY=y;
  if(!gazeFrame && (dx!==x || dy!==y)){lastTick=performance.now();gazeFrame=requestAnimationFrame(glide)}
 }
 function glide(now){
  gazeFrame=0;
  if(!active())return;
  const elapsed=Math.max(0,now-lastTick);
  const step=1-Math.exp(-elapsed/75);
  lastTick=now;
  dx+=(targetX-dx)*step;dy+=(targetY-dy)*step;
  if(Math.hypot(targetX-dx,targetY-dy)<0.025){dx=targetX;dy=targetY}
  else gazeFrame=requestAnimationFrame(glide);
  draw();
 }
 function blink(){
  if(!active() || asleep)return;
  open=1-open;draw();
  blinkTimer=setTimeout(blink,open?2200+Math.random()*3700:130);
 }
 let glanceTimer,looking=false;
 function stopGlance(){
  clearTimeout(glanceTimer);
  if(looking){looking=false;aim(0,0)}
 }
 function lookAround(){
  if(!active() || asleep || phase!=='idle')return;
  const side=Math.random()<.5?-1:1;
  followingMouse=false;looking=true;
  aim(side*3.5,-.5);
  glanceTimer=setTimeout(()=>{
   aim(-side*3.5,0);
   glanceTimer=setTimeout(stopGlance,550);
  },550);
 }
 function wake(){
  clearTimeout(sleepTimer);stopGlance();
  if(!active())return;
  if(asleep){asleep=false;motion();position();return}
  if(hosted && phase==='idle')glanceTimer=setTimeout(lookAround,30000+Math.random()*70000);
  if(phase!=='working')sleepTimer=setTimeout(()=>{
   asleep=true;motion();
  },hosted?120000:45000);
 }
 function motion(){
  clearTimeout(blinkTimer);clearTimeout(sleepTimer);stopGlance();
  cancelAnimationFrame(gazeFrame);gazeFrame=0;followingMouse=false;
  const animate=active() && !asleep;
  surface.classList.toggle('awake',hosted?active():animate);
  if(hosted){
   surface.classList.toggle('sleeping',active() && asleep);
   if(!visible)host.pause?.();
   for(const a of surface.getAnimations())if(a.animationName==='breathe')a.updatePlaybackRate(asleep ? .8 : 1);
  }
  if(!hosted || !active())dx=dy=0;
  open=active() && asleep?0:1;
  draw();
  if(hosted && active() && asleep){
   targetX=0;targetY=1;lastTick=performance.now();gazeFrame=requestAnimationFrame(glide);
  }
  if(animate){blinkTimer=setTimeout(blink,1400);wake()}
 }
 function setPhase(next){
  if(!Object.hasOwn(states,next))return;
  if(next!=='working')waitingForUserRow=false;
  if(next!=='working' && next!=='done')emotion='neutral';
  const pending=next==='working' && (waitingForUserRow || !rows.lastElementChild?.matches('.assistant:not([data-thinking])'));
  if(unified && rows.classList.contains('pending')!==pending){
   const follow=atBottom();rows.classList.toggle('pending',pending);
   if(follow)feed.scrollTop=feed.scrollHeight;
  }
  if(phase!==next){
   clearTimeout(finishTimer);phase=next;followingMouse=false;
   activity.textContent=tr(states[next]);
   if(next==='done')finishTimer=setTimeout(()=>setPhase('idle'),unified?2000:850);
   wake();
  }
  position();
 }
 window.addEventListener('horizon-emotion',e=>{
  emotion=e.detail;
  draw();
 });
 window.addEventListener('horizon-state',e=>{
  // An idle poll must not shorten the completion expression.
  if(phase!=='done' || e.detail!=='idle')setPhase(e.detail);
 });
 reduce.onchange=()=>{asleep=false;motion();position()};
 document.addEventListener('visibilitychange',()=>{
  if(document.hidden){visible=false;surface.style.clipPath='circle(0)';motion()}
  else position();
 });
 for(const event of ['keydown','input','scroll'])document.addEventListener(event,wake,true);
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
 for(const event of ['pointermove','pointerdown'])document.addEventListener(event,e=>{
  wake();
  if(!active())return;
  const x=e.clientX-left-21.5,y=e.clientY-top-25;
  const distance=Math.hypot(x,y);
  const near=hosted && e.pointerType==='mouse'?Math.max(0,Math.min(1,(150-distance)/130)):0;
  if(phase==='working')return;
  const d=Math.max(100-78*near,distance);
  followingMouse=true;
  aim(4*x/d,3*y/d);
 });
 host.hit?.addEventListener('pointerleave',e=>{if(e.pointerType!=='mouse'){followingMouse=false;position()}});
 document.documentElement.addEventListener('pointerleave',()=>{followingMouse=false;position()});
 function position(){
  cancelAnimationFrame(frame);
  frame=requestAnimationFrame(()=>{
   const last=rows.lastElementChild;
   const pending=phase==='working' && (waitingForUserRow || !last?.matches('.assistant:not([data-thinking])'));
   const anchor=unified?rows.querySelector('.speaker'):pending?rows:last;
   const bounds=feed.getBoundingClientRect();
   const rect=anchor?.getBoundingClientRect();
   const wasVisible=visible;
   if(rect){
    left=unified?form.getBoundingClientRect().left+8:rect.left;
    top=unified?form.getBoundingClientRect().top-75:pending?rect.bottom-69:rect.bottom+11;
   }
   visible=!!rect && !document.hidden && !anchor.matches('.me') && top>=bounds.top && top+48<=(unified?form.getBoundingClientRect().top:bounds.bottom);
   if(hosted){
    surface.hidden=!visible;
    if(host.hit)host.hit.hidden=!visible;
    if(visible){
     const middle=top+surface.offsetHeight/2-bounds.top;
     feed.style.setProperty('--fade-start',middle+'px');
     feed.style.setProperty('--fade-end',(middle+surface.offsetHeight/2)+'px');
    }else{
     feed.style.removeProperty('--fade-start');
     feed.style.removeProperty('--fade-end');
    }
    surface.style.clipPath='none';
   }else{
    surface.style.setProperty('--origin',`${left+21}px ${top+25}px`);
    surface.style.clipPath=visible?`inset(${top+5}px ${innerWidth-left-43}px ${innerHeight-top-46}px ${left}px round 23px 20px 18px 19px / 25px 23px 17px 16px)`:'circle(0)';
   }
   if(unified){
    const thinking=pending && visible;
    surface.classList.toggle('thinking',thinking);
    clearTimeout(thinkingTimer);
   }
   if(visible!==wasVisible)motion();
   if(!visible)return;
   if(active() && !asleep){
    if(unified && pending)ponder();
    else if(phase==='working')aim(2.8,-2.1);
    else if(!followingMouse && !looking){if(typing())watchCaret();else aim(0,0)}
   }
   draw();
  });
 }
 // Each feed has independent message IDs, but both reference one demo task.
 const events=[new Map([[1,'Backup']]),new Map([[1,'Backup']])];
 const labels={Backup:tr('В работе'),Waiting:'Требуется решение',Installing:tr('В работе'),Done:'Завершено',Cancelled:'Отменено'};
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
  if(host.count(thread)>before)setPhase(({Waiting:'question',Installing:'working',Done:'done'})[phase]||'idle');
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
  row.setAttribute('aria-label',user?tr('Вы'):tr('Кодрик'));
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
  feed.setAttribute('aria-label',thread?'Настройка ESP32':tr('Диалог'));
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
  // Pinch zoom changes the visual viewport, not the keyboard or layout.
  if(!vv || vv.scale===1){
   document.documentElement.style.setProperty('--usable',`${vv?.height??innerHeight}px`);
   document.documentElement.style.setProperty('--pan',`${vv?.offsetTop??0}px`);
   if(hosted)form.classList.toggle('keyboard-open',!!vv && innerHeight-vv.height>100);
  }
  msg.style.height='auto';msg.style.height=`${msg.scrollHeight}px`;
  if(follow)feed.scrollTop=feed.scrollHeight;
  if(!unified)$('#send').disabled=msg.disabled||sending||!msg.value.trim();
  position();
 }
 msg.oninput=fit;window.addEventListener('resize',fit);window.visualViewport?.addEventListener('resize',fit);
 window.visualViewport?.addEventListener('scroll',fit);fit();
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
  $('#save span').textContent=thread?tr('Сохранить ветку'):tr('Сохранить диалог');
 };
 $('#copy').onclick=async()=>{
  menu.hidePopover();
  try{
   await navigator.clipboard.writeText(lastReply());
   notice.textContent=tr('Ответ скопирован');
  }catch{notice.textContent=tr('Не удалось скопировать ответ')}
  clearTimeout(noticeTimer);
  noticeTimer=setTimeout(()=>notice.textContent='',2200);
 };
 $('#save').onclick=()=>{
  menu.hidePopover();
  const lines=live?history.map(m=>`${m.user?tr('Вы'):tr('Кодрик')}: ${m.text}`):Array.from({length:host.count(thread)},(_,i)=>
   `${host.user(thread,i)?tr('Вы'):tr('Кодрик')}: ${host.text(thread,i)}`);
  const link=document.createElement('a');
  link.href=URL.createObjectURL(new Blob([lines.join('\n\n')],{type:'text/plain;charset=utf-8'}));
  link.download=thread?(unified?tr('Ветка.txt'):'Настройка ESP32.txt'):tr('Диалог с Кодриком.txt');
  link.click();
  setTimeout(()=>URL.revokeObjectURL(link.href),1000);
 };
 if(!live)$('#add').onclick=()=>$('#file').click();
 $('#file').onchange=e=>{if(e.target.files.length){msg.value+=e.target.files[0].name;fit();msg.focus()}};
 function go(){
  offsets[+thread]=atBottom()?null:feed.scrollTop;
  drafts[+thread]=msg.value;thread=!thread;msg.value=drafts[+thread];
  home.innerHTML=thread?'‹ &nbsp; Настройка ESP32':title;
  msg.placeholder=thread?tr('Ответить в ветке'):tr('Написать Кодрику');
  menu.hidePopover();notice.textContent='';fit();show();
  setPhase(streams[+thread].has(host.count(thread)-1)?'working':'idle');
  (thread?home:feed).focus({preventScroll:true});
 };
 msg.onkeydown=e=>{
  if(e.key!=='Enter' || e.shiftKey || matchMedia('(pointer:coarse)').matches || navigator.userAgentData?.mobile)return;
  e.preventDefault();
  if(!e.repeat && $('#send').type==='submit' && !$('#send').disabled)form.requestSubmit();
 };
 if(unified){
  const picker=$('#language'),theme=$('#theme');
  const themeKey='kodrik.horizon.theme';
  const systemLight=matchMedia('(prefers-color-scheme: light)');
  try { theme.value=localStorage.getItem(themeKey)||'system'; } catch {}
  if(!theme.value) theme.value='system';
  function applyTheme(){
   const root=document.documentElement;
   root.dataset.theme=theme.value==='system'?(systemLight.matches?'light':'dark'):theme.value;
   $('meta[name=theme-color]').content=getComputedStyle(root).getPropertyValue('--bg').trim();
  }
  applyTheme();
  systemLight.addEventListener('change',applyTheme);
  theme.onchange=()=>{
   applyTheme();
   try { localStorage.setItem(themeKey,theme.value); } catch {}
   menu.hidePopover();
  };
  function localize(){
   document.documentElement.lang=language;
   picker.value=language;
   more.setAttribute('aria-label',tr('Действия с перепиской'));
   $('label[for=language] span').textContent=tr('Язык');
   $('label[for=theme] span').textContent=tr('Тема');
   theme.options[0].textContent=tr('Системная');
   theme.options[1].textContent=tr('Светлая');
   theme.options[2].textContent=tr('Тёмная');
   $('#copy span').textContent=tr('Скопировать ответ');
   $('#save span').textContent=thread?tr('Сохранить ветку'):tr('Сохранить диалог');
   form.setAttribute('aria-label',tr('Написать сообщение'));
   msg.setAttribute('aria-label',tr('Сообщение'));
   msg.placeholder=tr('Написать Кодрику');
   activity.textContent=tr(states[phase]);
  }
  localize();
  picker.onchange=()=>{setLanguage(picker.value);menu.hidePopover()};
  window.addEventListener('horizon-language',localize);
  more.disabled=true;
  form.addEventListener('submit',()=>{
   if(!$('#send').disabled)waitingForUserRow=true;
  });
  form.onsubmit=e=>e.preventDefault();
  import('./horizon.js').then(({mount})=>mount({msg,form,home,feed,rows,status,more,fit,atBottom,position,
   project(items,inThread){
    waitingForUserRow=false;
    if(thread!==inThread && phase==='done')setPhase('idle');
    else setPhase(phase);
    history=items;thread=inThread;more.disabled=!items.length;
   }
  })).catch(()=>{status.hidden=false;status.textContent=tr('Не удалось открыть Горизонт. Обновите страницу.')});
  return;
 }
 if(live){
  const connection=document.createElement('div');connection.setAttribute('role','status');
  connection.style.cssText='text-align:center;color:var(--soft);font-size:14px';
  form.before(connection);
  const stop=document.createElement('button');
  stop.type='button';stop.textContent=tr('Остановить ответ');
  stop.style.cssText='display:inline-flex;width:auto;margin-left:8px;font-size:inherit';
  let canFinish=false;
  function update(state){
   const follow=atBottom();
   history=state.messages;
   rows.setAttribute('aria-busy',String(state.running));
   history.forEach(({user,text},i)=>{
    let row=rows.children[i];
    if(!row||row.classList.contains('me')!==user){
     const next=document.createElement(user?'div':'p');
     next.className=user?'me':'assistant';
     next.setAttribute('role','group');next.setAttribute('aria-label',user?tr('Вы'):tr('Кодрик'));
     if(row)row.replaceWith(next);else rows.append(next);
     row=next;
    }
    if(row.textContent!==text){
     if(row.firstChild&&text.startsWith(row.textContent))row.firstChild.appendData(text.slice(row.textContent.length));
     else row.textContent=text;
    }
   });
   while(rows.children.length>history.length)rows.lastChild.remove();
   if(state.error)setPhase('error');
   else if(state.running)setPhase('working');
   else if(phase==='working' || phase==='error')setPhase(canFinish && rows.lastChild?.matches('p')?'done':'idle');
   canFinish=state.running && !!state.stopTarget && !state.error;
   status.hidden=true;
   connection.textContent=state.error||(state.running?'Кодрик отвечает…':state.connected?'':tr('Подключение…'));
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
 const streams=[new Set(),new Set()];
 form.onsubmit=async e=>{
  e.preventDefault();if(!msg.value.trim())return;
  const source=thread,id=host.send(source,msg.value);add(id-1);add(id);feed.scrollTop=feed.scrollHeight;msg.value='';fit();msg.focus();
  streams[+source].add(id);setPhase('working');
  const sample=source?'Это локальное превью ветки ESP32. Решение об обновлении принимается только кнопками под вопросом.':'Это локальное превью. Я показываю, как появляется ответ и как меняется направление взгляда при переносе строки.';
  for(const word of sample.match(/\S+\s*/g)){
   await new Promise(resolve=>setTimeout(resolve,150));host.append(source,id,word);
   if(thread!==source)continue;
   const follow=atBottom();

   const row=rows.children[id+1];
   if(row.firstChild)row.firstChild.appendData(word);
   else row.textContent=host.text(source,id);
   if(follow)feed.scrollTop=feed.scrollHeight;
   position();
  }
  streams[+source].delete(id);
  if(thread===source && id===host.count(source)-1)setPhase('done');
 };
});
if(hosted){
 import('./portable.js').then(runtime=>runtime.start()).catch(fail);
}else try{
 const {default:init,start}=await import('./app.js');
 const wasm=await fetch(new URL('./app_bg.wasm',import.meta.url));
 if(!wasm.ok)throw Error('WASM load failed');
 const module_or_path=wasm.headers.get('X-Horizon-Gzip')==='1'
  ? new Response(wasm.body.pipeThrough(new DecompressionStream('gzip')),{headers:{'Content-Type':'application/wasm'}})
  : wasm;
 await init({module_or_path});start();
}catch(error){clearTimeout(timeout);fail();console.error(error)}
