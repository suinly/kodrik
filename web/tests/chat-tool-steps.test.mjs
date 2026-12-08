import {test} from 'node:test';
import {expect} from '@playwright/test';
import {componentPage} from './devices.test.mjs';

test('flat command rows keep independent disclosures by call ID across live and final snapshots',async()=>{
  const pending=(toolCallId,toolName)=>({type:'dynamic-tool',toolCallId,toolName,state:'input-available',input:{cmd:'printf sample'}});
  const a=pending('a','exec_command'),b=pending('b','local__exec__719e6926f958f45893bc00ee50e2e1ae');
  const {page,browser,mount}=await componentPage('ChatToolSteps',{tools:[a,b]});
  try {
    await page.evaluate(()=>app.component('UIcon',{render:()=>null}));
    await mount();
    const list=page.getByRole('list',{name:'Tool steps'}),rows=list.getByRole('listitem');
    const group=page.getByRole('button',{name:/^Tool calls \(2\)/});
    await expect(group).toHaveAccessibleName('Tool calls (2) · Running: 2');
    await expect(group).toHaveAttribute('aria-expanded','false');
    await expect(list).toBeHidden();
    await group.press('Enter');
    const first=rows.nth(0),second=rows.nth(1);
    const aToggle=first.getByRole('button'),bToggle=second.getByRole('button');
    await expect(list.getByRole('button',{name:'printf sample Running',exact:true})).toHaveCount(2);
    await aToggle.press('Enter');
    await expect(first.getByText('Waiting for output…')).toBeVisible();
    const raw='  <img src=x onerror=alert(1)>\n\tline\n';
    const snapshot=tools=>page.evaluate(tools=>{props.tools=tools},tools);
    await snapshot([{...b,liveOutput:{stdout:'other call',stderr:''}},{...a,liveOutput:{stdout:raw,stderr:'warning'}}]);
    await expect(aToggle).toHaveAttribute('aria-expanded','false');
    await expect(bToggle).toHaveAttribute('aria-expanded','true');
    await expect(second.locator('[data-stream="stdout"]')).toHaveJSProperty('textContent',raw);
    await expect(second.locator('[data-stream="stderr"]')).toHaveText('warning');
    await expect(list.locator('img')).toHaveCount(0);
    await aToggle.click();
    await expect(first.locator('[data-stream="stdout"]')).toHaveText('other call');
    await aToggle.click();
    await snapshot([{...b,state:'output-error',errorText:'Could not start'},
      {...a,state:'output-available',output:{stdout:'final',stderr:'timeout warning',exit_code:null,timed_out:true}}]);
    await expect(group).toHaveAccessibleName('Tool calls (2) · Failed: 2');
    await expect(aToggle).toHaveAccessibleName('printf sample Failed');
    await expect(aToggle).toHaveAttribute('aria-expanded','false');
    await expect(bToggle).toHaveAccessibleName('printf sample Failed: timed out');
    await expect(bToggle).toHaveAttribute('aria-expanded','true');
    await expect(second.locator('[data-stream="stdout"]')).toHaveText('final');
    await expect(second.locator('[data-stream="stderr"]')).toHaveText('timeout warning');
    await aToggle.click();
    await expect(first.getByRole('alert')).toHaveText('Could not start');
  } finally {await browser.close()}
});
