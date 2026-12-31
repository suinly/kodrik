// Run from gpui-client with the local preview already serving target/site.
import {createRequire} from 'node:module';
import {existsSync,mkdirSync} from 'node:fs';
import {resolve} from 'node:path';
const out=resolve('target/compat');
mkdirSync(out,{recursive:true});
process.env.TMPDIR=out;
const pw=createRequire(new URL('../web/package.json',import.meta.url))('playwright');
function check(label,pass,data){
 console.log(pass?'PASS':'FAIL',label,JSON.stringify(data));
 if(!pass)process.exitCode=1;
}
async function background(browser){
 // Separate about:blank context: no app scripts, preferences, or styles.
 const page=await browser.newPage({viewport:{width:375,height:760}});
 try{
 await page.setContent('<style>body{margin:0}</style><canvas width="375" height="760"></canvas>');
 const pixels=await page.evaluate(()=>{
  const gl=document.querySelector('canvas').getContext('webgl2',{preserveDrawingBuffer:true});
  if(!gl)return null;
  const program=gl.createProgram();
  for(const [type,src] of [
   [gl.VERTEX_SHADER,`void main(){gl_Position=vec4(gl_VertexID==1?3.:-1.,gl_VertexID==2?3.:-1.,0.,1.);}`],
   [gl.FRAGMENT_SHADER,`precision highp float; out vec4 color;
    void main(){color=mix(vec4(.04,.06,.12,1.),vec4(.24,.38,.52,1.),gl_FragCoord.y/760.);}`]
  ]){
   const shader=gl.createShader(type);gl.shaderSource(shader,'#version 300 es\n'+src);gl.compileShader(shader);
   if(!gl.getShaderParameter(shader,gl.COMPILE_STATUS))throw Error(gl.getShaderInfoLog(shader));
   gl.attachShader(program,shader);
  }
  gl.linkProgram(program);
  if(!gl.getProgramParameter(program,gl.LINK_STATUS))throw Error(gl.getProgramInfoLog(program));
  gl.useProgram(program);gl.drawArrays(gl.TRIANGLES,0,3);
  return [0,759].map(y=>{const b=new Uint8Array(4);gl.readPixels(187,y,1,1,gl.RGBA,gl.UNSIGNED_BYTE,b);return [...b]});
 });
 check('WebGL2 gradient',pixels && pixels[1][2]-pixels[0][2]>95,pixels);
 await page.screenshot({path:`${out}/gradient.png`});
 }finally{await page.close()}
}
async function preview(browser,name){
 const page=await browser.newPage({viewport:{width:375,height:760},reducedMotion:'reduce'});
 page.setDefaultTimeout(7500);
 const errors=[];page.on('pageerror',e=>errors.push(e.message));
 try{
 await page.goto('http://127.0.0.1:8768/');
 const input=page.locator('#msg');await input.click();
 await page.evaluate(async()=>{
  const {Host}=await import('/app.js');const place=Host.prototype.place;
  window.faces=[];
  Host.prototype.place=function(...args){if(args[5])faces.push(args.slice(2));return place.apply(this,args)};
 });
 const signal=detail=>page.evaluate(detail=>window.dispatchEvent(new CustomEvent('horizon-state',{detail})),detail);
 await signal('working');await signal('done');
 await input.fill('motion');await page.mouse.move(1,1);
 const motion=()=>page.locator('body>canvas').evaluate(c=>[matchMedia('(prefers-reduced-motion: reduce)').matches,getComputedStyle(c).transform,c.getAnimations().map(a=>a.animationName)]);
 const before=await motion();await page.waitForTimeout(1550);const after=await motion();
 check('static Blob',before[0]&&before[1]===after[1]&&!after[2].length,[before,after]);
 await input.fill('line\n'.repeat(16));
 for(const height of [440,760]){
  await page.setViewportSize({width:375,height});await page.waitForTimeout(200);
  const stats=await input.evaluate(e=>({bottom:e.form.getBoundingClientRect().bottom,focus:e===document.activeElement,height:e.clientHeight,scroll:e.scrollHeight,chars:e.value.length}));
  check(`resize ${height}`,stats.bottom<=height&&stats.bottom>height-50&&stats.focus&&stats.height<=height/3&&stats.scroll>stats.height&&stats.chars===80,stats);
  await page.screenshot({path:`${out}/${name}-${height}.png`});
 }
 // Model overlay keyboards that shrink only the visual viewport.
 const faces=await page.evaluate(()=>window.faces);
 check('neutral visible face',faces.length>0&&faces.every(([x,y,o,,happy])=>!x&&!y&&o===1&&!happy),[faces.length,faces.slice(0,3)]);
 await input.fill('keyboard\n'.repeat(12));
 await page.evaluate(()=>{
  Object.defineProperty(visualViewport,'height',{value:440,configurable:true});
  visualViewport.dispatchEvent(new Event('resize'));
 });
 await page.waitForTimeout(150);
 const bottom=await input.evaluate(e=>e.form.getBoundingClientRect().bottom);
 check('mock visual viewport 440',bottom<=440&&bottom>390&&await input.evaluate(e=>e.form.offsetHeight<=440/3),bottom);
 await page.evaluate(()=>{delete visualViewport.height;visualViewport.dispatchEvent(new Event('resize'))});
 await input.fill('');
 if(name==='chromium'){
  const c=await page.context().newCDPSession(page);
  for(const raw of [true,false]){
  await input.fill('');
  await input.evaluate(e=>{window.events=[];if(window.listening)return;window.listening=true;for(const t of ['compositionstart','compositionupdate','compositionend','keydown','submit'])document.addEventListener(t,x=>events.push([t,x.data??x.key,x.isComposing,x.isTrusted]),true)});
  await c.send('Input.imeSetComposition',{text:'に',selectionStart:1,selectionEnd:1});
  if(raw){
   for(const type of ['rawKeyDown','keyUp'])await c.send('Input.dispatchKeyEvent',{type,key:'Enter',code:'Enter',windowsVirtualKeyCode:13});
  }else await page.keyboard.press('Enter');
  await c.send('Input.insertText',{text:'日'});
  const events=await page.evaluate(()=>window.events);
  check(raw?'CDP raw Enter':'CDP Enter with character',events.some(([t,k,v])=>t==='keydown'&&k==='Enter'&&v)&&events.some(([t])=>t==='compositionend')&&!events.some(([t])=>t==='submit')&&await input.inputValue()==='日',[events,await input.inputValue()]);
  }
  const {nodes}=await c.send('Accessibility.getFullAXTree');
  const controls=nodes.filter(n=>!n.ignored&&['button','textbox'].includes(n.role.value)).map(n=>n.name.value);
  for(const n of nodes.filter(n=>!n.ignored&&['button','textbox'].includes(n.role.value)&&!n.name.value)){
   const {node}=await c.send('DOM.describeNode',{backendNodeId:n.backendDOMNodeId});
   console.log('unnamed',n.role.value,node.nodeName,node.attributes,n.properties);
  }
  await page.locator('#home').focus();
  const tabs=[];
  for(let i=0;i<11;i++){
   await page.keyboard.press('Tab');
   tabs.push(await page.evaluate(()=>document.activeElement.id||document.activeElement.tagName));
  }
  check('tab order',tabs.includes('msg')&&!tabs.includes('TEXTAREA'),tabs);
  check('decorative canvas',await page.locator('body>canvas').evaluate(c=>c.inert&&c.ariaHidden==='true'));
  check('AX names',controls.includes('Сообщение')&&controls.includes('Отправить')&&controls.every(Boolean),controls);
 }
 await page.emulateMedia({reducedMotion:'no-preference'});
 await input.fill('');await input.blur();
 await signal('working');
 await page.waitForFunction(()=>faces.at(-1)?.[1]<-1);
 await signal('done');
 await page.waitForFunction(()=>faces.at(-1)?.[4]);
 await signal('error');
 await page.waitForFunction(()=>!faces.at(-1)?.[4]);
 check('success arcs cleared on error',await page.locator('#activity').innerText()==='Ошибка ответа');
 await page.setViewportSize({width:375,height:360});
 await page.waitForFunction(()=>document.querySelector("#app").clientHeight===360);
 await page.locator('main').evaluate(e=>e.scrollTop=0);
 await page.waitForFunction(()=>!document.querySelector('body>canvas').classList.contains('awake'));
 const count=await page.evaluate(()=>faces.length);
 await signal('working');await page.mouse.move(20,90);await page.waitForTimeout(250);
 check('offscreen suspended',await page.evaluate(()=>faces.length)===count,count);
 }finally{check('page errors',!errors.length,errors);await page.close()}
}
async function touch(browser){
 const page=await browser.newPage({viewport:{width:375,height:760},hasTouch:true});
 try{
  await page.goto('http://127.0.0.1:8768/');
  const input=page.locator('#msg');await input.fill('mobile');await input.press('Enter');
  check('touch Return inserts newline',await input.inputValue()==='mobile\n',await input.inputValue());
  await input.dispatchEvent('compositionstart');await page.locator('#send').tap();
  check('no submit during composition',await input.inputValue()==='mobile\n');
  await input.dispatchEvent('compositionend');await page.locator('#send').tap();
  check('explicit touch send',await input.inputValue()==='');
 }finally{await page.close()}
}
for(const name of ['chromium','webkit','firefox']){
 const engine=pw[name];
 if(name!=='chromium'&&!existsSync(engine.executablePath())){console.log('SKIP',name,engine.executablePath());continue}
 const browser=await engine.launch(name==='chromium'?{channel:'chrome'}:{});
 console.log(name,browser.version());
 try{
  for(const test of [preview,touch,background])try{await test(browser,name)}catch(e){console.error(e);process.exitCode=1}
 }finally{await browser.close()}
}
