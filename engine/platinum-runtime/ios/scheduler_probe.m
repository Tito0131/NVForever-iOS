#import "scheduler_probe.h"
#import <dispatch/dispatch.h>
#import <stdatomic.h>
#import <time.h>
#import <stdint.h>
#import <sys/resource.h>
#import <mach/mach.h>

typedef struct {int32_t status;uint32_t reserved;uint64_t value,queue_ns,cpu_ns,work_ns;} BenchJob;
typedef struct {
    int32_t status;uint32_t batches;
    uint64_t jobs,digest,elapsed_ns,coordinator_cpu_ns,job_cpu_ns,cpu_missing,work_ns,queue_max_ns;
    uint64_t api_ns,busy,pending,batch_max_ns,histogram[13];
} BenchStats;
_Static_assert(sizeof(BenchJob)==40,"job ABI");
_Static_assert(sizeof(BenchStats)==208,"stats ABI");
extern BenchJob platinum_bench_job(uint64_t,uint32_t,uint64_t);
extern BenchStats platinum_bench_pool(uint32_t,uint32_t,uint32_t,uint32_t);
extern BenchStats platinum_bench_pool_config(uint32_t,uint32_t,uint32_t,uint32_t,uint32_t,uint32_t);
typedef struct {int32_t status;uint32_t passed;uint64_t idle_elapsed_ns,idle_process_cpu_ns,idle_waits,idle_returns,idle_claims,frame_claims,stream_claims,slot_bytes,cancellation_ns,stale_rejections;} Reliability;
_Static_assert(sizeof(Reliability)==88,"reliability ABI");
extern Reliability platinum_bench_reliability(void);
typedef struct {int32_t status;uint32_t choice,workers,chunk,jobs,completed,peak,reserved;uint64_t digest,elapsed_ns,api_ns;} AdaptiveCase;
typedef struct {int32_t status;uint32_t passed;uint64_t transitions,blocked_reconfig;AdaptiveCase cases[9];} AdaptiveReport;
_Static_assert(sizeof(AdaptiveCase)==56,"adaptive case ABI");
_Static_assert(sizeof(AdaptiveReport)==528,"adaptive report ABI");
extern AdaptiveReport platinum_bench_adaptive(void);
typedef struct {int32_t status;uint32_t passed;uint64_t samples[3],max_ns[3],histogram[3][10],balanced_ns,abandonment_ns;} HardeningReport;
_Static_assert(sizeof(HardeningReport)==312,"hardening ABI");
extern HardeningReport platinum_bench_hardening(void);
typedef struct {uint32_t kind,trial,elements,iterations;uint64_t elapsed_ns,cpu_ns,digest,explicit_allocs,copied_bytes,footprint;} MemoryRow;
typedef struct {int32_t status;uint32_t passed,row_count,pressure;uint64_t ledger_peak,ledger_final,footprint_peak,frame_max_ns,reclaim_ns,ring_batches,retired,held_bytes;MemoryRow rows[72];uint64_t cycles_completed,cycle_footprint[24],cycle_ledger[24];} MemoryReport;
_Static_assert(sizeof(MemoryRow)==64,"memory row ABI");
_Static_assert(sizeof(MemoryReport)==5080,"memory report ABI");
extern MemoryReport platinum_memory_bench(void);
typedef struct {uint32_t elements,kind,trial,frames;uint64_t digest,ledger,footprint;uint64_t source[16],full[16],delta[16];} SceneRow;
typedef struct {int32_t status;uint32_t passed,row_count,pressure;uint64_t ledger_peak,ledger_final,footprint_peak,worker_batches,worker_max_ns,worker_records;SceneRow rows[60];uint64_t cycles_completed,resource_checks,cycle_setup[16],cycle_first[16],cycle_footprint[16],cycle_ledger[16];} SceneReport;
_Static_assert(sizeof(SceneRow)==424,"scene row ABI");
_Static_assert(sizeof(SceneReport)==26032,"scene report ABI");
extern SceneReport platinum_scene_bench(void);
static atomic_uint MemoryPressure=ATOMIC_VAR_INIT(0);
static void raisePressure(unsigned value){
    unsigned old=atomic_load_explicit(&MemoryPressure,memory_order_acquire);
    while(old<value&&!atomic_compare_exchange_weak_explicit(&MemoryPressure,&old,value,memory_order_acq_rel,memory_order_acquire)){}
}
uint32_t platinum_memory_pressure(void){return atomic_load_explicit(&MemoryPressure,memory_order_acquire);}
uint64_t platinum_memory_footprint(void){
    task_vm_info_data_t vm={0};mach_msg_type_number_t n=TASK_VM_INFO_COUNT;
    return task_info(mach_task_self(),TASK_VM_INFO,(task_info_t)&vm,&n)==KERN_SUCCESS?vm.phys_footprint:UINT64_MAX;
}
static atomic_bool Cancelled=ATOMIC_VAR_INIT(false);
static atomic_bool Running=ATOMIC_VAR_INIT(false);
static const uint64_t Bins[12]={1000,5000,10000,25000,50000,100000,250000,500000,1000000,2000000,5000000,10000000};
static uint64_t ns(clockid_t clock){
    struct timespec t;
    if(clock_gettime(clock,&t)!=0||t.tv_sec<0||t.tv_nsec<0||t.tv_nsec>=1000000000L)return UINT64_MAX;
    uint64_t sec=(uint64_t)t.tv_sec,rem=(uint64_t)t.tv_nsec;
    return sec>(UINT64_MAX-rem)/1000000000ULL?UINT64_MAX:sec*1000000000ULL+rem;
}
uint64_t platinum_bench_wall_ns(void){return ns(CLOCK_MONOTONIC);}
uint64_t platinum_bench_cpu_ns(void){return ns(CLOCK_THREAD_CPUTIME_ID);}
uint64_t platinum_bench_process_cpu_ns(void){return ns(CLOCK_PROCESS_CPUTIME_ID);}
int32_t platinum_bench_thermal_guard(void){return NSProcessInfo.processInfo.thermalState>=NSProcessInfoThermalStateSerious?1:0;}
int32_t platinum_bench_cancelled(void){return atomic_load_explicit(&Cancelled,memory_order_acquire)?1:0;}
static uint64_t elapsed(uint64_t a,uint64_t b){return a==UINT64_MAX||b==UINT64_MAX||b<a?UINT64_MAX:b-a;}
static void add(BenchStats *s,BenchJob j){
    ++s->jobs;s->digest=((s->digest<<7)|(s->digest>>57))^(j.value*0x94d049bb133111ebULL);
    if(j.cpu_ns==UINT64_MAX)++s->cpu_missing;else s->job_cpu_ns+=j.cpu_ns;
    s->work_ns+=j.work_ns;s->queue_max_ns=MAX(s->queue_max_ns,j.queue_ns);
    size_t i=0;while(i<12&&j.queue_ns>Bins[i])++i;++s->histogram[i];
}
static BenchStats native(uint32_t workers,qos_class_t qos,uint32_t count,uint32_t iterations,uint32_t batches){
    BenchStats s={0};
    dispatch_queue_t queue=workers?dispatch_queue_create("platinum.bench.dispatch",dispatch_queue_attr_make_with_qos_class(DISPATCH_QUEUE_CONCURRENT,qos,0)):nil;
    uint64_t start=platinum_bench_wall_ns(),c0=platinum_bench_cpu_ns();
    // Fixed capacity, reused for every batch. dispatch_apply may execute some
    // chunks on its calling coordinator. Its blocking span is NOT owner API time.
    BenchJob output[64];BenchJob *slots=output;
    for(uint32_t b=0;b<batches;++b){
        if(platinum_bench_cancelled()){s.status=-1;break;}
        if(b%32==0&&platinum_bench_thermal_guard()){s.status=-5;break;}
        uint64_t enqueue=platinum_bench_wall_ns();
        if(enqueue==UINT64_MAX){s.status=-2;break;}
        if(workers){
            dispatch_apply(workers,queue,^(size_t worker){
                for(size_t j=worker;j<count;j+=workers)
                    slots[j]=platinum_bench_job((uint64_t)b*64+j+1,iterations,enqueue);
            });
        }else for(uint32_t j=0;j<count;++j)slots[j]=platinum_bench_job((uint64_t)b*64+j+1,iterations,enqueue);
        uint64_t dt=elapsed(enqueue,platinum_bench_wall_ns());
        if(dt==UINT64_MAX){s.status=-2;break;}
        for(uint32_t j=0;j<count;++j)if(slots[j].status){s.status=slots[j].status;break;}
        if(s.status)break;
        s.batch_max_ns=MAX(s.batch_max_ns,dt);
        for(uint32_t j=0;j<count;++j)add(&s,slots[j]);
        ++s.batches;
    }
    s.elapsed_ns=elapsed(start,platinum_bench_wall_ns());s.coordinator_cpu_ns=elapsed(c0,platinum_bench_cpu_ns());
    return s;
}
static id known(uint64_t value){return value==UINT64_MAX?NSNull.null:@(value);}
static NSDictionary *row(NSString *backend,uint32_t workers,NSString *qos,uint32_t count,uint32_t iterations,uint32_t batches,BenchStats s,NSInteger before,NSInteger after,BOOL parity){
    NSMutableArray *hist=[NSMutableArray arrayWithCapacity:13];
    for(size_t i=0;i<13;++i)[hist addObject:@(s.histogram[i])];
    return @{@"backend":backend,@"workers":@(workers),@"qos":qos,@"jobs_per_batch":@(count),@"iterations_per_job":@(iterations),
        @"requested_batches":@(batches),@"completed_batches":@(s.batches),@"status":@(s.status),@"completed_jobs":@(s.jobs),
        @"digest":[NSString stringWithFormat:@"%016llx",(unsigned long long)s.digest],@"serial_parity":@(parity),
        @"elapsed_ns":known(s.elapsed_ns),@"coordinator_cpu_ns":known(s.coordinator_cpu_ns),@"job_cpu_ns":@(s.job_cpu_ns),
        @"job_cpu_missing":@(s.cpu_missing),@"job_work_wall_ns":@(s.work_ns),@"queue_max_ns":@(s.queue_max_ns),
        @"queue_histogram":hist,@"max_batch_wall_ns":@(s.batch_max_ns),
        @"pool_api_wall_ns":[backend isEqualToString:@"persistent"]?@(s.api_ns):NSNull.null,
        @"pool_busy":@(s.busy),@"pool_pending":@(s.pending),@"thermal_before":@(before),@"thermal_after":@(after)};
}
static NSDictionary *processSample(void){
    task_vm_info_data_t vm={0};mach_msg_type_number_t n=TASK_VM_INFO_COUNT;
    kern_return_t kr=task_info(mach_task_self(),TASK_VM_INFO,(task_info_t)&vm,&n);
    struct rusage usage={0};int rc=getrusage(RUSAGE_SELF,&usage);
    uint64_t processCPU=ns(CLOCK_PROCESS_CPUTIME_ID);
    return @{@"process_cpu_ns":known(processCPU),
        @"physical_footprint_bytes":kr==KERN_SUCCESS?@(vm.phys_footprint):NSNull.null,
        @"voluntary_context_switches":rc==0?@(usage.ru_nvcsw):NSNull.null,
        @"involuntary_context_switches":rc==0?@(usage.ru_nivcsw):NSNull.null};
}
static NSDictionary *measuredRow(uint32_t variant,uint32_t count,uint32_t iterations,uint32_t batches,NSUInteger trial,NSString *kind,uint64_t expectedDigest){
    uint32_t workers=variant==0?0:(variant-1)%4+1;
    NSString *backend=variant==0?@"serial":variant<=4?@"persistent":@"dispatch";
    NSString *qos=variant==0?@"coordinator_user_initiated":variant<=4?@"os_managed":variant<=8?@"user_initiated":@"utility";
    NSInteger before=NSProcessInfo.processInfo.thermalState;
    NSDictionary *pre=processSample();
    BenchStats s=variant>=1&&variant<=4?platinum_bench_pool(workers,count,iterations,batches):
        native(workers,variant<=8?QOS_CLASS_USER_INITIATED:QOS_CLASS_UTILITY,count,iterations,batches);
    NSDictionary *post=processSample();
    NSInteger after=NSProcessInfo.processInfo.thermalState;
    BOOL parity=s.status==0&&s.batches==batches&&s.jobs==(uint64_t)batches*count&&s.digest==expectedDigest;
    NSMutableDictionary *result=[row(backend,workers,qos,count,iterations,batches,s,before,after,parity) mutableCopy];
    result[@"trial"]=@(trial);result[@"kind"]=kind;result[@"process_before"]=pre;result[@"process_after"]=post;
    return result;
}
static NSDictionary *chunkRow(uint32_t workers,uint32_t chunk,BOOL counters,uint32_t count,uint32_t iterations,uint32_t batches,NSUInteger trial,NSString *kind,uint64_t expectedDigest){
    NSInteger before=NSProcessInfo.processInfo.thermalState;
    NSDictionary *pre=processSample();
    BenchStats s=platinum_bench_pool_config(workers,count,iterations,batches,chunk,counters?1:0);
    NSDictionary *post=processSample();
    NSInteger after=NSProcessInfo.processInfo.thermalState;
    BOOL parity=s.status==0&&s.batches==batches&&s.jobs==(uint64_t)batches*count&&s.digest==expectedDigest;
    NSMutableDictionary *result=[row(@"persistent",workers,@"os_managed",count,iterations,batches,s,before,after,parity) mutableCopy];
    result[@"trial"]=@(trial);result[@"kind"]=kind;result[@"chunk"]=@(chunk);result[@"diagnostic_counters"]=@(counters);
    result[@"process_before"]=pre;result[@"process_after"]=post;
    return result;
}
static uint64_t digestFor(uint32_t count,uint32_t iterations,uint32_t batches){
    BenchStats s=native(0,QOS_CLASS_USER_INITIATED,count,iterations,batches);
    return s.status==0?s.digest:0;
}
@implementation PlatinumSchedulerProbe
- (void)noteMemoryWarning{raisePressure(1);[self cancel];}
- (BOOL)startMemoryWithCommit:(NSString *)commit build:(NSString *)build output:(NSURL *)output completion:(void (^)(NSString *))completion{
    bool expected=false;
    if(!atomic_compare_exchange_strong_explicit(&Running,&expected,true,memory_order_acq_rel,memory_order_acquire))return NO;
    atomic_store_explicit(&Cancelled,false,memory_order_release);
    atomic_store_explicit(&MemoryPressure,0,memory_order_release);
    // Main queue delivery, monotonic escalation for this run; never create pressure.
    dispatch_source_t source=dispatch_source_create(DISPATCH_SOURCE_TYPE_MEMORYPRESSURE,0,DISPATCH_MEMORYPRESSURE_WARN|DISPATCH_MEMORYPRESSURE_CRITICAL,dispatch_get_main_queue());
    if(source){
        __weak dispatch_source_t weakSource=source;
        dispatch_source_set_event_handler(source,^{
            dispatch_source_t activeSource=weakSource;if(!activeSource)return;
            unsigned long flags=dispatch_source_get_data(activeSource);
            raisePressure((flags&DISPATCH_MEMORYPRESSURE_CRITICAL)?2:1);
        });
        dispatch_resume(source);
    }
    dispatch_queue_t coordinator=dispatch_queue_create("platinum.memory",dispatch_queue_attr_make_with_qos_class(DISPATCH_QUEUE_SERIAL,QOS_CLASS_USER_INITIATED,0));
    dispatch_async(coordinator,^{
        @autoreleasepool{
            NSInteger before=NSProcessInfo.processInfo.thermalState;
            NSDictionary *pre=processSample();
            // Regression of updated scheduler context machinery, then memory suite.
            HardeningReport scheduler=platinum_bench_hardening();
            MemoryReport result={0};
            BOOL ran=scheduler.status==0&&scheduler.passed==63&&!platinum_memory_pressure()&&!platinum_bench_cancelled();
            if(ran)result=platinum_memory_bench();
            else result.status=platinum_memory_pressure()?-6:platinum_bench_cancelled()?-1:scheduler.status?scheduler.status:-2;
            NSDictionary *post=processSample();
            NSInteger after=NSProcessInfo.processInfo.thermalState;
            NSArray *names=@[@"aos_x",@"soa_x",@"aos_xyz",@"soa_xyz",@"fresh_vec",@"block_arena",@"copy_to_scratch",@"shared_lease",@"clear_then_copy",@"complete_overwrite"];
            NSMutableArray *rows=[NSMutableArray arrayWithCapacity:72];
            for(size_t i=0;i<MIN(result.row_count,72u);++i){
                MemoryRow r=result.rows[i];
                [rows addObject:@{@"kind":r.kind<names.count?names[r.kind]:@"unknown",@"trial":@(r.trial),@"elements":@(r.elements),@"iterations":@(r.iterations),
                    @"elapsed_ns":known(r.elapsed_ns),@"process_cpu_ns":known(r.cpu_ns),@"digest":[NSString stringWithFormat:@"%016llx",(unsigned long long)r.digest],
                    @"explicit_allocations":@(r.explicit_allocs),@"copied_bytes":@(r.copied_bytes),@"sampled_footprint_bytes":known(r.footprint)}];
            }
            unsigned pressure=MAX(result.pressure,platinum_memory_pressure());
            if(pressure&&result.status==0)result.status=-6;
            if(platinum_bench_cancelled()&&result.status==0)result.status=-1;
            NSString *status=result.status==-6?@"memory_pressure":result.status==-5?@"thermal_guard":result.status==-1?@"cancelled":result.status==0&&result.passed==255&&result.row_count==72&&result.cycles_completed==24&&result.ledger_final==0?@"complete":@"failed";
            NSMutableArray *cycles=[NSMutableArray arrayWithCapacity:24];
            for(size_t i=0;i<MIN(result.cycles_completed,24u);++i)
                [cycles addObject:@{@"cycle":@(i+1),@"ledger_bytes":@(result.cycle_ledger[i]),@"footprint_bytes":known(result.cycle_footprint[i])}];
            NSDictionary *log=@{@"schema":@2,@"stage":@"1.4",@"commit":commit,@"build":build,@"status":status,@"error":@(result.status),@"passed_mask":@(result.passed),
                @"scheduler_status":@(scheduler.status),@"scheduler_passed_mask":@(scheduler.passed),@"memory_ran":@(ran),@"pressure_event":@(pressure),@"pressure_source_installed":@(source!=nil),
                @"thermal_before":@(before),@"thermal_after":@(after),@"process_before":pre,@"process_after":post,
                @"ledger_peak_bytes":@(result.ledger_peak),@"ledger_final_bytes":@(result.ledger_final),@"sampled_footprint_peak_bytes":@(result.footprint_peak),
                @"rotation_max_ns":@(result.frame_max_ns),@"rotation_batches":@(result.ring_batches),@"retirement_ns":@(result.reclaim_ns),@"retired_entries":@(result.retired),@"pinned_bytes":@(result.held_bytes),
                @"rows":rows,@"lifetime_cycles":cycles,@"note":@"Mask 1 layout,2 allocation,4 sharing,8 ring scheduler,16 simulated pressure and cache,32 parity and zero final ledger,64 full overwrite,128 repeated lifetimes. Explicit allocation calls and logical copied bytes, not instrumented malloc counts or physical bus traffic. Footprint sampled, not OS peak. Actual pressure stops test at bounded checkpoints; owner releases scoped resources; no forced pressure. Matched synthetic CPU workloads, not gameplay or Metal."};
            NSError *error=nil;NSData *data=[NSJSONSerialization dataWithJSONObject:log options:NSJSONWritingPrettyPrinted|NSJSONWritingSortedKeys error:&error];
            BOOL written=data&&[data writeToURL:output options:NSDataWritingAtomic error:&error];
            NSString *message=written?[NSString stringWithFormat:@"Memory: %@ (mask %u). Export Platinum-Memory.txt.",status,result.passed]:@"Memory log export failed";
            dispatch_async(dispatch_get_main_queue(),^{if(source)dispatch_source_cancel(source);atomic_store_explicit(&Running,false,memory_order_release);completion(message);});
        }
    });return YES;
}
- (BOOL)startSceneWithCommit:(NSString *)commit build:(NSString *)build output:(NSURL *)output completion:(void (^)(NSString *))completion{
    bool expected=false;
    if(!atomic_compare_exchange_strong_explicit(&Running,&expected,true,memory_order_acq_rel,memory_order_acquire))return NO;
    atomic_store_explicit(&Cancelled,false,memory_order_release);
    atomic_store_explicit(&MemoryPressure,0,memory_order_release);
    dispatch_source_t source=dispatch_source_create(DISPATCH_SOURCE_TYPE_MEMORYPRESSURE,0,DISPATCH_MEMORYPRESSURE_WARN|DISPATCH_MEMORYPRESSURE_CRITICAL,dispatch_get_main_queue());
    if(source){
        __weak dispatch_source_t weakSource=source;
        dispatch_source_set_event_handler(source,^{
            dispatch_source_t activeSource=weakSource;if(!activeSource)return;
            unsigned long flags=dispatch_source_get_data(activeSource);
            raisePressure((flags&DISPATCH_MEMORYPRESSURE_CRITICAL)?2:1);
        });dispatch_resume(source);
    }
    dispatch_queue_t coordinator=dispatch_queue_create("platinum.scene",dispatch_queue_attr_make_with_qos_class(DISPATCH_QUEUE_SERIAL,QOS_CLASS_USER_INITIATED,0));
    dispatch_async(coordinator,^{
        @autoreleasepool{
            NSInteger before=NSProcessInfo.processInfo.thermalState;NSDictionary *pre=processSample();
            HardeningReport scheduler=platinum_bench_hardening();
            MemoryReport memory={0};SceneReport result={0};
            BOOL memoryRan=scheduler.status==0&&scheduler.passed==63&&!platinum_memory_pressure()&&!platinum_bench_cancelled();
            if(memoryRan)memory=platinum_memory_bench();
            BOOL ran=memoryRan&&memory.status==0&&memory.passed==255&&memory.row_count==72&&memory.cycles_completed==24&&memory.ledger_final==0&&!platinum_memory_pressure()&&!platinum_bench_cancelled();
            if(ran)result=platinum_scene_bench();
            else result.status=platinum_memory_pressure()?-6:platinum_bench_cancelled()?-1:scheduler.status?scheduler.status:memory.status?memory.status:-2;
            NSDictionary *post=processSample();NSInteger after=NSProcessInfo.processInfo.thermalState;
            unsigned pressure=MAX(result.pressure,platinum_memory_pressure());
            if(pressure&&result.status==0)result.status=-6;
            if(platinum_bench_cancelled()&&result.status==0)result.status=-1;
            NSString *status=result.status==-6?@"memory_pressure":result.status==-5?@"thermal_guard":result.status==-1?@"cancelled":result.status==0&&result.passed==63&&result.row_count==60&&result.cycles_completed==16&&result.resource_checks==112&&result.worker_batches==64&&result.worker_records==524288&&result.ledger_final==0?@"complete":@"failed";
            NSArray *names=@[@"camera_only",@"sparse_32",@"membership_swap",@"dense_512",@"cell_swap_256",@"scattered_swap_128"];
            NSMutableArray *rows=[NSMutableArray arrayWithCapacity:60];
            for(size_t i=0;i<MIN(result.row_count,60u);++i){
                const SceneRow *r=&result.rows[i];
                NSMutableArray *src=[NSMutableArray array],*full=[NSMutableArray array],*delta=[NSMutableArray array];
                for(size_t j=0;j<MIN(r->frames,16u);++j){[src addObject:@(r->source[j])];[full addObject:@(r->full[j])];[delta addObject:@(r->delta[j])];}
                [rows addObject:@{@"elements":@(r->elements),@"kind":r->kind<names.count?names[r->kind]:@"unknown",@"trial":@(r->trial),@"frames":@(r->frames),
                    @"digest":[NSString stringWithFormat:@"%016llx",(unsigned long long)r->digest],@"managed_bytes":@(r->ledger),@"sampled_footprint_bytes":known(r->footprint),
                    @"source_ns":src,@"full_publish_consume_ns":full,@"delta_consume_ns":delta}];
            }
            NSMutableArray *cycles=[NSMutableArray arrayWithCapacity:16];
            for(size_t i=0;i<MIN(result.cycles_completed,16ull);++i){
                [cycles addObject:@{@"cycle":@(i+1),@"elements":@(i%2==0?8192:32768),
                    @"setup_ns":@(result.cycle_setup[i]),@"first_update_ns":@(result.cycle_first[i]),
                    @"footprint_bytes":known(result.cycle_footprint[i]),@"ledger_bytes":@(result.cycle_ledger[i])}];
            }
            NSDictionary *log=@{@"schema":@2,@"stage":@"1.5",@"commit":commit,@"build":build,@"status":status,@"error":@(result.status),@"passed_mask":@(result.passed),
                @"scheduler_status":@(scheduler.status),@"scheduler_passed_mask":@(scheduler.passed),@"memory_ran":@(memoryRan),@"memory_status":@(memory.status),@"memory_passed_mask":@(memory.passed),@"memory_final_bytes":@(memory.ledger_final),@"scene_ran":@(ran),
                @"pressure_event":@(pressure),@"pressure_source_installed":@(source!=nil),@"thermal_before":@(before),@"thermal_after":@(after),@"process_before":pre,@"process_after":post,
                @"ledger_peak_bytes":@(result.ledger_peak),@"ledger_final_bytes":@(result.ledger_final),@"sampled_footprint_peak_bytes":@(result.footprint_peak),
                @"worker_batches":@(result.worker_batches),@"worker_records":@(result.worker_records),@"worker_max_ns":@(result.worker_max_ns),@"rows":rows,@"lifetime_cycles":cycles,@"resource_checks":@(result.resource_checks),
                @"note":@"Mask 1 matched scene comparisons,2 worker ranges/stale guard,4 gap/resource/spatial checks,8 exact totals/zero ledger,16 extended dense/cell/scattered parity,32 repeated lifetimes and resource guards. First 36 rows retain Build25 workload and ordering, additional 24 rows compare independent reference data. First-use timings are new allocations after earlier tests, not cold process launch. Extended ledger includes reference scratch. Cycle footprint sampled after 25ms release. Source apply includes validation and delta publication; full path additionally extracts baseline and copies consumer; incremental path adds delta consumer. Both share same source update, compare downstream times or source+path. Excludes source dirty discovery and fixture parity checks, includes baseline drop. Alternating path order. Footprint sampled, ledger includes both comparison consumers and fixture seed. Synthetic CPU wall times, not gameplay/Metal. No forced pressure."};
            NSError *error=nil;NSData *data=[NSJSONSerialization dataWithJSONObject:log options:NSJSONWritingPrettyPrinted|NSJSONWritingSortedKeys error:&error];
            BOOL written=data&&[data writeToURL:output options:NSDataWritingAtomic error:&error];
            NSString *message=written?[NSString stringWithFormat:@"Scene: %@ (mask %u). Export Platinum-Scene.txt.",status,result.passed]:@"Scene log export failed";
            dispatch_async(dispatch_get_main_queue(),^{if(source)dispatch_source_cancel(source);atomic_store_explicit(&Running,false,memory_order_release);completion(message);});
        }
    });return YES;
}
- (BOOL)isRunning{return atomic_load_explicit(&Running,memory_order_acquire);}
- (void)cancel{if(self.running)atomic_store_explicit(&Cancelled,true,memory_order_release);}
- (BOOL)startHardeningWithCommit:(NSString *)commit build:(NSString *)build output:(NSURL *)output completion:(void (^)(NSString *))completion{
    bool expected=false;
    if(!atomic_compare_exchange_strong_explicit(&Running,&expected,true,memory_order_acq_rel,memory_order_acquire))return NO;
    atomic_store_explicit(&Cancelled,false,memory_order_release);
    dispatch_queue_t coordinator=dispatch_queue_create("platinum.hardening",dispatch_queue_attr_make_with_qos_class(DISPATCH_QUEUE_SERIAL,QOS_CLASS_USER_INITIATED,0));
    dispatch_async(coordinator,^{
        @autoreleasepool{
            NSInteger before=NSProcessInfo.processInfo.thermalState;
            HardeningReport result=platinum_bench_hardening();
            NSInteger after=NSProcessInfo.processInfo.thermalState;
            NSString *status=result.status==-1?@"cancelled":result.status==-5?@"thermal_guard":result.status==0&&result.passed==63?@"complete":@"failed";
            NSArray *names=@[@"configure",@"submit",@"harvest"];
            NSMutableArray *operations=[NSMutableArray arrayWithCapacity:3];
            for(size_t i=0;i<3;++i){
                NSMutableArray *hist=[NSMutableArray arrayWithCapacity:10];
                for(size_t j=0;j<10;++j)[hist addObject:@(result.histogram[i][j])];
                [operations addObject:@{@"operation":names[i],@"samples":@(result.samples[i]),@"max_ns":@(result.max_ns[i]),@"histogram":hist}];
            }
            NSDictionary *log=@{@"stage":@"1.3",@"schema":@1,@"build":build,@"commit":commit,@"status":status,@"error":@(result.status),@"passed_mask":@(result.passed),
                @"thermal_before":@(before),@"thermal_after":@(after),@"balanced_ewma_ns":known(result.balanced_ns),@"abandonment_to_readmission_ns":known(result.abandonment_ns),
                @"operation_histogram_upper_ns":@[@1000,@5000,@10000,@25000,@50000,@100000,@250000,@500000,@1000000],@"operations":operations,
                @"note":@"Intentional Rust panic caught inside isolated worker. Simulated thermal restrictions tested with claimed jobs; real serious thermal state stops test. Histograms count each API attempt, including Busy/Pending retries, excluding wait. Bitmask: 1 panic recovery, 2 graph abandonment, 4 thermal cancellation/recovery, 8 measured policy, 16 API samples, 32 shutdown/join."};
            NSError *error=nil;NSData *data=[NSJSONSerialization dataWithJSONObject:log options:NSJSONWritingPrettyPrinted|NSJSONWritingSortedKeys error:&error];
            BOOL written=data&&[data writeToURL:output options:NSDataWritingAtomic error:&error];
            NSString *message=written?[NSString stringWithFormat:@"Hardening: %@ (mask %u). Export Platinum-Hardening.txt.",status,result.passed]:@"Hardening log export failed";
            dispatch_async(dispatch_get_main_queue(),^{atomic_store_explicit(&Running,false,memory_order_release);completion(message);});
        }
    });return YES;
}
- (BOOL)startWithCommit:(NSString *)commit build:(NSString *)build output:(NSURL *)output completion:(void (^)(NSString *))completion{
    bool expected=false;
    if(!atomic_compare_exchange_strong_explicit(&Running,&expected,true,memory_order_acq_rel,memory_order_acquire))return NO;
    atomic_store_explicit(&Cancelled,false,memory_order_release);
    dispatch_queue_t coordinator=dispatch_queue_create("platinum.bench.coordinator",dispatch_queue_attr_make_with_qos_class(DISPATCH_QUEUE_SERIAL,QOS_CLASS_USER_INITIATED,0));
    dispatch_async(coordinator,^{
        @autoreleasepool {
            NSMutableArray *rows=[NSMutableArray arrayWithCapacity:88];
            NSMutableArray *bins=[NSMutableArray arrayWithCapacity:12];
            for(size_t i=0;i<12;++i)[bins addObject:@(Bins[i])];
            NSString *stop=@"complete";const uint32_t batches=96;
            Reliability rel={0};
            if(platinum_bench_thermal_guard())stop=@"thermal_guard";
            else{
                rel=platinum_bench_reliability();
                if(rel.status||rel.passed!=31)stop=rel.status==-1?@"cancelled":@"failed";
            }
            NSDictionary *reliability=@{@"status":@(rel.status),@"passed_mask":@(rel.passed),
                @"idle_elapsed_ns":known(rel.idle_elapsed_ns),@"idle_process_cpu_ns":known(rel.idle_process_cpu_ns),
                @"idle_wait_calls":@(rel.idle_waits),@"idle_wait_returns":@(rel.idle_returns),@"idle_claims":@(rel.idle_claims),
                @"frame_claims":@(rel.frame_claims),@"stream_claims":@(rel.stream_claims),@"allocated_slot_bytes":@(rel.slot_bytes),
                @"cancel_to_readmission_ns":known(rel.cancellation_ns),@"stale_rejections":@(rel.stale_rejections)};
            AdaptiveReport adaptive={0};
            BOOL adaptiveRan=[stop isEqualToString:@"complete"];
            if(adaptiveRan){
                adaptive=platinum_bench_adaptive();
                if(adaptive.status||adaptive.passed!=1)stop=adaptive.status==-1?@"cancelled":adaptive.status==-5?@"thermal_guard":@"failed";
            }
            NSArray *labels=@[@"direct_nominal",@"balanced_nominal",@"pressure_nominal",@"pressure_fair",@"pressure_serious",@"stream_nominal",@"stream_serious",@"critical",@"no_workers"];
            NSMutableArray *cases=[NSMutableArray arrayWithCapacity:9];
            if(adaptiveRan)for(size_t i=0;i<9;++i){
                AdaptiveCase a=adaptive.cases[i];
                [cases addObject:@{@"scenario":labels[i],@"status":@(a.status),@"choice":@(a.choice),@"worker_limit":@(a.workers),@"chunk":@(a.chunk),
                    @"jobs_per_batch":@(a.jobs),@"completed_rounds":@(a.completed),@"observed_peak_jobs":@(a.peak),
                    @"digest":[NSString stringWithFormat:@"%016llx",(unsigned long long)a.digest],@"elapsed_ns":known(a.elapsed_ns),@"api_ns":known(a.api_ns)}];
            }
            NSDictionary *adaptiveLog=@{@"ran":@(adaptiveRan),@"status":@(adaptive.status),@"passed":@(adaptive.passed),
                @"configuration_applications":@(adaptive.transitions),@"occupied_reconfiguration_rejections":@(adaptive.blocked_reconfig),
                @"cases":cases,@"note":@"Thermal inputs simulated; actual serious thermal state still stops test. Peak counts instrumented active kernels, not physical cores. Estimates synthetic, not calibrated. Defer preserves caller input. Direct and pool results verified against serial kernel."};
            // Match chunk 1 against 2 and 4, counters off for all, and
            // chunk 1 counters on as a separate diagnostic-cost control.
            // Both 2 and 4 workers, light and heavy workloads, four trials.
            const uint32_t chunks[4]={1,2,4,1};
            for(uint32_t size=0;size<2&&[stop isEqualToString:@"complete"];++size){
                uint32_t count=size?64:16,iterations=size?32768:8192;
                uint64_t expectedDigest=digestFor(count,iterations,batches);
                for(uint32_t trial=0;trial<4&&[stop isEqualToString:@"complete"];++trial){
                    for(uint32_t slot=0;slot<10;++slot){
                        if(platinum_bench_cancelled()||platinum_bench_thermal_guard()){stop=platinum_bench_cancelled()?@"cancelled":@"thermal_guard";break;}
                        uint32_t v=(trial*3+(trial%2?9-slot:slot))%10;
                        NSDictionary *r=v<8?chunkRow(v<4?2:4,chunks[v%4],v%4==3,count,iterations,batches,trial,@"chunk_repeat",expectedDigest):
                            measuredRow(v==8?6:8,count,iterations,batches,trial,@"dispatch_repeat",expectedDigest);
                        [rows addObject:r];int status=[r[@"status"] intValue];
                        if(status||![r[@"serial_parity"] boolValue]){stop=status==-1?@"cancelled":status==-5?@"thermal_guard":@"failed";break;}
                    }
                }
            }
            // Matched equal-work stress: baseline and chunked, same jobs,
            // same counter setting and worker count, reversed order.
            if([stop isEqualToString:@"complete"]){
                const uint32_t stressBatches=4096;
                uint64_t expectedDigest=digestFor(64,32768,stressBatches);
                for(uint32_t trial=0;trial<2&&[stop isEqualToString:@"complete"];++trial){
                    for(uint32_t slot=0;slot<4;++slot){
                        if(platinum_bench_cancelled()||platinum_bench_thermal_guard()){stop=platinum_bench_cancelled()?@"cancelled":@"thermal_guard";break;}
                        uint32_t v=trial?3-slot:slot;
                        NSDictionary *r=chunkRow(v<2?2:4,v%2?4:1,NO,64,32768,stressBatches,trial,@"chunk_stress",expectedDigest);
                        [rows addObject:r];int status=[r[@"status"] intValue];
                        if(status||![r[@"serial_parity"] boolValue]){stop=status==-1?@"cancelled":status==-5?@"thermal_guard":@"failed";break;}
                    }
                }
            }
            NSDictionary *log=@{@"stage":@"1.3",@"schema":@4,@"commit":commit,@"build":build,@"status":stop,@"clock":@"CLOCK_MONOTONIC",
                @"thread_cpu_clock":@"CLOCK_THREAD_CPUTIME_ID",@"coordinator":@"background_user_initiated",
                @"completion":@"condition_variable_with_10ms_timeout",@"queue_histogram_upper_ns":bins,@"rows":rows,@"reliability":reliability,@"adaptive":adaptiveLog,
                @"note":@"Synthetic integer kernel. Four rotated/reversed trials per size, chunk 1/2/4 and diagnostic counter control plus GCD comparators; eight equal-work stress rows. Reliability uses chunk 4. Process CPU/footprint/context-switch snapshots include unrelated probe activity and setup/teardown; not exclusive worker measures. Job and coordinator CPU overlap for dispatch. Queue delay includes earlier jobs in batch. No final thermal or game FPS claim."};
            NSError *error=nil;
            NSData *data=[NSJSONSerialization dataWithJSONObject:log options:NSJSONWritingPrettyPrinted|NSJSONWritingSortedKeys error:&error];
            BOOL written=data&&[data writeToURL:output options:NSDataWritingAtomic error:&error];
            NSString *message=written?[NSString stringWithFormat:@"Scheduler: %@ (%lu/88 rows). Export Platinum-Scheduler.txt.",stop,(unsigned long)rows.count]:@"Scheduler log export failed";
            dispatch_async(dispatch_get_main_queue(),^{
                atomic_store_explicit(&Running,false,memory_order_release);
                completion(message);
            });
        }
    });
    return YES;
}
@end
