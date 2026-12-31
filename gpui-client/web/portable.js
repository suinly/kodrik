// Same projection as src/horizon.rs, without loading the GPUI preview runtime.
export class Journal {
  events=new Map()
  ids=new Set()
  text=''
  insert(seq,id,body,title,encoded){
    if(this.events.has(seq)||this.ids.has(id))return
    this.ids.add(id)
    this.events.set(seq,{body,title,encoded})
  }
  matches(query){
    const q=query.trim().toLowerCase()
    return [...this.events].sort(([a],[b])=>a<b?-1:a>b?1:0)
      .filter(([,e])=>!q||e.body.toLowerCase().includes(q)||e.title.toLowerCase().includes(q))
      .map(([,e])=>e.encoded)
  }
  compose(text,target){this.text=text;this.target=target}
  draft(){return this.text}
  reply(){return this.target}
  free(){this.events.clear();this.ids.clear()}
}

// Approach the new pose from the last rendered frame, even mid-blink.
export class BlobFace {
  open=1
  smile=0
  worry=0
  blush=0
  cross=0
  #velocity={}
  step(mood,lids,ms){
    const still=mood==='static'
    let moving=false
    // Exact critically damped spring: retarget without losing pose or velocity.
    const blend=(key,target,tau)=>{
      const offset=this[key]-target
      const rate=(this.#velocity[key]??0)+offset/tau
      const decay=Math.exp(-ms/tau)
      const gap=(offset+rate*ms)*decay
      const speed=(rate-(offset+rate*ms)/tau)*decay
      if(still || (Math.abs(gap)<.002 && Math.abs(speed*tau)<.002)){
        this[key]=target
        this.#velocity[key]=0
      }else{
        this[key]=target+gap
        this.#velocity[key]=speed
        moving=true
      }
    }
    if(mood==='pet' || mood==='press')lids=0
    if(mood==='surprise' || mood==='surprised')lids=1.36
    if(mood==='squint')lids=.22
    blend('cross',mood==='cross'?4.7:0,mood==='cross'?65:30)
    blend('blush',Number(mood==='happy' || mood==='pet'),42)
    blend('open',still?1:lids,mood==='sleep'?135:lids?28:12)
    blend('smile',Number(['done','happy','grin'].includes(mood)),30)
    blend('worry',Number(mood==='error' || mood==='worried'),50)
    return moving
  }
}

export function start(){
  const canvas=document.createElement('canvas')
  document.body.append(canvas)
  const ctx=canvas.getContext('2d')
  if(!ctx){window.ready({place(){}});return}
  const gradient=ctx.createLinearGradient(0,4,0,46)
  ;['#cad3f5','#91d7e3','#8aadf4','#7dc4e4'].forEach((color,i)=>gradient.addColorStop(i/3,color))
  const face=new BlobFace()
  let frame=0,last=0,dx,dy,lids,mood
  let between=false,hover=false
  let reaction='idle',timer,pointer=null,bounce
  let lastTap=0,taps=0,edge=0,direction=0,turns=0,lastMove=0,drag=false,startX,startY
  function redraw(){
    if(!frame && mood){last=performance.now();paint(last)}
  }
  function react(next,ms=0){
    clearTimeout(timer)
    reaction=canvas.dataset.reaction=next
    redraw()
    if(ms)timer=setTimeout(()=>react(hover?'grin':'idle'),ms)
  }
  function reset(){
    clearTimeout(timer);bounce?.cancel()
    pointer=null;hover=between=false;taps=turns=direction=0
    reaction=canvas.dataset.reaction='idle'
  }
  // Keep the pointer target stationary while the character moves.
  const hit=document.createElement('span')
  hit.className='blob-hit'
  hit.setAttribute('aria-hidden','true')
  hit.onpointerenter=e=>{
    if(!e.isPrimary || e.pointerType!=='mouse' || mood==='static')return
    hover=true
    if(reaction==='idle')react('hover',800)
  }
  hit.onpointerleave=()=>{
    hover=between=false
    if(pointer===null)turns=direction=0
    if(['hover','grin','cross'].includes(reaction))react('idle')
  }
  hit.onpointerdown=e=>{
    if(!e.isPrimary || e.button!==0 || mood==='static' || pointer!==null)return
    e.preventDefault()
    hit.setPointerCapture(e.pointerId)
    pointer=e.pointerId;startX=edge=e.clientX;startY=e.clientY
    turns=direction=0;drag=false;bounce?.cancel()
    react('press')
  }
  hit.onpointermove=e=>{
    if(!e.isPrimary || mood==='static' || (pointer!==null && e.pointerId!==pointer))return
    if(e.pointerType==='mouse' && pointer===null){
      const center=Math.hypot(e.offsetX-21.5,e.offsetY-24)<(between?8:5)
      if(center && !between && ['idle','hover','grin'].includes(reaction)){
        react('cross')
        timer=setTimeout(()=>{
          react('shake')
          bounce=canvas.animate({rotate:['0deg','-7deg','6deg','-4deg','2deg','0deg']},{duration:360})
          timer=setTimeout(()=>react('idle'),360)
        },1000)
      }else if(!center && reaction==='cross')react('hover',800)
      between=center
    }
    if(pointer!==null && Math.hypot(e.clientX-startX,e.clientY-startY)>8)drag=true
    if(e.timeStamp-lastMove>500 || e.offsetY>30 || e.offsetY<0 || e.offsetX<0 || e.offsetX>43){
      turns=direction=0;edge=e.clientX
    }
    lastMove=e.timeStamp
    const delta=e.clientX-edge
    if(Math.abs(delta)<8)return
    if(direction && Math.sign(delta)!==direction)turns++
    direction=Math.sign(delta);edge=e.clientX
    if(turns>=2){
      taps=0
      if(reaction!=='pet'){
        bounce?.cancel()
        bounce=canvas.animate({rotate:['0deg','-3deg','3deg','-2deg','0deg']},{duration:950,easing:'ease-in-out'})
      }
      react('pet',1100)
    }
  }
  hit.onpointercancel=hit.onlostpointercapture=e=>{
    if(pointer===e.pointerId)reset()
    redraw()
  }
  hit.onpointerup=e=>{
    if(pointer!==e.pointerId)return
    pointer=null
    if(reaction==='pet')return
    if(drag){react('idle');return}
    taps=e.timeStamp-lastTap<550?taps+1:1;lastTap=e.timeStamp
    react(taps>=4?'squint':taps===3?'surprise':'happy',taps>=4?2000:650)
    bounce=canvas.animate({scale:['1.13 .8','.89 1.18','1.07 .94','1 1.08','1']},{duration:460,easing:'ease-out'})
  }
  window.ready({
    hit,
    pause(){reset();cancelAnimationFrame(frame);frame=0},
    place(left,top,x,y,open,visible,happy,state){
      dx=x;dy=y;lids=open;mood=state
      if(state==='static' || state==='sleep')reset()
      redraw()
    }
  })
  function paint(now){
    frame=0
    if(document.hidden || canvas.hidden)return
    if(face.step(reaction==='idle'?mood:reaction,lids,Math.max(0,now-last)))frame=requestAnimationFrame(paint)
    last=now
    const scale=Math.min(devicePixelRatio,2)
    if(canvas.width!==Math.ceil(43*scale)||canvas.height!==Math.ceil(50*scale)){
      canvas.width=Math.ceil(43*scale);canvas.height=Math.ceil(50*scale)
    }
    ctx.setTransform(scale,0,0,scale,0,0)
    ctx.clearRect(-2,0,48,50)
    ctx.fillStyle=gradient
    ctx.beginPath()
    ctx.roundRect(0,5,43,41,[{x:23,y:25},{x:20,y:23},{x:18,y:17},{x:19,y:16}])
    ctx.fill()
    for(const side of [-1,1]){
      const x=21.5+side*(8-face.cross)
      ctx.fillStyle=`rgba(255,${189-65*face.blush},210,${.67+.33*face.blush})`;ctx.beginPath();ctx.ellipse(21.5+side*12.5,31,3.5+face.blush,1.8+face.blush,0,0,2*Math.PI);ctx.fill()
      ctx.fillStyle=ctx.strokeStyle='#1e2030';ctx.beginPath()
      const smile=face.smile, worry=(1-smile)*face.worry
      const neutral=1-smile-worry
      const cx=x+dx, cy=24+dy+worry
      const width=1.5+3*face.open
      ctx.lineWidth=neutral*width+2.7*smile+3*worry
      ctx.lineCap='round'
      // Trace inner to outer so both eyes tilt down toward the cheeks in worry.
      const half=3*smile+2.4*worry+neutral*1.6*Math.max(0,1-2*face.open)
      const rise=1.6*worry+neutral*1.75*Math.max(0,2*face.open-1)
      ctx.moveTo(cx-side*half,cy+smile-rise)
      ctx.quadraticCurveTo(cx,cy-5*smile+2*worry,cx+side*half,cy+smile+rise)
      ctx.stroke()
    }
  }
}
