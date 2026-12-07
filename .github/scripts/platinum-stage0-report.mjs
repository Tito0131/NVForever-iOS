// Stage 0 offline schema-3 reducer. Node.js standard library only.
import { readFileSync } from 'node:fs';
function summarize(log,from=0,to=Infinity,state="Playing"){
 const num=v=>{if(v==null)return null;const m=/^(?:Some\()?([+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?)(?:\))?$/.exec(v);return m&&Number.isFinite(Number(m[1]))?Number(m[1]):null};
 const f=(s,k)=>new RegExp("(?:^|\\s)"+k+"=([^\\s]+)").exec(s)?.[1];
 const unwrap=v=>v?.startsWith("Some(")&&v.endsWith(")")?v.slice(5,-1):v==="None"?null:v??null;
 const windows=[],headers={};let w=null;
 for(const raw of log.split(/\r?\n/)){const s=raw.trim();
  if(s.startsWith("Platinum Engine ")){if(headers.version!==undefined)throw Error("Multiple sessions; split logs");headers.version=s.slice(16);}
  if(s.startsWith("Build identity: "))headers.build=s.slice(16);
  if(s.startsWith("Diagnostics schema "))headers.schema=s.slice(19);
  if(s.startsWith("hardware model="))headers.hardware=s;
  if(s.startsWith("benchmark="))headers.benchmark=s;
  if(/^unix_ms=\d+ elapsed_s=/.test(s)){
   w={gpu:{},events:[],condition:null};for(const k of ["elapsed_s","FPS","frames","p50_ms","p95_ms","p99_ms","peak_ms","process_cpu_ms_per_frame","thermal","headroom_MiB"])w[k]=num(f(s,k));w.state=unwrap(f(s,"state"));w.display=f(s,"display")??null;w.requested_cap=num(f(s,"cap"));windows.push(w);continue;
  }
  if(!w)continue;
  if(s.startsWith("main_thread_cpu_ms_per_frame="))for(const k of ["main_thread_cpu_ms_per_frame","avg_occupied_cpu_cores","peak_rss_MiB"])w[k]=num(f(s,k));
  if(s.startsWith("effective_cap="))w.effective_cap=num(f(s,"effective_cap"));
  if(s.startsWith("graphics_requested_snapshot="))w.graphics=s;
  if(s.startsWith("renderer requested="))w.renderer=s;
  if(s.startsWith("stream_context "))for(const k of ["interior","settled"])w[k]=f(s,k)??null;
  if(s.startsWith("camera_window "))for(const k of ["skyward_frames","camera_samples"])w[k]=num(f(s,k));
  if(s.startsWith("thermal_policy ")){w.thermal_transitions=num(f(s,"observed_transitions"));}
  if(s.startsWith("frame_budget_misses "))for(const k of ["state_changes","writer_drops","writer_errors","sampled"])w[k]=num(f(s,k));
  if(s.startsWith("profile_schema="))w.missed_records=num(f(s,"missed_records"));
  if(s.startsWith("native_metal_gpu ")){const scope=f(s,"scope"),kind=f(s,"kind");if(scope&&kind)w.gpu[scope+"/"+kind]=Object.fromEntries(["valid_cb","invalid_cb","sum_us","pending_cb"].map(k=>[k,num(f(s,k))]));}
  if(s.startsWith("native_metal_commits "))w.commits=Object.fromEntries(["cumulative_user","wait","empty_signal","present","idle"].map(k=>[k,num(f(s,k))]));
  if(s.startsWith("native_metal_attachments "))w.attachments=Object.fromEntries(["cumulative_render_pass_begins","load","clear","dontcare","store","discard","resolve"].map(k=>[k,num(f(s,k))]));
 }
 if(headers.schema!=="3"||!headers.build||!headers.version)throw Error("Expected single schema-3 report with build identity");
 if(!windows.length)throw Error("No frame headers");
 for(let i=0;i<windows.length;i++){const x=windows[i];if(x.elapsed_s===null||(i&&x.elapsed_s<=windows[i-1].elapsed_s))throw Error("Non-monotonic session");x.condition=JSON.stringify([x.thermal,x.effective_cap??null,x.display,x.interior??null,x.settled??null,x.graphics??null,x.renderer??null]);}
 const selected=windows.filter(x=>x.elapsed_s>=from&&x.elapsed_s<=to&&x.state===state&&x.frames>0&&x.FPS>0&&x.state_changes===0&&x.sampled===x.frames);
 function groupSummary(rows){
  let frames=0,seconds=0;for(const x of rows){frames+=x.frames;seconds+=x.frames/x.FPS;}
  const metrics={};for(const k of ["p50_ms","p95_ms","p99_ms","peak_ms","main_thread_cpu_ms_per_frame","process_cpu_ms_per_frame","headroom_MiB","peak_rss_MiB"]){const v=rows.map(x=>x[k]).filter(x=>typeof x==="number"&&Number.isFinite(x));metrics[k]={windows:v.length,min:v.length?Math.min(...v):null,max:v.length?Math.max(...v):null,mean_of_window_values:v.length?v.reduce((a,b)=>a+b,0)/v.length:null};}
  return {windows:rows.length,frames,approx_seconds:seconds,approx_fps:seconds?frames/seconds:null,metrics};
 }
 const grouped=new Map();for(const x of selected){const rows=grouped.get(x.condition)??[];rows.push(x);grouped.set(x.condition,rows);}
 const gpu={},metal={},pairs={accepted:0,rejected:0};const chosen=new Set(selected);
 const add=(into,key,a,b,fields)=>{if(!a||!b||fields.some(k=>!Number.isSafeInteger(a[k])||!Number.isSafeInteger(b[k])||a[k]<0||b[k]<a[k]))return;const d=into[key]??={intervals:0};for(const k of fields)d[k]=(d[k]??0)+b[k]-a[k];d.intervals++;};
 for(let i=1;i<windows.length;i++){const a=windows[i-1],b=windows[i];if(!chosen.has(a)||!chosen.has(b))continue;
  if(a.condition!==b.condition||b.elapsed_s-a.elapsed_s>8||a.writer_drops==null||b.writer_drops!==a.writer_drops||a.writer_errors==null||b.writer_errors!==a.writer_errors||a.thermal_transitions!==b.thermal_transitions){pairs.rejected++;continue;}
  pairs.accepted++;for(const k of Object.keys(b.gpu))add(gpu,k,a.gpu[k],b.gpu[k],["valid_cb","invalid_cb","sum_us"]);
  add(metal,"commits",a.commits,b.commits,["cumulative_user","wait","empty_signal","present","idle"]);add(metal,"attachments",a.attachments,b.attachments,["cumulative_render_pass_begins","load","clear","dontcare","store","discard","resolve"]);
 }
 for(const d of Object.values(gpu))d.mean_us_per_valid_command_buffer=d.valid_cb?d.sum_us/d.valid_cb:null;
 return {headers,selection:{from,to:Number.isFinite(to)?to:null,state},total_windows:windows.length,selected_windows:selected.length,excluded_windows:windows.length-selected.length,descriptive_summary_not_controlled:groupSummary(selected),conditions:[...grouped].map(([k,rows])=>({condition:JSON.parse(k),...groupSummary(rows)})),window_records:selected.map(x=>({elapsed_s:x.elapsed_s,FPS:x.FPS,p95_ms:x.p95_ms,thermal:x.thermal,cap:x.effective_cap??null,skyward_frames:x.skyward_frames??null,camera_samples:x.camera_samples??null})),adjacent_pairs:pairs,gpu_command_buffer_deltas:gpu,metal_operation_deltas:metal,warnings:["End-of-window state/settings/thermal are not proof of constant conditions throughout a window; external scene notes and matched test protocol required.","Frame quantiles are window statistics, not pooled session quantiles; approximate FPS uses rounded window FPS.","Aggregate process CPU is not main critical path. Present calls are not displayed FPS.","GPU samples are command-buffer durations, not frame GPU time, utilization or exclusive pass cost; completion may lag.","Counter pairs exclude visible settings/thermal changes, gaps and report drops; missing values are not zero."]};
}
function selfTest(){
 const hdr="Platinum Engine 0.0.38\nDiagnostics schema 3\nBuild identity: test\n";
 const win=(t,frames,fps,v,us,state="Playing",changes=0,drops=0,thermal=0,cap=60)=>`unix_ms=1 elapsed_s=${t} state=Some(${state}) FPS=${fps} frames=${frames} p50_ms=20 p95_ms=28 p99_ms=30 peak_ms=40 display=2868x1320 headroom_MiB=2000 process_cpu_ms_per_frame=Some(22.5) thermal=Some(${thermal}) cap=Some(60)\nmain_thread_cpu_ms_per_frame=Some(6.0) avg_occupied_cpu_cores=Some(1.1) peak_rss_MiB=Some(3000)\neffective_cap=Some(${cap}) active_3d_cameras=1\nframe_budget_misses thresholds_ms=[8.33,11.11,16.67,25,33.33,50,100] counts=[1,1,1,1,0,0,0] sampled=${frames} state_changes=${changes} writer_drops=${drops} writer_errors=0\nnative_metal_gpu scope=render_graph kind=other_unknown valid_cb=${v} invalid_cb=0 sum_us=${us} max_us=5000 pending_cb=0 mean_us=None\n`;
 let checks=0;const assert=(v,m)=>{checks++;if(!v)throw Error(m)};
 const a=win(5,200,40,100,100000),b=win(10,250,50,103,115000),c=win(15,125,25,105,120000,"Menu"),d=win(20,200,40,109,130000,"Playing",1),e=win(25,200,40,110,135000,"Playing",0,1);
 const r=summarize(hdr+a+b+c+d+e,0,20);assert(r.selected_windows===2,"wrapped state");assert(r.descriptive_summary_not_controlled.approx_fps===45,"weighted FPS");assert(r.gpu_command_buffer_deltas["render_graph/other_unknown"].valid_cb===3,"delta");assert(r.gpu_command_buffer_deltas["render_graph/other_unknown"].mean_us_per_valid_command_buffer===5000,"mean");assert(r.descriptive_summary_not_controlled.metrics.main_thread_cpu_ms_per_frame.min===6,"CPU");assert(r.descriptive_summary_not_controlled.metrics.process_cpu_ms_per_frame.max===22.5,"process CPU");assert(summarize(hdr+a+b+c+d+e,11,30).selected_windows===1,"state transition");assert(summarize(hdr+a+b,0,4).descriptive_summary_not_controlled.approx_fps===null,"empty");
 for(const [x,msg] of [[win(10,200,40,1,1),"reset"],[win(10,200,40,103,115000,"Playing",0,1),"drops"],[win(20,200,40,103,115000),"gap"],[win(10,200,40,103,115000,"Playing",0,0,1),"thermal"],[win(10,200,40,103,115000,"Playing",0,0,0,45),"cap"]])assert(Object.keys(summarize(hdr+a+x).gpu_command_buffer_deltas).length===0,msg);
 assert(summarize(hdr+a+b.replace("sampled=250","sampled=249")).selected_windows===1,"sample mismatch");
 assert(summarize(hdr+a+b.replace("Some(Playing)","Playing")).selected_windows===2,"unwrapped");
 assert(summarize(hdr+a+b.replace("thermal=Some(0)","thermal=None")).conditions.length===2,"missing thermal distinct");
 for(const x of [hdr,hdr+a+hdr+b,hdr+b+a,"unknown"]){let bad=false;try{summarize(x)}catch{bad=true}assert(bad,"malformed");}return checks;
}
if(process.argv[2]==='--self-test'){console.log('Passed '+selfTest()+' assertions');}else{const [file,from='0',to='Infinity',state='Playing']=process.argv.slice(2);if(!file||!Number.isFinite(Number(from))||Number(from)<0||!(Number(to)>=Number(from)))throw Error('Usage: node platinum-stage0-report.mjs LOG [from_s] [to_s] [state]');console.log(JSON.stringify(summarize(readFileSync(file,'utf8'),Number(from),Number(to),state),null,2));}
