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

test('Blob blends expressions from the current pose, including interrupted sleep',async()=>{
  const {BlobFace}=await import('./web/portable.js')
  assert.equal(typeof BlobFace,'function')
  const face=new BlobFace()
  face.step('done',1,80)
  assert.ok(face.smile>0 && face.smile<1)
  const partial=face.smile
  face.step('error',1,16)
  assert.ok(face.smile>0 && face.smile<partial && face.worry>0)
  for(let i=0;i<60;i++)face.step('error',1,16)
  assert.equal(face.smile,0)
  face.step('sleep',0,100)
  assert.ok(face.open>0 && face.open<1)
  const sleepy=face.open
  face.step('idle',1,50)
  assert.ok(face.open>sleepy && face.open<1)
  for(let i=0;i<150;i++)face.step('sleep',0,20)
  assert.equal(face.open,0)
  assert.equal(face.step('sleep',0,20),false)
  face.step('static',0,0)
  assert.deepEqual(face,new BlobFace())
})
