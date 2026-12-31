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

export function start(){
  const canvas=document.createElement('canvas')
  document.body.append(canvas)
  const ctx=canvas.getContext('2d')
  if(!ctx){window.ready({place(){}});return}
  const gradient=ctx.createLinearGradient(0,4,0,46)
  ;['#cad3f5','#91d7e3','#8aadf4','#7dc4e4'].forEach((color,i)=>gradient.addColorStop(i/3,color))
  window.ready({place(left,top,dx,dy,open,visible,happy){
    const scale=Math.min(devicePixelRatio,2)
    if(canvas.width!==Math.ceil(innerWidth*scale)||canvas.height!==Math.ceil(innerHeight*scale)){
      canvas.width=Math.ceil(innerWidth*scale);canvas.height=Math.ceil(innerHeight*scale)
      canvas.style.width=innerWidth+'px';canvas.style.height=innerHeight+'px'
    }
    ctx.setTransform(scale,0,0,scale,left*scale,top*scale)
    ctx.clearRect(-2,0,48,50)
    ctx.fillStyle=gradient
    ctx.beginPath()
    ctx.roundRect(0,5,43,41,[{x:23,y:25},{x:20,y:23},{x:18,y:17},{x:19,y:16}])
    ctx.fill()
    for(const x of [12,28]){
      ctx.fillStyle='#f5bde6aa';ctx.beginPath();ctx.ellipse(x<20?8:33,31,3.5,1.8,0,0,2*Math.PI);ctx.fill()
      ctx.fillStyle=ctx.strokeStyle='#1e2030';ctx.beginPath()
      if(happy){ctx.lineWidth=2.7;ctx.lineCap='round';ctx.arc(x+dx,25+dy,3,Math.PI,2*Math.PI);ctx.stroke()}
      else {ctx.ellipse(x+dx,24+dy,2.25,.75+3.25*open,0,0,2*Math.PI);ctx.fill()}
    }
  }})
}
