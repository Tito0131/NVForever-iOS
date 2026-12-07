// Compare the existing NVForever coarse game-state digest. Node standard library only.
import {readFileSync} from 'node:fs';
function parseDigest(log,expectedTimes){
 const expected=expectedTimes.map(Number);
 if(!expected.length||expected.some((t,i)=>!Number.isFinite(t)||t<0||(i>0&&t<=expected[i-1])))throw Error("Expected strictly increasing finite checkpoint times");
 const rows=[];const rx=/\bgame digest t=([0-9]+(?:\.[0-9]+)?): cells ([0-9a-f]{16}) residents-high ([0-9a-f]{16}) triggers ([0-9]+) zone-levels ([0-9]+) onload ([0-9]+) end\s*$/;
 for(const line of log.split(/\r?\n/)){
  if(!/\bgame digest t=/.test(line))continue;
  const m=rx.exec(line);
  if(!m)throw Error("Malformed or missing-game digest: "+line.slice(0,200));
  rows.push({t:Number(m[1]),cells:m[2],high:m[3],triggers:BigInt(m[4]).toString(),zone_levels:BigInt(m[5]).toString(),onload:BigInt(m[6]).toString()});
 }
 if(rows.length!==expected.length||rows.some((r,i)=>r.t!==expected[i]))throw Error("Missing, duplicate, reordered or unexpected checkpoints");
 return rows;
}
function compareDigest(reference,candidate,times){
 const a=parseDigest(reference,times),b=parseDigest(candidate,times),differences=[];
 for(let i=0;i<a.length;i++)for(const key of ["cells","high","triggers","zone_levels","onload"])if(a[i][key]!==b[i][key])differences.push({time:a[i].t,field:key,reference:a[i][key],candidate:b[i][key]});
 return {passed:differences.length===0,checkpoints:a.length,fields_compared:a.length*5,differences,scope:"Coarse legacy game digest only; not full gameplay or replay parity."};
}
function selfTest(){
 let n=0;const ok=(v,msg)=>{n++;if(!v)throw Error(msg)};
 const line=(t,c="0000000000000001",h="0000000000000002",tr=4,z=1,o=30)=>`INFO game digest t=${t}: cells ${c} residents-high ${h} triggers ${tr} zone-levels ${z} onload ${o} end`;
 const a=line(5)+"\n"+line(10);
 ok(compareDigest(a,a,[5,10]).passed,"same");
 ok(compareDigest(a,a,[5,10]).fields_compared===10,"field count");
 for(const [field,changed] of Object.entries({cells:line(10,"0000000000000003"),high:line(10,undefined,"0000000000000003"),triggers:line(10,undefined,undefined,5),zone_levels:line(10,undefined,undefined,undefined,4),onload:line(10,undefined,undefined,undefined,undefined,300)})){
  const r=compareDigest(a,line(5)+"\n"+changed,[5,10]);ok(!r.passed&&r.differences.length===1&&r.differences[0].field===field,field);
 }
 for(const x of ["",line(5),line(5)+"\n"+line(5),line(10)+"\n"+line(5),a+"\n"+line(15),line(5)+"\nINFO game digest t=10: no game running",a.replace("onload 30 end","onload 30 end junk"),a.replace("0000000000000001","invalid")]){
  let bad=false;try{compareDigest(a,x,[5,10])}catch{bad=true}ok(bad,"reject incomplete/malformed");
 }
 for(const t of [[],[10,5],[5,5],[NaN],[Infinity],[-1]]){let bad=false;try{parseDigest(a,t)}catch{bad=true}ok(bad,"invalid schedule");}
 const large=line(5,undefined,undefined,"9007199254740993");ok(parseDigest(large,[5])[0].triggers==="9007199254740993","integer precision");
 return n;
}
if(process.argv[2]==='--self-test'){console.log('Passed '+selfTest()+' assertions');}else{const [a,b,times]=process.argv.slice(2);if(!a||!b||!times||times.split(',').some(t=>!t.trim()))throw Error('Usage: node platinum-stage0-parity.mjs REFERENCE_LOG CANDIDATE_LOG 5,10,20');const result=compareDigest(readFileSync(a,'utf8'),readFileSync(b,'utf8'),times.split(','));console.log(JSON.stringify(result,null,2));if(!result.passed)process.exitCode=1;}
