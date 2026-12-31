import {test} from 'node:test'
import assert from 'node:assert/strict'
import {Journal} from './web/portable.js'
test('hosted journal sorts, ignores replay and searches thread titles',()=>{
  const j=new Journal()
  j.insert(3n,'b','Тест','','second')
  j.insert(1n,'a','','Тест','first')
  j.insert(2n,'b','','Тест','duplicate')
  j.insert(3n,'c','Тест','','collision')
  assert.deepEqual(j.matches(' тест '),['first','second'])
  j.compose('draft','b')
  assert.equal(j.draft(),'draft')
  assert.equal(j.reply(),'b')
})
