import {test} from 'node:test';
import assert from 'node:assert/strict';
import {expect} from '@playwright/test';
import {componentPage} from './devices.test.mjs';

const approval={id:'one',run_id:'run',call_id:'call',tool_name:'local__exec',arguments_json:'{"cmd":"pwd"}',cmd:'pwd',workdir:null,reason:'Review this invocation',target:{tool_kind:'exec',label:'<img src=x onerror=alert(1)>',project_root:'/work/<script>alert(1)</script>',environment:{connection_id:'connection',generation:'generation'}}};

async function approvalPage(item=approval, language='en') {
  const fixture=await componentPage('ChatCommandApprovals',{approvals:[item],deciding:[],problems:{},disabled:false},language);
  await fixture.page.evaluate(()=>{props.deciding=new Set();window.decisions=[];props.onDecide=(...decision)=>decisions.push(decision)});
  await fixture.mount();
  return fixture;
}

test('short approval renders description and exact invocation as text and permits explicit allow',async()=>{
  const {page,browser}=await approvalPage({...approval,description:'Prints the directory <script>literal</script>.'});
  try {
    const details=page.locator('pre');
    const rendered=JSON.parse(await details.textContent());
    assert.equal(rendered.target.label,'<img src=x onerror=alert(1)>');
    assert.equal(rendered.target.project_root,'/work/<script>alert(1)</script>');
    assert.equal(rendered.arguments.cmd,'pwd');
    await expect(page.getByText('Prints the directory <script>literal</script>. Review this invocation',{exact:true})).toBeVisible();
    const text=await page.getByTestId('command-approval-one').innerText();
    const sections=['Prints the directory', 'Review this invocation', 'Exact invocation', 'Allow once'];
    const positions=sections.map(section=>text.indexOf(section));
    assert.ok(positions.every((position,index)=>position>=0 && (!index || position>positions[index-1])),text);
    assert.equal(await page.getByTestId('command-approval-one').locator('img,script').count(),0);
    assert.equal(await details.locator('img,script').count(),0);
    assert.equal(await page.getByRole('checkbox').count(),0);
    await page.getByRole('button',{name:'Allow once',exact:true}).click();
    assert.deepEqual(await page.evaluate(()=>decisions),[['one',true]]);
  } finally {await browser.close()}
});

test('a saved Russian UI preference selects Russian descriptions, even with an English browser',async()=>{
  const {page,browser}=await approvalPage({...approval,reason_code:'ask',description:'Prints the current directory.',description_ru:'Выводит текущий каталог.'},'ru');
  try {
    const reason='Режим «Спрашивать всегда» требует разрешения для каждого вызова инструмента';
    await expect(page.getByText(`Выводит текущий каталог. ${reason}`,{exact:true})).toBeVisible();
    await expect(page.getByText('Prints the current directory.',{exact:false})).toHaveCount(0);
    await page.evaluate(()=>{delete props.approvals[0].description_ru});
    await expect(page.getByText('Выводит текущий каталог.',{exact:false})).toHaveCount(0);
    await expect(page.getByText(reason,{exact:true})).toBeVisible();
    assert.equal(JSON.parse(await page.locator('pre').textContent()).arguments.cmd,'pwd');
  } finally {await browser.close()}
});

test('long approval requires full invocation review and resets consent on same-id argument or origin changes',async()=>{
  const cmd='start-'+ 'x'.repeat(4500)+'-FINAL-MARKER';
  const {page,browser}=await approvalPage({...approval,cmd,arguments_json:JSON.stringify({cmd})});
  try {
    const allow=page.getByRole('button',{name:'Allow once',exact:true});
    const checkbox=page.getByRole('checkbox',{name:'I reviewed the full invocation',exact:true});
    await expect(allow).toBeDisabled();
    await expect(page.getByRole('button',{name:'Reject',exact:true})).toBeEnabled();
    assert.equal(JSON.parse(await page.locator('pre').textContent()).arguments.cmd,cmd);
    await expect(page.locator('pre')).toHaveAttribute('tabindex','0');
    await checkbox.check();
    await allow.click();
    assert.deepEqual(await page.evaluate(()=>decisions),[['one',true]]);
    await page.evaluate(()=>{props.approvals[0].arguments_json=JSON.stringify({cmd:'changed-'+ 'y'.repeat(4500)})});
    await expect(checkbox).not.toBeChecked();
    await expect(allow).toBeDisabled();
    await checkbox.check();
    await page.evaluate(()=>{props.approvals[0].target.project_root='/different/root'});
    await expect(checkbox).not.toBeChecked();
    await expect(allow).toBeDisabled();
    await page.evaluate(()=>{props.approvals=[]});
    await expect(allow).toHaveCount(0);
    await page.evaluate(item=>{props.approvals=[item]}, {...approval,cmd,arguments_json:JSON.stringify({cmd})});
    await expect(checkbox).not.toBeChecked();
    await expect(allow).toBeDisabled();
  } finally {await browser.close()}
});
