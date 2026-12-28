import {test} from 'node:test';
import assert from 'node:assert/strict';
import {chromium} from 'playwright';
import {readFile} from 'node:fs/promises';

test('Live grants are local, window-only and reset on hangup', async t => {
  const browser = await chromium.launch();
  t.after(() => browser.close());
  const page = await browser.newPage();
  const html = await readFile(new URL('../../src/commands/live.html',import.meta.url),'utf8');
  await page.route('http://localhost/**',route => route.fulfill({contentType:'text/html',body:html}));
  await page.addInitScript(() => {
    window.sent = [];
    window.forwarded=[]; window.dc = {send:data=>forwarded.push(data)};
    window.surface = 'monitor';
    const stream = track => ({getTracks:()=>[track],getAudioTracks:()=>[track],getVideoTracks:()=>[track]});
    Object.defineProperty(navigator,'mediaDevices',{value:{
      getUserMedia:async()=>stream({stop(){}}),
      getDisplayMedia:async()=>stream(window.track={getSettings:()=>({displaySurface:window.surface}),stop(){this.stopped=true;}})
    }});
    window.RTCPeerConnection = class {
      iceGatheringState='complete'; localDescription={sdp:'offer'};
      addTrack(){} close(){} createDataChannel(){return window.dc;}
      addTransceiver(){return {sender:{replaceTrack:async track=>{window.video=track;}}};}
      createOffer(){} setLocalDescription(){} setRemoteDescription(){queueMicrotask(()=>window.dc.onopen());}
    };
    window.WebSocket=class {
      static OPEN=1; readyState=1;
      constructor(){window.reply=data=>this.onmessage({data:JSON.stringify(data)});queueMicrotask(()=>this.onopen());}
      send(raw){const e=JSON.parse(raw);window.sent.push(e);if(e.sdp)window.reply({sdp:'answer',mac:true});}
      close(){}
    };
  });
  await page.goto('http://localhost/#private');
  await page.click('#start');
  assert.ok(await page.isVisible('#permissions'));
  await page.evaluate(()=>dc.onmessage({data:'{"type":"mac_permission","enabled":true}'}));
  assert.equal(await page.evaluate(()=>sent.length),1);
  await page.click('#share');
  assert.ok(await page.evaluate(()=>track.stopped && !window.video));
  await page.evaluate(()=>window.surface='window');
  await page.click('#share');
  assert.ok(await page.evaluate(()=>window.video===track));
  await page.click('#share');
  assert.ok(await page.evaluate(()=>track.stopped));
  await page.click('#profile');
  await page.evaluate(()=>reply({type:'profile',entries:['<img src=x>','tea']}));
  assert.equal(await page.locator('#entries img').count(),0);
  await page.locator('#entries input').last().check();
  assert.deepEqual(await page.evaluate(()=>sent.at(-1)),{type:'profile_select',indices:[1]});
  await page.evaluate(()=>{
    reply({type:'idle'});
    reply({type:'session.commentary.append',content:'stale'});
  });
  assert.deepEqual(await page.evaluate(()=>forwarded),[]);
  await page.evaluate(()=>{reply({type:'idle',control:true});reply({type:'idle',control:true});});
  await page.check('#mac');
  await page.evaluate(()=>reply({type:'idle',control:true}));
  await page.evaluate(()=>reply({type:'mac_request',id:'a',muted:true}));
  assert.ok(await page.isVisible('#approve'));
  await page.uncheck('#mac');
  assert.ok(!await page.isVisible('#approve'));
  await page.click('#stop');
  assert.ok(!await page.isVisible('#permissions'));
  assert.equal(await page.locator('#entries').textContent(),'');
});
