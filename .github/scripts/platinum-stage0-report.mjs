// Stage 0 offline diagnostic reducer. Node.js standard library only.
import { readFileSync } from 'node:fs';
function summarize(log, from=0, to=Infinity, state="Playing") {
  const number = x => {
    if (x === undefined || x === "None" || x === "NaN") return null;
    const m = /^(?:Some\()?([+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?)(?:\))?$/.exec(x);
    return m && Number.isFinite(Number(m[1])) ? Number(m[1]) : null;
  };
  const field = (s,k) => new RegExp("(?:^|\\s)"+k+"=([^\\s]+)").exec(s)?.[1];
  const windows=[], headers={}; let w=null;
  const keys=["elapsed_s","FPS","frames","p50_ms","p95_ms","p99_ms","peak_ms","process_cpu_ms_per_frame","thermal","headroom_MiB"];
  for(const raw of log.split(/\r?\n/)){
    const s=raw.trim();
    if(s.startsWith("Platinum Engine ")){if(headers.version!==undefined)throw Error("Multiple session headers: split logs before analysis");headers.version=s.slice(16); }
    if(s.startsWith("Build identity: "))headers.build=s.slice(16);
    if(s.startsWith("Diagnostics schema "))headers.schema=s.slice(19);
    if(s.startsWith("hardware model="))headers.hardware=s;
    if(s.startsWith("benchmark="))headers.benchmark=s;
    if(/^unix_ms=\d+ elapsed_s=/.test(s)){
      w={};for(const k of keys)w[k]=number(field(s,k));
      w.state=field(s,"state")??null;w.display=field(s,"display")??null;w.requested_cap=number(field(s,"cap"));w.gpu={};windows.push(w);continue;
    }
    if(!w)continue;
    if(s.startsWith("main_thread_cpu_ms_per_frame="))for(const k of ["main_thread_cpu_ms_per_frame","avg_occupied_cpu_cores","peak_rss_MiB"])w[k]=number(field(s,k));
    if(s.startsWith("effective_cap="))w.effective_cap=number(field(s,"effective_cap"));
    if(s.startsWith("graphics_requested_snapshot="))w.graphics=s;
    if(s.startsWith("stream_context "))for(const k of ["interior","settled"])w[k]=field(s,k)??null;
    if(s.startsWith("frame_budget_misses "))for(const k of ["state_changes","writer_drops","writer_errors","sampled"])w[k]=number(field(s,k));
    if(s.startsWith("native_metal_gpu ")){
      const scope=field(s,"scope"),kind=field(s,"kind");
      if(scope&&kind)w.gpu[scope+"/"+kind]=Object.fromEntries(["valid_cb","invalid_cb","sum_us","pending_cb"].map(k=>[k,number(field(s,k))]));
    }
  }
  if(headers.schema!=="3"||!headers.build||!headers.version)throw Error("Expected a single schema-3 report with build identity");
  if(!windows.length)throw Error("No complete window headers");
  for(let i=1;i<windows.length;i++)if(windows[i].elapsed_s===null||windows[i-1].elapsed_s===null||windows[i].elapsed_s<=windows[i-1].elapsed_s)throw Error("Non-monotonic session: split logs");
  const selected=windows.filter(x=>x.elapsed_s!==null&&x.elapsed_s>=from&&x.elapsed_s<=to&&x.state===state&&x.frames>0&&x.FPS>0&&x.state_changes===0&&x.sampled===x.frames);
  const metrics={};for(const k of ["p50_ms","p95_ms","p99_ms","peak_ms","main_thread_cpu_ms_per_frame","process_cpu_ms_per_frame","headroom_MiB","peak_rss_MiB"]){
    const v=selected.map(x=>x[k]).filter(x=>typeof x==="number"&&Number.isFinite(x));metrics[k]={windows:v.length,min:v.length?Math.min(...v):null,max:v.length?Math.max(...v):null,mean_of_window_values:v.length?v.reduce((a,b)=>a+b,0)/v.length:null};
  }
  const groups={};let frames=0,seconds=0;
  for(const x of selected){frames+=x.frames;seconds+=x.frames/x.FPS;const k=JSON.stringify([x.thermal,x.effective_cap??null,x.display,x.interior??null,x.settled??null,x.graphics??null]);groups[k]=(groups[k]??0)+1;}
  const deltas={};let gpuPairs=0;const selectedSet=new Set(selected);
  for(let i=1;i<windows.length;i++){
    const a=windows[i-1],b=windows[i];if(!selectedSet.has(a)||!selectedSet.has(b)||b.elapsed_s-a.elapsed_s>8||a.writer_drops!==b.writer_drops||a.writer_errors!==b.writer_errors)continue;
    gpuPairs++;
    for(const k of Object.keys(b.gpu)){
      const x=a.gpu[k],y=b.gpu[k];if(!x||["valid_cb","invalid_cb","sum_us"].some(f=>x[f]===null||y[f]===null||y[f]<x[f]))continue;
      const d=deltas[k]??={valid_cb:0,invalid_cb:0,sum_us:0,intervals:0};for(const f of ["valid_cb","invalid_cb","sum_us"])d[f]+=y[f]-x[f];d.intervals++;
    }
  }
  for(const d of Object.values(deltas))d.mean_us_per_valid_command_buffer=d.valid_cb?d.sum_us/d.valid_cb:null;
  return {headers,selection:{from,to:Number.isFinite(to)?to:null,state},total_windows:windows.length,selected_windows:selected.length,excluded_windows:windows.length-selected.length,frames,approx_seconds_from_rounded_window_fps:seconds,approx_fps:seconds?frames/seconds:null,metrics,conditions: Object.entries(groups).map(([k,count])=>({condition:JSON.parse(k),count})),gpu_adjacent_window_pairs:gpuPairs,gpu_command_buffer_deltas:deltas,warnings:["Frame interval quantiles are window statistics; do not combine into session quantiles.","Aggregate process CPU is not CPU critical-path duration. Present calls are not displayed FPS.","GPU deltas are sampled command-buffer durations, not frame time, utilization, or exclusive pass cost; completions can lag.","A fixed scene, save, settings, thermal state and explicit operator notes are required for controlled comparisons.","Selection excludes mixed-state and frame-sample-mismatch windows; missing counters are not zero."]};
}
function selfTest(){
 const hdr="Platinum Engine 0.0.38\nDiagnostics schema 3\nBuild identity: test\n";
 const win=(t,frames,fps,v,us,state="Playing",changes=0,drops=0)=>`unix_ms=1 elapsed_s=${t} state=${state} FPS=${fps} frames=${frames} p50_ms=20 p95_ms=28 p99_ms=30 peak_ms=40 >25ms=2/${frames} display=2868x1320 headroom_MiB=2000 process_cpu_ms_per_frame=Some(22.5) thermal=0 visual_refs=1 cap=Some(60)\nmain_thread_cpu_ms_per_frame=Some(6.0) avg_occupied_cpu_cores=Some(1.1) peak_rss_MiB=Some(3000)\neffective_cap=Some(60) active_3d_cameras=1\nframe_budget_misses thresholds_ms=[8.33,11.11,16.67,25,33.33,50,100] counts=[1,1,1,1,0,0,0] sampled=${frames} state_changes=${changes} writer_drops=${drops} writer_errors=0\nnative_metal_gpu scope=render_graph kind=main valid_cb=${v} invalid_cb=0 sum_us=${us} max_us=5000 pending_cb=0 mean_us=None\n`;
 const assert=(v,msg)=>{if(!v)throw Error(msg)};
 const a=win(5,200,40,100,100000),b=win(10,250,50,103,115000),c=win(15,125,25,105,120000,"Menu"),d=win(20,200,40,109,130000,"Playing",1),e=win(25,200,40,110,135000,"Playing",0,1);
 const r=summarize(hdr+a+b+c+d+e,0,20);
 assert(r.selected_windows===2,"selection");assert(r.approx_fps===45,"weighted fps");assert(r.gpu_command_buffer_deltas["render_graph/main"].valid_cb===3,"fresh delta");assert(r.gpu_command_buffer_deltas["render_graph/main"].mean_us_per_valid_command_buffer===5000,"delta mean");assert(r.metrics.main_thread_cpu_ms_per_frame.min===6,"cpu");assert(r.metrics.process_cpu_ms_per_frame.max===22.5,"aggregate cpu");
 assert(summarize(hdr+a+b+c+d+e,11,30).selected_windows===1,"mixed state exclusion");
 assert(summarize(hdr+a+b,0,4).approx_fps===null,"empty selection");
 assert(Object.keys(summarize(hdr+a+win(10,200,40,1,1)).gpu_command_buffer_deltas).length===0,"reset");
 assert(Object.keys(summarize(hdr+a+win(10,200,40,103,115000,"Playing",0,1)).gpu_command_buffer_deltas).length===0,"drop");
 assert(Object.keys(summarize(hdr+a+win(20,200,40,103,115000)).gpu_command_buffer_deltas).length===0,"gap");
 for(const input of [hdr,hdr+a+hdr+b,hdr+b+a,"unknown"]){let rejected=false;try{summarize(input)}catch{rejected=true}assert(rejected,"malformed input");}
 return 15;
}
if(process.argv[2]==='--self-test'){console.log('Passed '+selfTest()+' assertions');}else{const [file,from='0',to='Infinity',state='Playing']=process.argv.slice(2);if(!file||!Number.isFinite(Number(from))||Number(from)<0||!(Number(to)>=Number(from)))throw Error('Usage: node platinum-stage0-report.mjs LOG [from_s] [to_s] [state]');console.log(JSON.stringify(summarize(readFileSync(file,'utf8'),Number(from),Number(to),state),null,2));}
