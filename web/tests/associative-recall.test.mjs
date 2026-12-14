import {test} from 'node:test';
import assert from 'node:assert/strict';
import {expect} from '@playwright/test';
import {componentPage} from './devices.test.mjs';

test('user chat shows associative recall as a closed, keyboard-accessible plain text disclosure',async t=>{
  const source='Source: {"generation":"g1","message_index":0,"session_id":"12345678-1234-4234-8234-123456789abc"}';
  const clips=[`2026-12-01\n${source}\nUser: An old question\nAssistant: <b>Not HTML</b>`,'  **Another memory**\n\tLegacy excerpt  '];
  const user={id:'web:source:1',role:'user',parts:[{type:'text',text:'My message'}]};
  const message={...user,associative_recall:clips};
  const {page,browser,mount}=await componentPage('ChatItem',{message,editable:true},'en');
  t.after(()=>browser.close());
  await page.addScriptTag({content:`
    app.component('UChatMessage',{setup:(_,ctx)=>()=>h('article',[ctx.slots.content?.(),ctx.slots.actions?.()])});
    app.component('ChatMessageText',{props:['text'],setup:p=>()=>h('p',{'data-search-text':''},p.text)});
  `});
  await mount();

  const details=page.locator('details');
  const summary=details.locator('summary');
  const firstClip=details.getByText(clips[0],{exact:true});
  await expect(page.getByText('My message',{exact:true})).toBeVisible();
  await expect(summary).toHaveText('Associative memories (2)');
  await expect(firstClip).toBeAttached();
  await expect(firstClip).toBeHidden();
  await page.keyboard.press('Tab');
  await expect(summary).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(firstClip).toBeVisible();
  await expect(firstClip).toContainText(source);
  const legacyClip=details.getByText(clips[1],{exact:true});
  await expect(legacyClip).toBeVisible();
  assert.equal(await firstClip.textContent(),clips[0]);
  assert.equal(await legacyClip.textContent(),clips[1]);
  await expect(details.locator('b, strong, [data-search-text]')).toHaveCount(0);

  await page.getByRole('button',{name:'Edit message',exact:true}).click();
  await expect(page.getByRole('textbox')).toHaveValue('My message');
  await expect(details).toHaveCount(0);
  await page.getByRole('button',{name:'Cancel',exact:true}).click();
  await expect(summary).toBeVisible();
  await expect(firstClip).toBeHidden();

  for (const other of [{...user,associative_recall:[]},user,{...message,role:'assistant'}]) {
    await page.evaluate(value=>{props.message=value},other);
    await expect(details).toHaveCount(0);
  }
});
