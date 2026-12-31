import {test} from 'node:test'
import assert from 'node:assert/strict'
import {BlobFace,Journal} from './web/portable.js'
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

test('Blob blends expressions from the current pose, including interrupted sleep',()=>{
  assert.equal(typeof BlobFace,'function')
  const face=new BlobFace()
  face.step('done',1,80)
  assert.equal(face.smile,0,'completion alone must not trigger a smile')
  face.step('happy',1,80)
  assert.ok(face.smile>0 && face.smile<1)
  const partial=face.smile
  face.step('worried',1,16)
  assert.ok(face.smile>0 && face.smile<partial && face.worry>0)
  for(let i=0;i<60;i++)face.step('worried',1,16)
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

test('reply cues redirect a moving expression and settle back to neutral',()=>{
  const face=new BlobFace()
  face.step('happy',1,30)
  const smile=face.smile
  face.step('worried',1,0)
  assert.equal(face.smile,smile)
  face.step('worried',1,5)
  assert.ok(face.smile>smile && face.worry>0) // Still carrying the smile's velocity.
  face.step('worried',1,80)
  assert.ok(face.smile<smile && face.worry>0)
  face.step('surprised',1,40)
  assert.ok(face.open>1 && face.worry>0)
  face.step('working',1,16)
  assert.ok(face.open>1)
  assert.equal(face.step('working',1,1000),false)
  assert.deepEqual(face,new BlobFace())
})

test('reduced motion clears both cue pose and momentum',()=>{
  for(const mood of ['happy','surprised','worried']){
    const face=new BlobFace()
    face.step(mood,1,35)
    assert.equal(face.step('static',0,0),false)
    assert.equal(face.step('working',1,16),false)
    assert.deepEqual(face,new BlobFace())
  }
})

test('technical errors return the face to neutral instead of signalling worry',()=>{
  const face=new BlobFace()
  face.step('worried',1,800)
  assert.equal(face.worry,1)
  face.step('error',1,800)
  assert.equal(face.worry,0)
})
