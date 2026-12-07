// Stage 0 offline schema-3 reducer. Node.js standard library only.
import { readFileSync } from 'node:fs';
function summarize(log,from=0,to=Infinity,state="Playing"){
 const num=v=>{if(typeof v!=="string")return null;if(v.startsWith("Some(")&&v.endsWith(")"))v=v.slice(5,-1);return /^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$/.test(v)&&Number.isFinite(Number(v))?Number(v):null};
 const f=(s,k)=>new RegExp("(?:^|\\s)"+k+"=([^\\s]+)").exec(s)?.[1];
 const unwrap=v=>v?.startsWith("Some(")&&v.endsWith(")")?v.slice(5,-1):v==="None"?null:v??null;
 const integer=v=>Number.isSafeInteger(v)&&v>=0;
 if(!Number.isFinite(from)||from<0||!(to>=from)||typeof state!=="string"||!state)throw Error("Invalid selection");
 const windows=[],headers={};let w=null,inEvents=false;
 for(const raw of log.split(/\r?\n/)){const s=raw.trim();
  if(s.startsWith("Platinum Engine ")){if(headers.version!==undefined)throw Error("Multiple sessions; split logs");headers.version=s.slice(16);}
  if(s.startsWith("Diagnostics schema ")){if(headers.schema!==undefined)throw Error("Repeated schema header");headers.schema=s.slice(19);}
  if(s.startsWith("Build identity: ")){if(headers.build!==undefined)throw Error("Repeated build identity");headers.build=s.slice(16);}
  if(s.startsWith("hardware model="))headers.hardware=s;
  if(s.startsWith("benchmark="))headers.benchmark=s;
  if(/^unix_ms=\d+ elapsed_s=/.test(s)){
   w={gpu:Object.create(null)};inEvents=false;for(const k of ["elapsed_s","FPS","frames","p50_ms","p95_ms","p99_ms","peak_ms","process_cpu_ms_per_frame","thermal","headroom_MiB"])w[k]=num(f(s,k));w.state=unwrap(f(s,"state"));w.display=f(s,"display")??null;w.requested_cap=num(f(s,"cap"));const miss=/(?:^|\s)>25ms=(\d+)\/(\d+)(?:\s|$)/.exec(s);w.miss25=miss&&num(miss[2])===w.frames&&num(miss[1])<=w.frames?num(miss[1]):null;windows.push(w);continue;
  }
  if(!w)continue;
  if(s.startsWith("Engine events (runtime log; asynchronously collected):")){inEvents=true;continue;}
  if(inEvents)continue;
  if(s.startsWith("main_thread_cpu_ms_per_frame="))for(const k of ["main_thread_cpu_ms_per_frame","avg_occupied_cpu_cores","peak_rss_MiB"])w[k]=num(f(s,k));
  if(s.startsWith("effective_cap="))w.effective_cap=num(f(s,"effective_cap"));
  if(s.startsWith("graphics_requested_snapshot="))w.graphics=s.startsWith("graphics_requested_snapshot=Some(")?s:null;
  if(s.startsWith("renderer requested="))w.renderer=s.includes(" render_world=Some(")&&s.includes(" effective=Some(")?s:null;
  if(s.startsWith("stream_context "))for(const k of ["interior","settled"])w[k]=f(s,k)??null;
  if(s.startsWith("camera_window "))for(const k of ["skyward_frames","camera_samples"])w[k]=num(f(s,k));
  if(s.startsWith("thermal_policy "))w.thermal_transitions=num(f(s,"observed_transitions"));
  if(s.startsWith("frame_budget_misses "))for(const k of ["state_changes","writer_drops","writer_errors","sampled"])w[k]=num(f(s,k));
  if(s.startsWith("profile_schema="))w.missed_records=num(f(s,"missed_records"));
  if(s.startsWith("native_metal_gpu ")){const scope=f(s,"scope"),kind=f(s,"kind");if(scope&&kind)w.gpu[scope+"/"+kind]=Object.fromEntries(["valid_cb","invalid_cb","sum_us","pending_cb"].map(k=>[k,num(f(s,k))]));}
  if(s.startsWith("native_metal_commits "))w.commits=Object.fromEntries(["cumulative_user","wait","empty_signal","present","idle"].map(k=>[k,num(f(s,k))]));
  if(s.startsWith("native_metal_attachments ")){w.attachmentsEnabled=f(s,"enabled")==="true";w.attachments=Object.fromEntries(["cumulative_render_pass_begins","load","clear","dontcare","store","discard","resolve"].map(k=>[k,num(f(s,k))]));}
 }
 if(headers.schema!=="3"||!headers.build||!headers.version)throw Error("Expected single schema-3 report with build identity");
 if(!windows.length)throw Error("No frame headers");
 for(let i=0;i<windows.length;i++){const x=windows[i];if(x.elapsed_s===null||x.elapsed_s<0||(i&&x.elapsed_s<=windows[i-1].elapsed_s))throw Error("Non-monotonic session");
  x.completeContext=[0,1,2,3].includes(x.thermal)&&integer(x.effective_cap)&&x.effective_cap>0&&/^[1-9]\d*x[1-9]\d*$/.test(x.display??"")&&["true","false"].includes(x.interior)&&x.settled==="true"&&!!x.graphics&&!!x.renderer&&integer(x.thermal_transitions)&&integer(x.writer_drops)&&integer(x.writer_errors);
  x.condition=JSON.stringify([x.thermal,x.effective_cap??null,x.display,x.interior??null,x.settled??null,x.graphics??null,x.renderer??null]);}
 const exclusions={outside_range:0,wrong_state:0,incomplete_frame_samples:0,unsettled_or_unknown:0,invalid_frame_statistics:0};
 const selected=windows.filter(x=>{let reason;if(x.elapsed_s<from||x.elapsed_s>to)reason="outside_range";else if(x.state!==state)reason="wrong_state";else if(!integer(x.frames)||x.frames===0||x.sampled!==x.frames||x.state_changes!==0)reason="incomplete_frame_samples";else if(x.settled!=="true")reason="unsettled_or_unknown";else if(!(x.FPS>0)||![x.p50_ms,x.p95_ms,x.p99_ms,x.peak_ms].every(v=>v!==null&&v>=0)||x.p50_ms>x.p95_ms||x.p95_ms>x.p99_ms||x.p99_ms>x.peak_ms)reason="invalid_frame_statistics";if(reason){exclusions[reason]++;return false;}return true;});
 function groupSummary(rows){
  let frames=0,seconds=0,miss25=0,missFrames=0;for(const x of rows){frames+=x.frames;seconds+=x.frames/x.FPS;if(integer(x.miss25)){miss25+=x.miss25;missFrames+=x.frames;}}
  const metrics={};for(const k of ["p50_ms","p95_ms","p99_ms","peak_ms","main_thread_cpu_ms_per_frame","process_cpu_ms_per_frame","headroom_MiB","peak_rss_MiB"]){let n=0,sum=0,weighted=0,weight=0,min=Infinity,max=-Infinity;for(const x of rows){const v=x[k];if(typeof v==="number"&&Number.isFinite(v)&&v>=0){n++;sum+=v;weighted+=v*x.frames;weight+=x.frames;min=Math.min(min,v);max=Math.max(max,v);}}metrics[k]={windows:n,min:n?min:null,max:n?max:null,mean_of_window_values:n?sum/n:null};if(k.endsWith("cpu_ms_per_frame")){metrics[k].frame_weighted_mean=weight?weighted/weight:null;metrics[k].covered_frames=weight;}}
  return {windows:rows.length,frames,approx_seconds:seconds,approx_fps:seconds?frames/seconds:null,over25ms:{frames:miss25,covered_frames:missFrames,fraction:missFrames?miss25/missFrames:null},metrics};
 }
 const grouped=new Map();for(const x of selected){const rows=grouped.get(x.condition)??[];rows.push(x);grouped.set(x.condition,rows);}
 const gpu=Object.create(null),metal=Object.create(null),pairs={accepted:0,rejected:0};const chosen=new Set(selected);
 const add=(into,key,a,b,fields)=>{if(!a||!b||fields.some(k=>!integer(a[k])||!integer(b[k])||b[k]<a[k]))return;const d=into[key]??{intervals:0};if(fields.some(k=>!integer((d[k]??0)+(b[k]-a[k]))))throw Error("Counter sum outside safe integer range");for(const k of fields)d[k]=(d[k]??0)+(b[k]-a[k]);d.intervals++;into[key]=d;};
 for(let i=1;i<windows.length;i++){const a=windows[i-1],b=windows[i];if(!chosen.has(a)||!chosen.has(b))continue;
  if(!a.completeContext||!b.completeContext||a.condition!==b.condition||b.elapsed_s-a.elapsed_s>8||b.writer_drops!==a.writer_drops||b.writer_errors!==a.writer_errors||a.thermal_transitions!==b.thermal_transitions){pairs.rejected++;continue;}
  pairs.accepted++;for(const k of Object.keys(b.gpu))add(gpu,k,a.gpu[k],b.gpu[k],["valid_cb","invalid_cb","sum_us"]);
  add(metal,"commits",a.commits,b.commits,["cumulative_user","wait","empty_signal","present","idle"]);if(a.attachmentsEnabled&&b.attachmentsEnabled)add(metal,"attachments",a.attachments,b.attachments,["cumulative_render_pass_begins","load","clear","dontcare","store","discard","resolve"]);
 }
 for(const d of Object.values(gpu))d.mean_us_per_valid_command_buffer=d.valid_cb?d.sum_us/d.valid_cb:null;
 const cameraGroups=[];for(const [k,rows] of grouped){for(const [label,predicate] of [["skyward_90pct",x=>x.skyward_frames/x.camera_samples>=.9],["no_skyward",x=>x.skyward_frames===0]]){const subset=rows.filter(x=>integer(x.skyward_frames)&&integer(x.camera_samples)&&x.camera_samples>0&&x.skyward_frames<=x.camera_samples&&predicate(x));if(subset.length)cameraGroups.push({condition:JSON.parse(k),context_complete:subset.every(x=>x.completeContext),camera:label,...groupSummary(subset)});}}
 return {headers,selection:{from,to:Number.isFinite(to)?to:null,state,settled_required:true},total_windows:windows.length,selected_windows:selected.length,excluded_windows:windows.length-selected.length,exclusions,descriptive_summary_not_controlled:groupSummary(selected),conditions:[...grouped].map(([k,rows])=>({condition:JSON.parse(k),context_complete:rows.every(x=>x.completeContext),...groupSummary(rows)})),camera_groups:cameraGroups,window_records:selected.map(x=>({elapsed_s:x.elapsed_s,FPS:x.FPS,p95_ms:x.p95_ms,thermal:x.thermal,cap:x.effective_cap??null,skyward_frames:x.skyward_frames??null,camera_samples:x.camera_samples??null})),adjacent_pairs:pairs,gpu_command_buffer_deltas:gpu,metal_operation_deltas:metal,warnings:["End-of-window state/settings/thermal are not proof of constant conditions throughout a window; external scene notes and matched test protocol required.","Frame quantiles are window statistics, not pooled session quantiles; approximate FPS uses rounded window FPS.","Aggregate process CPU is not main critical path. Present calls are not displayed FPS.","GPU samples are command-buffer durations, not frame GPU time, utilization or exclusive pass cost; completion may lag.","Counter pairs exclude unknown context, visible settings/thermal changes, gaps and report drops; missing values are not zero. Aggregated deltas may span different conditions and counter families may cover different intervals; do not divide unrelated totals.","Final buffered writes may not be represented in a diagnostic export."]};
}
function selfTest(){
 const hdr="Platinum Engine 0.0.38\nDiagnostics schema 3\nBuild identity: test\n";
 const win=(t,frames,fps,v,us,state="Playing",changes=0,drops=0,thermal=0,cap=60)=>`unix_ms=1 elapsed_s=${t} state=Some(${state}) FPS=${fps} frames=${frames} p50_ms=20 p95_ms=28 p99_ms=30 peak_ms=40 >25ms=2/${frames} display=2868x1320 headroom_MiB=2000 process_cpu_ms_per_frame=Some(22.5) thermal=Some(${thermal}) cap=Some(60)\nmain_thread_cpu_ms_per_frame=Some(6.0) avg_occupied_cpu_cores=Some(1.1) peak_rss_MiB=Some(3000)\neffective_cap=Some(${cap}) active_3d_cameras=1\nthermal_policy observed_transitions=0\ncamera_window skyward_frames=0 camera_samples=${frames}\nstream_context interior=false settled=true\ngraphics_requested_snapshot=Some(Graphics { screen_aa: Off })\nrenderer requested=Some(X) effective=Some(X) render_world=Some(X)\nframe_budget_misses thresholds_ms=[8.33,11.11,16.67,25,33.33,50,100] counts=[1,1,1,1,0,0,0] sampled=${frames} state_changes=${changes} writer_drops=${drops} writer_errors=0\nnative_metal_gpu scope=render_graph kind=other_unknown valid_cb=${v} invalid_cb=0 sum_us=${us} max_us=5000 pending_cb=0 mean_us=None\n`;
 let checks=0;const assert=(v,m)=>{checks++;if(!v)throw Error(m)};
 const a=win(5,200,40,100,100000),b=win(10,250,50,103,115000),c=win(15,125,25,105,120000,"Menu"),d=win(20,200,40,109,130000,"Playing",1),e=win(25,200,40,110,135000,"Playing",0,1);
 const r=summarize(hdr+a+b+c+d+e,0,20);assert(r.selected_windows===2,"wrapped state");assert(r.descriptive_summary_not_controlled.approx_fps===45,"weighted FPS");assert(r.gpu_command_buffer_deltas["render_graph/other_unknown"].valid_cb===3,"delta");assert(r.gpu_command_buffer_deltas["render_graph/other_unknown"].mean_us_per_valid_command_buffer===5000,"mean");assert(r.descriptive_summary_not_controlled.metrics.main_thread_cpu_ms_per_frame.min===6,"CPU");assert(r.descriptive_summary_not_controlled.metrics.process_cpu_ms_per_frame.max===22.5,"process CPU");assert(summarize(hdr+a+b+c+d+e,11,30).selected_windows===1,"state transition");assert(summarize(hdr+a+b,0,4).descriptive_summary_not_controlled.approx_fps===null,"empty");
 for(const [x,msg] of [[win(10,200,40,1,1),"reset"],[win(10,200,40,103,115000,"Playing",0,1),"drops"],[win(20,200,40,103,115000),"gap"],[win(10,200,40,103,115000,"Playing",0,0,1),"thermal"],[win(10,200,40,103,115000,"Playing",0,0,0,45),"cap"],[b.replace("observed_transitions=0","observed_transitions=1"),"transition"],[b.replace("thermal_policy observed_transitions=0\n",""),"missing transition"],[b.replace("graphics_requested_snapshot=Some(Graphics { screen_aa: Off })\n",""),"missing graphics"],[b.replace("render_world=Some(X)","render_world=None"),"missing renderer"],[b.replace("thermal=Some(0)","thermal=Some(0"),"malformed option"],[b.replace("writer_errors=0","writer_errors=None"),"missing error"]])assert(Object.keys(summarize(hdr+a+x).gpu_command_buffer_deltas).length===0,msg);
 assert(summarize(hdr+a+b.replace("sampled=250","sampled=249")).selected_windows===1,"sample mismatch");
 assert(summarize(hdr+a+b.replace("Some(Playing)","Playing")).selected_windows===2,"unwrapped");
 assert(summarize(hdr+a+b.replace("thermal=Some(0)","thermal=None")).conditions.length===2,"missing thermal distinct");
 assert(summarize(hdr+a+b.replace("settled=true","settled=false")).selected_windows===1,"unsettled");
 assert(summarize(hdr+a+b.replace("settled=true","")).selected_windows===1,"unknown settled");
 assert(summarize(hdr+a+b.replace("p95_ms=28","p95_ms=18")).selected_windows===1,"bad quantiles");
 assert(summarize(hdr+a+b.replace("frames=250","frames=250.5")).selected_windows===1,"fractional frames");
 const weighted=summarize(hdr+a+b.replace("Some(6.0)","Some(8.0)")).descriptive_summary_not_controlled;assert(Math.abs(weighted.metrics.main_thread_cpu_ms_per_frame.frame_weighted_mean-3200/450)<1e-9,"frame weighted CPU");assert(weighted.over25ms.frames===4&&weighted.over25ms.covered_frames===450,"slow frames");
 assert(summarize(hdr+a+b.replace("skyward_frames=0","skyward_frames=250")).camera_groups.length===2,"camera grouping");
 assert(summarize(hdr+a+b.replace("skyward_frames=0","skyward_frames=251")).camera_groups.length===1,"invalid sky count");
 assert(summarize(hdr+a+b+"Engine events (runtime log; asynchronously collected):\nstream_context interior=true settled=false\n").selected_windows===2,"ignore embedded runtime events");
 const hi=Number.MAX_SAFE_INTEGER;const near=summarize(hdr+win(5,200,40,hi-3,hi-3)+win(10,200,40,hi-1,hi-1)+win(15,200,40,hi,hi));assert(near.gpu_command_buffer_deltas["render_graph/other_unknown"].valid_cb===3&&near.gpu_command_buffer_deltas["render_graph/other_unknown"].sum_us===3,"large cumulative counter precision");
 for(const x of [hdr,hdr+a+hdr+b,hdr+b+a,"unknown"]){let bad=false;try{summarize(x)}catch{bad=true}assert(bad,"malformed");}return checks;
}
if(process.argv[2]==='--self-test'){console.log('Passed '+selfTest()+' assertions');}else{const [file,from='0',to='Infinity',state='Playing']=process.argv.slice(2);if(!file||!from.trim()||!to.trim())throw Error('Usage: node platinum-stage0-report.mjs LOG [from_s] [to_s] [state]');console.log(JSON.stringify(summarize(readFileSync(file,'utf8'),Number(from),Number(to),state),null,2));}
