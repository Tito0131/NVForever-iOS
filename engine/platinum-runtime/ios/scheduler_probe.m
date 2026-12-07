#import "scheduler_probe.h"
#import <dispatch/dispatch.h>
#import <stdatomic.h>
#import <time.h>
#import <stdint.h>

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
@implementation PlatinumSchedulerProbe
- (BOOL)isRunning{return atomic_load_explicit(&Running,memory_order_acquire);}
- (void)cancel{if(self.running)atomic_store_explicit(&Cancelled,true,memory_order_release);}
- (BOOL)startWithCommit:(NSString *)commit build:(NSString *)build output:(NSURL *)output completion:(void (^)(NSString *))completion{
    bool expected=false;
    if(!atomic_compare_exchange_strong_explicit(&Running,&expected,true,memory_order_acq_rel,memory_order_acquire))return NO;
    atomic_store_explicit(&Cancelled,false,memory_order_release);
    dispatch_queue_t coordinator=dispatch_queue_create("platinum.bench.coordinator",dispatch_queue_attr_make_with_qos_class(DISPATCH_QUEUE_SERIAL,QOS_CLASS_USER_INITIATED,0));
    dispatch_async(coordinator,^{
        @autoreleasepool {
            NSMutableArray *rows=[NSMutableArray arrayWithCapacity:26];
            NSMutableArray *bins=[NSMutableArray arrayWithCapacity:12];
            for(size_t i=0;i<12;++i)[bins addObject:@(Bins[i])];
            NSString *stop=@"complete";const uint32_t batches=24;
            // 2 workload sizes, serial plus 4 persistent and 8 bounded GCD
            // configurations. Identical batch counts, seeds and kernel for each row.
            for(uint32_t size=0;size<2;++size){
                uint32_t count=size?64:16,iterations=size?32768:8192;
                uint64_t expectedDigest=0;
                for(uint32_t variant=0;variant<13;++variant){
                    if(platinum_bench_cancelled()){stop=@"cancelled";break;}
                    NSInteger before=NSProcessInfo.processInfo.thermalState;
                    if(before>=NSProcessInfoThermalStateSerious){stop=@"thermal_guard";break;}
                    uint32_t workers=variant==0?0:(variant-1)%4+1;
                    NSString *backend=variant==0?@"serial":variant<=4?@"persistent":@"dispatch";
                    NSString *qos=variant==0?@"coordinator_user_initiated":variant<=4?@"os_managed":variant<=8?@"user_initiated":@"utility";
                    BenchStats s=variant>=1&&variant<=4?platinum_bench_pool(workers,count,iterations,batches):
                        native(workers,variant<=8?QOS_CLASS_USER_INITIATED:QOS_CLASS_UTILITY,count,iterations,batches);
                    NSInteger after=NSProcessInfo.processInfo.thermalState;
                    if(variant==0&&s.status==0)expectedDigest=s.digest;
                    BOOL parity=s.status==0&&s.batches==batches&&s.jobs==(uint64_t)batches*count&&s.digest==expectedDigest;
                    [rows addObject:row(backend,workers,qos,count,iterations,batches,s,before,after,parity)];
                    if(s.status||!parity){stop=s.status==-1?@"cancelled":@"failed";break;}
                }
                if(![stop isEqualToString:@"complete"])break;
            }
            NSDictionary *log=@{@"stage":@"1.3",@"commit":commit,@"build":build,@"status":stop,@"clock":@"CLOCK_MONOTONIC",
                @"thread_cpu_clock":@"CLOCK_THREAD_CPUTIME_ID",@"coordinator":@"background_user_initiated",
                @"pool_poll_sleep_us":@100,@"queue_histogram_upper_ns":bins,@"rows":rows,
                @"note":@"Synthetic integer kernel. Queue delay from batch enqueue to job start. CPU clocks may be unavailable. Dispatch apply can use coordinator; do not add coordinator and job CPU totals. Pool API timing includes contention retries but excludes sleep and measurement elsewhere. Not gameplay FPS."};
            NSError *error=nil;
            NSData *data=[NSJSONSerialization dataWithJSONObject:log options:NSJSONWritingPrettyPrinted|NSJSONWritingSortedKeys error:&error];
            BOOL written=data&&[data writeToURL:output options:NSDataWritingAtomic error:&error];
            NSString *message=written?[NSString stringWithFormat:@"Scheduler: %@ (%lu/26 rows). Export Platinum-Scheduler.txt.",stop,(unsigned long)rows.count]:@"Scheduler log export failed";
            dispatch_async(dispatch_get_main_queue(),^{
                atomic_store_explicit(&Running,false,memory_order_release);
                completion(message);
            });
        }
    });
    return YES;
}
@end
