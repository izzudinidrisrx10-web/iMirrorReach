import test from 'node:test';
import assert from 'node:assert/strict';
import {pointerController} from './pointer.mjs';
const {locate, observer, aim, correction}=pointerController();
const width=387, height=908, wait=async()=>{};
// The translucent grey disk iOS draws, over a chosen background colour.
function frame(positions=[], paint=()=>[0,0,0]) {
  const data=new Uint8Array(width*height*4);
  for (let y=0;y<height;y++) for (let x=0;x<width;x++) data.set(paint(x,y),(y*width+x)*4);
  for (const [cx,cy] of positions)
    for(let x=-9;x<=9;x++) for(let y=-9;y<=9;y++)
      if(x*x+y*y<=81) for(let c=0;c<3;c++) {
        const i=((cy+y)*width+cx+x)*4+c;
        data[i]=Math.round(data[i]+0.48*(56-data[i]));
      }
  return {width,height,data};
}
const near=(a,b)=>assert.ok(Math.hypot(a[0]-b[0],a[1]-b[1])<=1, `${a} is not near ${b}`);
test('position and rejection on missing, ambiguous or changed video',()=>{
  near(locate(frame(),frame([[80,160]])),[80,160]);
  assert.throws(()=>locate(frame(),frame()),/unclear/);
  assert.throws(()=>locate(frame(),frame([[80,160],[200,500]])),/Ambiguous/);
  const changed=frame();
  changed.data.fill(70);
  assert.throws(()=>locate(frame(),changed),/Scene/);
});
test('finds the translucent pointer over dark, light and coloured pages',()=>{
  for (const colour of [[0,0,0],[255,255,255],[215,200,165],[44,44,46],[255,159,10],[0,40,50]]) {
    const paint=()=>colour;
    near(locate(frame([],paint),frame([[193,602]],paint)),[193,602]);
  }
  // Across an icon edge, half of the disk has the opposite contrast.
  const edge=x=>x<200?[250,250,250]:[10,10,10];
  near(locate(frame([],edge),frame([[200,400]],edge)),[200,400]);
});
test('compression noise and foreign objects are not a pointer',()=>{
  let seed=7;
  const noisy=f=>{for(let i=0;i<f.data.length;i++){seed=seed*1103515245+12345&0x7fffffff;f.data[i]=Math.max(0,Math.min(255,f.data[i]+(seed>>16)%7-3));}return f;};
  const paint=()=>[90,60,40];
  assert.throws(()=>locate(frame([],paint),noisy(frame([],paint))),/unclear/);
  near(locate(frame([],paint),noisy(frame([[120,300]],paint))),[120,300]);
  const object=frame();
  for(let y=300;y<320;y++) for(let x=100;x<120;x++) object.data.fill(255,(y*width+x)*4,(y*width+x)*4+3);
  assert.throws(()=>locate(frame(),object),/unclear/);
  // A pointer on its own shade of grey cannot be seen and must not be guessed.
  const grey=()=>[56,56,56];
  assert.throws(()=>locate(frame([],grey),frame([[200,400]],grey)),/unclear/);
});
test('diagonal and long moves stay bounded',()=>{
  assert.deepEqual(correction([50,500],[52,503]),null);
  assert.deepEqual(correction([50,500],[320,500]),[75,0]);
  assert.deepEqual(correction([150,715],[329,805]),[58,29]);
});
test('corrects acceleration error, no clicks',async()=>{
  let p=[60,730], count=0;
  const result=await aim([325,450],observer(async()=>count?frame([p]):frame(),{wait}),async(x,y)=>{
    assert.ok(Number.isInteger(x)&&Number.isInteger(y)&&Math.hypot(x,y)<76);
    count++;
    p=p.map((v,i)=>v+Math.round([x,y][i]*Math.hypot(x,y)*0.037));
  });
  assert.ok(count<=9 && result.at(-1).distance<=6);
});
test('waits for delayed video before accepting a position',async()=>{
  const frames=[frame(),frame([[80,300]]),frame([[110,300]]),frame([[140,300]]),frame([[140,300]])];
  const observe=observer(async()=>frames.shift(),{wait});
  await observe(true);
  near(await observe(false),[140,300]);
});
test('a known clean frame allows another aim while the pointer is visible',async()=>{
  const observe=observer(async()=>frame([[80,300]]),{base:frame(),wait});
  await observe(true);
  near(await observe(false),[80,300]);
});
test('searches a bounded number of times for a hidden pointer',async()=>{
  const moves=[];
  await assert.rejects(aim([300,700],observer(async()=>frame(),{wait}),async(...d)=>moves.push(d)),/unclear/);
  assert.equal(moves.length,4);
});
test('no retries on frozen frame or failed submission',async()=>{
  let n=0;
  await assert.rejects(aim([300,700],observer(async()=>n?frame([[80,200]]):frame(),{wait}),async()=>n++),/progress/);
  assert.equal(n,2);
  await assert.rejects(aim([300,700],observer(async()=>frame(),{wait}),async()=>{n++;throw Error('released');}),/released/);
  assert.equal(n,3);
});
test('invalid video or target sends nothing',async()=>{
  const unexpected=()=>assert.fail();
  await assert.rejects(aim([20,50],unexpected,unexpected),/outside/);
  await assert.rejects(aim([20,400],observer(async()=>({...frame(),width:388}),{wait}),unexpected),/resized/);
});
